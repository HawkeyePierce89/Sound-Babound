//! Hotkey parsing and config validation.

use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;

use global_hotkey::hotkey::HotKey;

use crate::config::{
    ConfigNote, DEFAULT_MASTER_GAIN, HotkeyOutcome, HotkeyOwner, MicConfig, RawConfig, RawMic,
    ResolvedConfig, ResolvedSound, SoundSource,
};
use crate::lang::Lang;
use crate::platform;
use crate::text::Text;

/// Lowest accepted gain (per-sound and master).
pub const MIN_GAIN: f32 = 0.0;
/// Highest accepted gain (per-sound and master).
pub const MAX_GAIN: f32 = 4.0;

/// Maps spellings the `global-hotkey` parser does not know to ones it does.
/// Compared case-insensitively.
const ALIASES: &[(&str, &str)] = &[
    ("win", "Super"),
    ("windows", "Super"),
    ("opt", "Alt"),
    ("return", "Enter"),
];

/// Trims whitespace around every token and rewrites [`ALIASES`].
fn normalize(spec: &str) -> String {
    spec.trim()
        .split('+')
        .map(|token| {
            let token = token.trim();
            ALIASES
                .iter()
                .find(|(alias, _)| token.eq_ignore_ascii_case(alias))
                .map_or(token, |(_, canonical)| canonical)
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// The hotkey text of a config entry, trimmed; `None` for a missing or
/// blank one, which means "no hotkey".
pub fn hotkey_spec(spec: Option<&str>) -> Option<&str> {
    spec.map(str::trim).filter(|s| !s.is_empty())
}

/// A hotkey that does not parse: the text as written and the parser's
/// message. Its `Display` is the English text the logs show; the window
/// renders [`HotkeyParseError::text`] in its language, with the parser's
/// detail as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyParseError {
    pub spec: String,
    pub detail: String,
}

impl HotkeyParseError {
    /// The error as a UI text.
    pub fn text(&self) -> Text {
        Text::HotkeyInvalid {
            spec: self.spec.clone(),
            detail: self.detail.clone(),
        }
    }
}

impl std::fmt::Display for HotkeyParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text().render(Lang::En))
    }
}

impl std::error::Error for HotkeyParseError {}

/// Parses a hotkey such as `CmdOrCtrl+Shift+1`.
pub fn parse_hotkey(spec: &str) -> Result<HotKey, HotkeyParseError> {
    let normalized = normalize(spec);
    HotKey::from_str(&normalized).map_err(|err| HotkeyParseError {
        spec: spec.to_owned(),
        detail: err.to_string(),
    })
}

/// Clamps a gain to [`MIN_GAIN`, `MAX_GAIN`], warning when it changes.
/// NaN becomes 1.0.
fn clamp_gain(value: f32, what: &str, notes: &mut Vec<ConfigNote>) -> f32 {
    if value.is_nan() {
        notes.push(ConfigNote::GainNaN {
            what: what.to_owned(),
        });
        return 1.0;
    }
    let clamped = value.clamp(MIN_GAIN, MAX_GAIN);
    if clamped != value {
        notes.push(ConfigNote::GainClamped {
            what: what.to_owned(),
            value,
            clamped,
        });
    }
    clamped
}

/// Resolves the top-level `master_gain`: clamped to [`MIN_GAIN`,
/// `MAX_GAIN`] with a warning when it changes, NaN read as its default,
/// [`DEFAULT_MASTER_GAIN`].
pub fn resolve_master_gain(value: f32, notes: &mut Vec<ConfigNote>) -> f32 {
    if value.is_nan() {
        let default = DEFAULT_MASTER_GAIN;
        notes.push(ConfigNote::MasterGainNaN { default });
        return default;
    }
    clamp_gain(value, "master_gain", notes)
}

/// Tracks hotkeys already taken, keyed by the hotkey's id, with the owner's
/// description (for warnings) and identity.
struct HotkeyRegistry {
    taken: HashMap<u32, (String, HotkeyOwner)>,
}

impl HotkeyRegistry {
    /// Parses `spec` for `owner`. Empty specs mean "no hotkey". Unparsable
    /// and duplicate hotkeys are skipped with a warning.
    fn claim(
        &mut self,
        spec: Option<&str>,
        owner: (&str, HotkeyOwner),
        warnings: &mut Vec<String>,
    ) -> HotkeyOutcome {
        let (described, identity) = owner;
        let Some(spec) = hotkey_spec(spec) else {
            return HotkeyOutcome::None;
        };
        let hotkey = match parse_hotkey(spec) {
            Ok(hotkey) => hotkey,
            Err(err) => {
                warnings.push(format!("{described}: {err}; hotkey skipped"));
                return HotkeyOutcome::Invalid;
            }
        };
        if let Some((first, first_owner)) = self.taken.get(&hotkey.id()) {
            warnings.push(format!(
                "{described}: hotkey {spec:?} is already used by {first}; hotkey skipped"
            ));
            return HotkeyOutcome::Duplicate {
                owner: *first_owner,
            };
        }
        self.taken
            .insert(hotkey.id(), (described.to_string(), identity));
        HotkeyOutcome::Claimed(hotkey)
    }
}

/// Validates the `[mic]` table: gains are clamped like every other gain,
/// a missing `virtual_device` selects the platform default (with the
/// platform's device preference), and a blank one does too, with a warning.
/// A pattern the user set has no preference.
pub fn resolve_mic(raw: &RawMic, notes: &mut Vec<ConfigNote>) -> MicConfig {
    let default_device = platform::default_virtual_device();
    let default_prefer = || platform::default_virtual_device_preference().map(str::to_owned);
    let (virtual_device, device_prefer, device_explicit) =
        match raw.virtual_device.as_deref().map(str::trim) {
            None => (default_device.to_string(), default_prefer(), false),
            Some("") => {
                notes.push(ConfigNote::EmptyVirtualDevice {
                    default: default_device.to_owned(),
                });
                (default_device.to_string(), default_prefer(), false)
            }
            Some(pattern) => (pattern.to_string(), None, true),
        };
    MicConfig {
        enabled: raw.enabled,
        virtual_device,
        device_prefer,
        device_explicit,
        sound_gain: clamp_gain(raw.sound_gain, "mic.sound_gain", notes),
        mic_gain: clamp_gain(raw.mic_gain, "mic.mic_gain", notes),
    }
}

/// Validates a raw config.
///
/// - Every `[[sound]]` entry is kept, in file order. An entry whose path
///   cannot be resolved stays as an unplayable entry with its reason (and a
///   warning) and never claims a hotkey.
/// - Hotkeys that fail to parse, and every repeat of a hotkey already taken
///   (stop-all first, then the other entries in file order), are skipped
///   with a warning; the sound itself stays in the list so the tray can
///   play it. Each entry records its outcome ([`HotkeyOutcome`]). An entry
///   that resolves but later fails to decode keeps its claim.
/// - Gains (per-sound and master) are clamped to [`MIN_GAIN`, `MAX_GAIN`].
/// - The `[mic]` table is validated by [`resolve_mic`].
pub fn resolve(raw: &RawConfig, config_dir: &Path) -> (ResolvedConfig, Vec<String>) {
    let mut warnings = Vec::new();
    let mut registry = HotkeyRegistry {
        taken: HashMap::new(),
    };

    // The notes are logged with the other warnings, in the same order.
    let mut notes = Vec::new();
    let flush = |notes: &mut Vec<ConfigNote>, warnings: &mut Vec<String>| {
        warnings.extend(notes.drain(..).map(|note| note.to_string()));
    };
    let master_gain = resolve_master_gain(raw.master_gain, &mut notes);
    flush(&mut notes, &mut warnings);
    let stop_all_hotkey = registry
        .claim(
            raw.stop_all_hotkey.as_deref(),
            ("stop_all_hotkey", HotkeyOwner::StopAll),
            &mut warnings,
        )
        .claimed();

    let mut sounds = Vec::with_capacity(raw.sounds.len());
    for (index, entry) in raw.sounds.iter().enumerate() {
        let owner = format!("sound #{} {:?}", index + 1, entry.name);
        let source = SoundSource::resolve(&entry.path, config_dir);
        let hotkey = match &source {
            Ok(_) => registry.claim(
                entry.hotkey.as_deref(),
                (&owner, HotkeyOwner::Sound(index)),
                &mut warnings,
            ),
            Err(err) => {
                warnings.push(format!("{owner}: {err}; the sound cannot play"));
                HotkeyOutcome::None
            }
        };
        let gain = clamp_gain(entry.gain, &format!("{owner} gain"), &mut notes);
        flush(&mut notes, &mut warnings);
        sounds.push(ResolvedSound {
            index,
            name: entry.name.clone(),
            source,
            hotkey,
            gain,
        });
    }

    let mic = resolve_mic(&raw.mic, &mut notes);
    flush(&mut notes, &mut warnings);

    (
        ResolvedConfig {
            master_gain,
            stop_all_hotkey,
            sounds,
            mic,
            minimize_to_tray: raw.minimize_to_tray,
        },
        warnings,
    )
}

#[cfg(test)]
mod tests {
    use global_hotkey::hotkey::{Code, Modifiers};

    use super::*;
    use crate::config::{self, DEFAULT_CONFIG, DEMO, RawSound};

    fn claimed(spec: &str) -> HotkeyOutcome {
        HotkeyOutcome::Claimed(parse_hotkey(spec).unwrap())
    }

    fn sound(name: &str, path: &str, hotkey: Option<&str>, gain: f32) -> RawSound {
        RawSound {
            name: name.into(),
            path: path.into(),
            hotkey: hotkey.map(Into::into),
            gain,
        }
    }

    /// The modifier `CmdOrCtrl` stands for on this OS, as the parser sees it.
    /// `cmd_or_ctrl_is_cmd_or_ctrl` pins it to one of the two, so shared code
    /// needs no OS-specific cfg.
    fn cmd_or_ctrl() -> Modifiers {
        parse_hotkey("CmdOrCtrl+A").unwrap().mods
    }

    #[test]
    fn cmd_or_ctrl_is_cmd_or_ctrl() {
        let mods = cmd_or_ctrl();
        assert!(
            mods == Modifiers::META || mods == Modifiers::CONTROL,
            "{mods:?}"
        );
        assert_eq!(
            parse_hotkey("CmdOrCtrl+Shift+1").unwrap(),
            HotKey::new(Some(mods | Modifiers::SHIFT), Code::Digit1)
        );
    }

    #[test]
    fn documented_examples_parse() {
        let cases = [
            (
                "Ctrl+Shift+1",
                Modifiers::CONTROL | Modifiers::SHIFT,
                Code::Digit1,
            ),
            ("Alt+F5", Modifiers::ALT, Code::F5),
            (
                "Cmd+Shift+A",
                Modifiers::META | Modifiers::SHIFT,
                Code::KeyA,
            ),
            (
                "CmdOrCtrl+Shift+1",
                cmd_or_ctrl() | Modifiers::SHIFT,
                Code::Digit1,
            ),
            (
                "CmdOrCtrl+Shift+0",
                cmd_or_ctrl() | Modifiers::SHIFT,
                Code::Digit0,
            ),
            ("Ctrl+Alt+F5", Modifiers::CONTROL | Modifiers::ALT, Code::F5),
            ("Alt+Space", Modifiers::ALT, Code::Space),
            ("Super+Escape", Modifiers::META, Code::Escape),
        ];
        for (spec, mods, key) in cases {
            assert_eq!(
                parse_hotkey(spec).unwrap(),
                HotKey::new(Some(mods), key),
                "{spec}"
            );
        }
    }

    #[test]
    fn spelling_is_case_and_whitespace_insensitive() {
        let expected = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyA);
        assert_eq!(parse_hotkey("ctrl+shift+a").unwrap(), expected);
        assert_eq!(parse_hotkey(" Ctrl + Shift + A ").unwrap(), expected);
        assert_eq!(parse_hotkey(" F5 ").unwrap(), HotKey::new(None, Code::F5));
    }

    #[test]
    fn the_key_must_come_last() {
        assert!(parse_hotkey("Shift+Ctrl+1").is_ok());
        assert!(parse_hotkey("1+Ctrl").is_err());
        assert!(parse_hotkey("Ctrl+C+Shift").is_err());
    }

    #[test]
    fn aliases_are_normalized() {
        assert_eq!(
            parse_hotkey("Win+Return").unwrap(),
            HotKey::new(Some(Modifiers::META), Code::Enter)
        );
        assert_eq!(
            parse_hotkey("Opt+B").unwrap(),
            HotKey::new(Some(Modifiers::ALT), Code::KeyB)
        );
    }

    #[test]
    fn garbage_hotkeys_are_errors_not_panics() {
        for spec in [
            "",
            "+",
            "Ctrl+",
            "Ctrl+Shift",
            "Ctrl+A+B",
            "Hyper+Q",
            "💥",
            "Ctrl++1",
        ] {
            assert!(parse_hotkey(spec).is_err(), "{spec:?} should not parse");
        }
    }

    #[test]
    fn default_template_resolves_without_warnings() {
        let raw = config::parse(DEFAULT_CONFIG).unwrap();
        let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(resolved.master_gain, config::DEFAULT_MASTER_GAIN);
        assert_eq!(
            resolved.stop_all_hotkey,
            Some(HotKey::new(
                Some(cmd_or_ctrl() | Modifiers::SHIFT),
                Code::Digit0
            ))
        );
        assert_eq!(resolved.sounds.len(), config::BUILTIN_SOUNDS.len() - 1);
        assert_eq!(resolved.sounds[0].name, "Rimshot");
        assert_eq!(
            resolved.sounds[0].hotkey.claimed(),
            Some(HotKey::new(
                Some(cmd_or_ctrl() | Modifiers::SHIFT),
                Code::Digit1
            ))
        );
        assert!(
            resolved.sounds[1..]
                .iter()
                .all(|sound| sound.hotkey == HotkeyOutcome::None)
        );
        assert!(resolved.sounds.iter().all(|sound| sound.source.is_ok()));
        let indices: Vec<usize> = resolved.sounds.iter().map(|sound| sound.index).collect();
        assert_eq!(indices, (0..resolved.sounds.len()).collect::<Vec<_>>());
        assert_eq!(resolved.mic, MicConfig::default());
        assert!(resolved.minimize_to_tray);
    }

    #[test]
    fn garbage_hotkey_warns_and_keeps_the_sound() {
        let raw = RawConfig {
            stop_all_hotkey: Some("Nope+Nope".into()),
            sounds: vec![sound("a", DEMO.path, Some("Ctrl+Banana"), 1.0)],
            ..RawConfig::default()
        };
        let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("stop_all_hotkey"));
        assert!(warnings[1].contains("Ctrl+Banana"));
        assert_eq!(resolved.stop_all_hotkey, None);
        assert_eq!(resolved.sounds.len(), 1);
        assert_eq!(resolved.sounds[0].hotkey, HotkeyOutcome::Invalid);
    }

    #[test]
    fn duplicate_hotkeys_keep_the_first_and_skip_the_rest() {
        let raw = RawConfig {
            stop_all_hotkey: Some("Ctrl+Shift+0".into()),
            sounds: vec![
                sound("a", DEMO.path, Some("Ctrl+Shift+1"), 1.0),
                // Same hotkey, different spelling.
                sound("b", DEMO.path, Some("shift+control+1"), 1.0),
                sound("c", DEMO.path, Some("Ctrl+Shift+0"), 1.0),
                sound("d", DEMO.path, Some("Ctrl+Shift+1"), 1.0),
            ],
            ..RawConfig::default()
        };
        let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings[0].contains("\"b\"") && warnings[0].contains("\"a\""));
        assert!(warnings[1].contains("\"c\"") && warnings[1].contains("stop_all_hotkey"));
        assert!(warnings[2].contains("\"d\""));
        let hotkeys: Vec<_> = resolved.sounds.iter().map(|s| s.hotkey).collect();
        assert_eq!(
            hotkeys,
            [
                claimed("Ctrl+Shift+1"),
                HotkeyOutcome::Duplicate {
                    owner: HotkeyOwner::Sound(0)
                },
                HotkeyOutcome::Duplicate {
                    owner: HotkeyOwner::StopAll
                },
                HotkeyOutcome::Duplicate {
                    owner: HotkeyOwner::Sound(0)
                },
            ]
        );
        assert!(resolved.stop_all_hotkey.is_some());
    }

    #[test]
    fn empty_hotkey_means_none_without_warning() {
        let raw = RawConfig {
            stop_all_hotkey: Some("  ".into()),
            sounds: vec![
                sound("a", DEMO.path, Some(""), 1.0),
                sound("b", DEMO.path, None, 1.0),
            ],
            ..RawConfig::default()
        };
        let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(resolved.stop_all_hotkey, None);
        assert!(
            resolved
                .sounds
                .iter()
                .all(|s| s.hotkey == HotkeyOutcome::None)
        );
    }

    #[test]
    fn gains_are_clamped_with_warnings() {
        let raw = RawConfig {
            master_gain: 9.0,
            sounds: vec![
                sound("loud", DEMO.path, None, 5.0),
                sound("negative", DEMO.path, None, -1.0),
                sound("ok", DEMO.path, None, 0.5),
                sound("nan", DEMO.path, None, f32::NAN),
            ],
            ..RawConfig::default()
        };
        let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
        assert_eq!(resolved.master_gain, MAX_GAIN);
        let gains: Vec<f32> = resolved.sounds.iter().map(|s| s.gain).collect();
        assert_eq!(gains, [MAX_GAIN, MIN_GAIN, 0.5, 1.0]);
        assert_eq!(warnings.len(), 4, "{warnings:?}");
    }

    #[test]
    fn a_nan_master_gain_reads_as_its_default() {
        let mut warnings = Vec::new();
        assert_eq!(
            resolve_master_gain(f32::NAN, &mut warnings),
            config::DEFAULT_MASTER_GAIN
        );
        assert_eq!(warnings, [ConfigNote::MasterGainNaN { default: 0.5 }]);
        assert_eq!(warnings[0].to_string(), "master_gain is NaN, using 0.5");
        let raw = RawConfig {
            master_gain: f32::NAN,
            ..RawConfig::default()
        };
        let (resolved, _) = resolve(&raw, Path::new("/cfg"));
        assert_eq!(resolved.master_gain, config::DEFAULT_MASTER_GAIN);
    }

    #[test]
    fn a_hotkey_that_does_not_parse_reads_as_today() {
        let err = parse_hotkey("Ctrl+Bogus").unwrap_err();
        assert_eq!(err.spec, "Ctrl+Bogus");
        let english = format!("invalid hotkey \"Ctrl+Bogus\": {}", err.detail);
        assert_eq!(err.to_string(), english);
        assert_eq!(err.text().render(Lang::En), english);
        assert_eq!(
            err.text().render(Lang::Ru),
            format!(
                "недопустимая горячая клавиша \"Ctrl+Bogus\": {}",
                err.detail
            )
        );
        // The spec is the text as written, before the aliases.
        assert_eq!(parse_hotkey(" Win+Nope ").unwrap_err().spec, " Win+Nope ");
    }

    #[test]
    fn the_unplayable_and_invalid_hotkey_warnings_read_as_today() {
        let raw = RawConfig {
            stop_all_hotkey: Some("Ctrl+Bogus".to_owned()),
            sounds: vec![
                sound("bad", "builtin:nope", Some("Ctrl+1"), 1.0),
                sound("blank", "  ", None, 1.0),
            ],
            ..RawConfig::default()
        };
        let (_, warnings) = resolve(&raw, Path::new("/cfg"));
        let detail = parse_hotkey("Ctrl+Bogus").unwrap_err().detail;
        assert_eq!(
            warnings,
            [
                format!("stop_all_hotkey: invalid hotkey \"Ctrl+Bogus\": {detail}; hotkey skipped"),
                format!(
                    "sound #1 \"bad\": unknown built-in sound \"builtin:nope\"; available: {}; \
                     the sound cannot play",
                    config::available_builtins()
                ),
                "sound #2 \"blank\": path is empty; the sound cannot play".to_owned(),
            ]
        );
    }

    #[test]
    fn an_unresolvable_path_is_kept_unplayable_without_claiming_its_hotkey() {
        let raw = RawConfig {
            sounds: vec![
                sound("bad", "builtin:nope", Some("Ctrl+1"), 1.0),
                sound("good", "a.wav", Some("Ctrl+1"), 1.0),
            ],
            ..RawConfig::default()
        };
        let dir = Path::new("/cfg");
        let (resolved, warnings) = resolve(&raw, dir);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("builtin:nope"));
        assert_eq!(resolved.sounds.len(), 2);
        let bad = &resolved.sounds[0];
        assert_eq!((bad.index, bad.name.as_str()), (0, "bad"));
        assert!(
            bad.source
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("builtin:nope")
        );
        assert_eq!(bad.hotkey, HotkeyOutcome::None);
        let good = &resolved.sounds[1];
        assert_eq!((good.index, good.name.as_str()), (1, "good"));
        assert_eq!(good.source, Ok(SoundSource::File(dir.join("a.wav"))));
        // The unplayable entry did not claim its hotkey.
        assert_eq!(good.hotkey, claimed("Ctrl+1"));
    }

    #[test]
    fn an_entry_that_resolves_keeps_its_claim_even_if_it_cannot_decode() {
        // Resolution never decodes: a missing or undecodable file resolves,
        // so it keeps its claim and a later entry is a duplicate.
        let raw = RawConfig {
            stop_all_hotkey: Some("Ctrl+0".into()),
            sounds: vec![
                sound("junk", "junk.wav", Some("Ctrl+2"), 1.0),
                sound("unknown", "builtin:nope", Some("Ctrl+3"), 1.0),
                sound("later", DEMO.path, Some("Ctrl+2"), 1.0),
                sound("free", DEMO.path, Some("Ctrl+3"), 1.0),
            ],
            ..RawConfig::default()
        };
        let (resolved, _) = resolve(&raw, Path::new("/cfg"));
        let hotkeys: Vec<_> = resolved.sounds.iter().map(|s| s.hotkey).collect();
        assert_eq!(
            hotkeys,
            [
                claimed("Ctrl+2"),
                HotkeyOutcome::None,
                HotkeyOutcome::Duplicate {
                    owner: HotkeyOwner::Sound(0)
                },
                claimed("Ctrl+3"),
            ]
        );
        assert_eq!(
            resolved.stop_all_hotkey,
            Some(parse_hotkey("Ctrl+0").unwrap())
        );
    }

    #[test]
    fn paths_resolve_in_all_three_forms() {
        let dir = std::env::temp_dir().join("sb-cfg");
        let abs = std::env::temp_dir().join("abs.wav");
        let raw = RawConfig {
            sounds: vec![
                sound("demo", DEMO.path, None, 1.0),
                sound("abs", abs.to_str().unwrap(), None, 1.0),
                sound("rel", "sounds/rel.wav", None, 1.0),
            ],
            ..RawConfig::default()
        };
        let (resolved, warnings) = resolve(&raw, &dir);
        assert!(warnings.is_empty());
        let sources: Vec<_> = resolved.sounds.into_iter().map(|s| s.source).collect();
        assert_eq!(
            sources,
            [
                Ok(SoundSource::Builtin(DEMO)),
                Ok(SoundSource::File(abs)),
                Ok(SoundSource::File(dir.join("sounds/rel.wav"))),
            ]
        );
    }

    #[test]
    fn no_mic_table_resolves_to_mic_off_on_the_platform_default() {
        let raw = config::parse("master_gain = 1.0\n").unwrap();
        let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            resolved.mic,
            MicConfig {
                enabled: false,
                virtual_device: platform::default_virtual_device().to_string(),
                device_prefer: platform::default_virtual_device_preference().map(str::to_owned),
                device_explicit: false,
                sound_gain: 1.0,
                mic_gain: 1.0,
            }
        );
        assert_eq!(resolved.mic, MicConfig::default());
    }

    #[test]
    fn mic_table_values_are_carried() {
        let raw = config::parse(
            "[mic]\nenabled = true\nvirtual_device = \" My Cable \"\n\
             sound_gain = 0.5\nmic_gain = 2.0\n",
        )
        .unwrap();
        let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            resolved.mic,
            MicConfig {
                enabled: true,
                virtual_device: "My Cable".into(),
                device_prefer: None,
                device_explicit: true,
                sound_gain: 0.5,
                mic_gain: 2.0,
            }
        );
    }

    #[test]
    fn mic_gains_are_clamped_with_warnings() {
        let raw = RawConfig {
            mic: RawMic {
                sound_gain: 7.0,
                mic_gain: -0.5,
                ..RawMic::default()
            },
            ..RawConfig::default()
        };
        let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
        assert_eq!(resolved.mic.sound_gain, MAX_GAIN);
        assert_eq!(resolved.mic.mic_gain, MIN_GAIN);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("mic.sound_gain"), "{warnings:?}");
        assert!(warnings[1].contains("mic.mic_gain"), "{warnings:?}");

        let raw = RawConfig {
            mic: RawMic {
                mic_gain: f32::NAN,
                ..RawMic::default()
            },
            ..RawConfig::default()
        };
        let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
        assert_eq!(resolved.mic.mic_gain, 1.0);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
    }

    #[test]
    fn only_the_platform_default_device_carries_the_preference() {
        let missing = resolve_mic(&RawMic::default(), &mut Vec::new());
        assert_eq!(
            missing.device_prefer.as_deref(),
            platform::default_virtual_device_preference()
        );
        // A user-set pattern keeps first-match semantics, even when it is
        // the default pattern spelled out.
        for pattern in ["My Cable", platform::default_virtual_device()] {
            let raw = RawMic {
                virtual_device: Some(pattern.into()),
                ..RawMic::default()
            };
            let set = resolve_mic(&raw, &mut Vec::new());
            assert_eq!(set.device_prefer, None, "{pattern:?}");
        }
    }

    #[test]
    fn only_a_pattern_the_file_sets_is_explicit() {
        let missing = resolve_mic(&RawMic::default(), &mut Vec::new());
        assert!(!missing.device_explicit);
        assert!(!missing.target().explicit);
        for blank in ["", "  "] {
            let raw = RawMic {
                virtual_device: Some(blank.into()),
                ..RawMic::default()
            };
            assert!(
                !resolve_mic(&raw, &mut Vec::new()).device_explicit,
                "{blank:?}"
            );
        }
        // The default pattern spelled out in the file is explicit too.
        for pattern in ["My Cable", platform::default_virtual_device()] {
            let raw = RawMic {
                virtual_device: Some(format!(" {pattern} ")),
                ..RawMic::default()
            };
            let set = resolve_mic(&raw, &mut Vec::new());
            assert_eq!(
                set.target(),
                crate::config::DeviceTarget {
                    pattern: pattern.to_string(),
                    prefer: None,
                    explicit: true,
                },
                "{pattern:?}"
            );
        }
        assert_eq!(
            missing.target(),
            crate::config::DeviceTarget {
                pattern: platform::default_virtual_device().to_string(),
                prefer: platform::default_virtual_device_preference().map(str::to_owned),
                explicit: false,
            }
        );
    }

    #[test]
    fn blank_virtual_device_falls_back_to_the_default_with_a_warning() {
        for blank in ["", "   "] {
            let raw = RawConfig {
                mic: RawMic {
                    virtual_device: Some(blank.into()),
                    ..RawMic::default()
                },
                ..RawConfig::default()
            };
            let (resolved, warnings) = resolve(&raw, Path::new("/cfg"));
            assert_eq!(
                resolved.mic.virtual_device,
                platform::default_virtual_device()
            );
            assert_eq!(
                resolved.mic.device_prefer.as_deref(),
                platform::default_virtual_device_preference()
            );
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(warnings[0].contains("mic.virtual_device"), "{warnings:?}");
        }
    }
}
