# Russian localization, chosen by the system language

## Overview

Sound-Babound gets a second UI language, Russian. The language is chosen once, at startup, from the operating system's first preferred UI language. There is no setting, no switch, no config key and no environment variable of the app's own. A first preference whose primary subtag is `ru` gives Russian; everything else gives English, which is the default and the fallback. English users see exactly what they see today.

Everything the app itself paints or names gets translated:

- the main window;
- the accessibility names;
- the picker's title and filter name;
- the missing-device block;
- the window's mic report;
- the tray;
- on macOS, the driver install's administrator prompt;
- on macOS, the microphone permission text (through the bundle's `ru.lproj`).

Several things stay English byte for byte: the logs, the CLI (`play`, `mic-check`, `--help`), the config file and its template, hotkey labels, product and device names, and every wire format.

Five things carry the design:

- A pure `Lang` decision. Only the read of the system list is platform code.
- One compile-time catalogue of UI texts (`Text`). Each entry declares its typed values, its English and its Russian rendering, and a sample. A macro generates both renderings and a walkable sample set from that one declaration, so a text cannot exist in one language only.
- Typed errors and notes are kept until display. Each has a `Display` that is today's English text, used by logs and the CLI. The UI renders it through the catalogue in the startup language, which is passed explicitly and never kept as a global.
- Fixed widths that depend on the language. The English values stay exactly as they are; Russian gets its own.
- A headless layout matrix over both languages, both themes, both sizes and both pages.

## Context

- Language choice:
  - new `crates/app/src/lang.rs`;
  - `crates/app/src/platform/{mod,macos,windows,linux}.rs`;
  - `crates/app/Cargo.toml` and the workspace `Cargo.toml`: the `objc2-foundation` features `NSLocale`, `NSArray` and `NSString`, and the app's `windows` feature `Win32_Globalization`.
- Catalogue: new `crates/app/src/text/` (`mod.rs` with the `catalogue!` macro, `Text`, the checker and the plural helper; the entries may be split by area into files that each add to the one `catalogue!` invocation's input through a single `text/entries.rs`, as long as there is one `Text` enum).
- Tray and status: `tray.rs`, `actions.rs` (`mic_status_label`, `mic_toggle_label`, `MIC_TOGGLE_REFUSED_LABEL`, `capture_unavailable_reason`), `presence.rs` (`MIC_ON_REFUSAL`, `refuse_edit`), `app.rs` (`refresh_mic_status`, `current_mic_label`, the startup in `run` around lines 124–251, `Host::edit`/`reload`, `on_driver_install`, the VB-CABLE step handler, `enable_mic_after_install`).
- Errors:
  - `config.rs`: `parse`, `load`, `update_config`, `lock_config`, `SoundSource::resolve`;
  - `config_edit.rs` (`EditError`);
  - `controller.rs` (`ConfigState::Broken`, `Refusal`, `edit`, `reload`, `initial_board`);
  - `hotkeys.rs` (`parse_hotkey`, `clamp_gain`, `resolve_mic`, `resolve_master_gain`);
  - `sound_list.rs` (`ResolvedSound.source`, `DecodeCache`);
  - `actions.rs` (`SoundItem.unplayable`);
  - `window/audition.rs` (`failure_message`, `ExitReport`, `Auditions::toggle`/`exited`);
  - `window/model.rs` (`add_file`, `describe`, `owner_name`, `HotkeyProblem`);
  - `hotkey_capture.rs` (`HotkeyProblem::Invalid`).
- Engine:
  - `crates/engine/src/error.rs` (`BuildError::Backend`);
  - `cpal_sink.rs` (`opened()`'s "no audio host could be opened", `UNKNOWN_DEVICE`, `device_name`, `stream_info`);
  - `sink.rs` (`StreamInfo`, `DeviceLabels`);
  - `engine.rs` (`MicStatus`, `CaptureStatus`, `MicProbe`);
  - `lib.rs` re-exports.
- Report: `mic_report.rs` (`MicCheck.notes`, `raw_config_at`, `format_mic_check`, `describe`, `access_text`), `cli.rs` (`run_mic_check`, `play`'s notes, `cli_config_path`), `window/report.rs`.
- Installs:
  - `install/runner.rs` (`Step::Failed(String)`), `install/archive.rs` (`PackError`, `NameProblem`), `install/manifest.rs` (`Mismatch`);
  - `install/driver.rs` (`TxStep`, `TxResult::step`, `outcome`, `diagnostic`, `Unavailable`);
  - `install/driver_runner.rs`, `install/driver_flow.rs` (`DriverStep`), `install/flow.rs` (`OfferNote`, `InstallState::Installed { enable }`);
  - `window/device_block.rs`.
- Window: `window/view/{mod,widgets,theme,tests}.rs` (every const at `mod.rs` 76–198, `audio_file_dialog`, `ViewPlatform`, `message`), `window/style.rs` (`CHIP_TOOLTIP`, `chip_tooltip`), `window/model.rs` (`REFUSED_TEXT`), `window/layout.rs` (`PLAY_WIDTH`, `HOTKEY_WIDTH`, `VOLUME_LABEL_WIDTH`, `PERCENT_WIDTH`, `columns`, `volume_columns`).
- macOS:
  - `platform/macos_driver.rs` (`privileged_script`, `applescript_string`, `MacDriverBackend`, `wrapper_tests`);
  - `crates/app/macos/Info.plist`;
  - new `crates/app/macos/ru.lproj/InfoPlist.strings`;
  - `scripts/bundle-macos.sh`;
  - `crates/app/tests/bundle_macos.rs` (`check_bundle`, the `Contents/Resources` assertion near line 485);
  - the plist test `info_plist_has_what_the_microphone_prompt_needs` in `platform/mod.rs`.
- Docs: `CLAUDE.md`, `README.md`.
- Related patterns:
  - pure helpers with an injected env lookup in `platform/mod.rs` (`activation_token`, `env()` in its tests), gated `cfg(any(target_os = "linux", test))`;
  - Win32 helpers gated `cfg(any(target_os = "windows", test))`;
  - the headless view harness (`frame`, `frame_sized`, `input_sized`, `FakeHost`, `widgets::records()`, the `last_*` fields);
  - the font table `fixed_ui_strings()` and `the_shipped_fonts_cover_every_fixed_ui_string`;
  - the text-level scan of `view/` for colour literals;
  - `downcast_ref` on typed errors inside `anyhow`.
- Findings that shape the plan:
  - The volume panel at `MIN_SIZE` has 436 pt for a row. With the English 112 + 44 the slider gets 264 pt, so a Russian label column of up to about 220 pt still leaves the 150 pt minimum.
  - egui's default fonts (Ubuntu-Light, Hack) cover Cyrillic, «», ё and …. A guard test confirms this before anything relies on it. Nothing in the window puts a count inside a sentence (the toolbar count is a bare number), but the VB-CABLE pack errors and the manifest mismatches do (`PackError::TooManyEntries { count, max }`, `TooLarge { max }` bytes, the manifest's lengths), so they need Russian plural forms.
  - Today the shell decides whether to log a mic status change by comparing the tray's label (`app.rs` `refresh_mic_status`).
  - Install steps are logged with `?step`, so `NotCommitted("copy")` comes from the `Debug` of a `String`.
  - Both Darwin targets are installed locally, so the bundle gate builds a universal bundle and runs the archive checks.
- Dependencies: no new crate. New features only: `objc2-foundation` `NSLocale`/`NSArray`/`NSString`, and `windows` `Win32_Globalization` for `GetUserPreferredUILanguages`.

## Development Approach

- **Testing approach**: Regular (code first, then tests, within each task). Task 1 is the exception: it pins today's English outputs before anything changes them.
- Complete each task fully before moving to the next. Every task leaves the whole build warning-free: nothing is added that the task does not also use.
- Follow `CLAUDE.md`, in particular "No real audio from agents":
  - never start the app, a window, `play` or `mic-check`;
  - never run `--ignored` tests;
  - never install, elevate or restart `coreaudiod`;
  - never run the privileged handler or the `system` profile;
  - the view runs only headlessly; the prompt round trip uses a harmless non-privileged handler through `run_osascript`.
- Shared code has no `cfg(target_os)`. No `unwrap`/`expect` outside tests. No colour, size or radius literal leaves the tokens.
- The language is a `Lang` value passed explicitly: to the `Shell`, to `ViewPlatform`/`WindowView`, to `TrayModel::new`, to the report's rendering and to `MacDriverBackend`. Nothing reads it from a global. Every test that renders language-dependent content names the language.
- Typed errors and notes keep a `Display` that is exactly today's English text. Where the English UI text and the log text are the same string, `Display` is the catalogue's English rendering. Logs and the CLI only ever use `Display`/`Debug`, never the UI language.
- Any `Debug` that a `?`-formatted log prints keeps its exact text. Where a `String` payload becomes typed, a hand-written `Debug` keeps the old output, for example `TxStep` prints as its quoted wire word, so the log still reads `NotCommitted("copy")`.
- **CRITICAL: every task MUST include new/updated tests**
- **CRITICAL: all tests must pass before starting next task**
- Gates after every task: everything in `CLAUDE.md` "Verification" (fmt, clippy, `cargo test --workspace`, the Windows `cargo check`, the driver's loom and no-panic checks; `bash -n`/`sh -n` when scripts change; the bundle gate in its build mode when the bundle changes), plus `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`, plus the stub-`PKG_CONFIG` Linux clippy cross-check when Linux code changes.

## Implementation Steps

### Task 1: Pin today's English outputs

**Files:**

- Modify: `crates/app/src/test_support.rs`, `crates/app/src/mic_report.rs` (tests), `crates/app/src/controller.rs` (tests), `crates/app/src/window/model.rs` (tests), `crates/app/src/window/audition.rs` (tests), `crates/app/src/window/device_block.rs` (tests), `crates/app/src/tray.rs` (tests)
- Create: `crates/app/testdata/report/*.txt`

- [x] Add `test_support::capture_logs(f) -> Vec<String>`: a `tracing_subscriber::fmt` subscriber installed with `with_default` for the closure only, writing deterministic lines to a buffer (no time, no ANSI, the level, the fields and the message). Test that it captures an info line with a field.
- [x] Byte-exact English report fixtures. From fake probes (`check_with` with fake closures, fixed paths and fixed `StreamInfo`s), render `format_mic_check` with today's code and store the full output, trailing newline included, under `crates/app/testdata/report/`. Cover at least:
  - a missing config;
  - a malformed config;
  - a clamped gain and a NaN gain;
  - an empty `virtual_device`;
  - mic on and mic off;
  - the device found by pattern and by UID;
  - the device not found;
  - a `Backend` error with its detail;
  - a successful stream description on both sides;
  - the excluded default input, with and without a fallback;
  - each microphone permission.

  Tests compare the whole bytes.

- [x] Golden English strings for the composed messages, as literal expectations in tests of today's code:
  - the broken-config banner text, for both a read failure and a parse failure;
  - each `Refusal`;
  - each `EditError`;
  - the update layers (lock busy, read, parse, would-be-invalid, write);
  - an unknown built-in;
  - an empty path;
  - an undecodable file's unplayable reason;
  - an invalid and a duplicate hotkey `describe`;
  - the non-UTF-8 path;
  - the audition messages (a multi-line `Error:` stderr, an unmarked stderr, an empty stderr, a spawn failure);
  - the tray model's rows;
  - every `mic_status_label`, `mic_indicator`, `capture_unavailable_reason`;
  - the device block's lines for every failure note.

  Where a test already asserts the full string, keep it; add only what is missing.

- [x] Run the gates; they must pass before Task 2.

### Task 2: The language choice and the catalogue, first used by the tray and the chip

**Files:**

- Create: `crates/app/src/lang.rs`, `crates/app/src/text/mod.rs` (and `text/entries.rs` if the entries are split out)
- Modify: `crates/app/src/main.rs` (modules), `crates/app/src/platform/{mod,macos,windows,linux}.rs`, `Cargo.toml`, `crates/app/Cargo.toml`, `crates/app/src/tray.rs`, `crates/app/src/actions.rs`, `crates/app/src/presence.rs`, `crates/app/src/app.rs`, `crates/app/src/window/view/mod.rs`, `crates/app/src/window/style.rs`, `crates/app/src/window/view/tests.rs`

- [x] `lang.rs`, pure:
  - `enum Lang { En, Ru }` (default `En`);
  - `Lang::from_tag(&str)`: the primary subtag is the text before the first `-`, `_`, `.` or `@`; it is Russian exactly when it equals `ru`, ignoring ASCII case;
  - `Lang::from_preferred(impl IntoIterator<Item = impl AsRef<str>>)`: the first entry decides; an empty list gives English.
- [x] `platform/mod.rs`, Linux pure helper gated `cfg(any(target_os = "linux", test))`: `posix_language_tag(var: impl Fn(&str) -> Option<Vec<u8>>) -> Option<String>`.
  - The locale is the first non-empty of `LC_ALL`, `LC_MESSAGES`, `LANG`.
  - No locale, or `C`/`POSIX` with or without an encoding suffix, gives `None`, and `LANGUAGE` is ignored.
  - Otherwise, if `LANGUAGE` is non-empty, it is split on the ASCII colon as bytes, and only its first non-empty entry is decoded as UTF-8. An invalid entry, or separators only, gives `None`.
  - Otherwise the locale, decoded, is the tag.
- [x] `platform/mod.rs`, Windows pure helper gated `cfg(any(target_os = "windows", test))`: `first_multi_sz(&[u16]) -> Option<String>`.
- [x] Per OS, `system_language() -> Lang`:
  - macOS: `NSLocale::preferredLanguages()`;
  - Windows: `GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, …)` with the usual two-call buffer sizing, then `first_multi_sz`;
  - Linux: `posix_language_tag(|k| std::env::var_os(k).map(OsStringExt::into_vec))`;
  - the fallback in `mod.rs` for any other target: `Lang::En`.

  Every path ends in `Lang::from_preferred`. Any read failure gives English. No logging is added.

- [x] `text/mod.rs`, the `catalogue!` macro. Each entry declares:
  - the variant;
  - its typed fields, each with one distinguishable sample value (strings like `"‹a›"`, numbers like `7001`, nested typed values);
  - how it is painted: `Proportional`, `Caption` (upper-cased), `Monospace` or `NotPainted`;
  - an English rendering and a Russian rendering, as expressions over the fields and the language for nested values.

  From that one declaration it generates:

  - `enum Text`;
  - `Text::render(&self, Lang) -> String`;
  - a test-only `Text::samples()` with each entry's painting.
- [x] `text/mod.rs`, the pure checker `check_pair(en, ru, values_en, values_ru, reorder_allowed)`. A value is a field's rendering in that language. The check fails on:
  - an empty Russian rendering;
  - a missing value;
  - two values out of the English order, unless the entry allows reordering;
  - a Russian rendering equal to the English one, unless it is on `SAME_IN_BOTH`, the explicit allowlist (product names, symbols, numbers).
- [x] Catalogue tests:
  - the walk over `Text::samples()`;
  - the checker itself, fed a hand-made pair with a dropped value and one with two swapped values, each of which it must reject;
  - a font guard: egui's shipped fonts, with `setup_context`, cover `А–Я`, `а–я`, `Ёё`, `«»` and `…` in the proportional and the monospace family.
- [x] Wire the language:
  - `app::run` reads `platform::system_language()` once, after the instance election and before building the shell;
  - it is stored in `Shell`;
  - it is given to `ViewPlatform` (a new `lang` field; `ViewPlatform::current` takes it) and from there to `WindowView`.
- [x] Tray texts through the catalogue:
  - `OPEN_LABEL`, `NO_SOUNDS_LABEL`, Stop all, Reload config, Open config folder, Quit;
  - `mic_toggle_label`;
  - `MIC_TOGGLE_REFUSED_LABEL`;
  - every `mic_status_label` form, where the device names are values and the platform's not-found text is a catalogue entry chosen by a new `platform::virtual_mic_not_found() -> Text` per OS, with the fallback's too;
  - `capture_unavailable_reason`;
  - the `mic_indicator` texts.

  `TrayModel::new` takes the `Lang`. `mic_indicator` returns a `Text`-backed indicator that the view renders with `ViewPlatform.lang`. `CHIP_TOOLTIP` becomes an entry, and `chip_tooltip` takes rendered strings.

- [x] The mic-on refusal (`MIC_ON_REFUSAL`) becomes a typed `MicRefusal`. `MicToggle.refusal` and `refuse_edit` carry it:
  - the window's checkbox tooltip renders it in the window's language;
  - the tray warning and the `"{reason}; the mic stays off"` log use its `Display`, today's text.
- [x] Separate the status log from the tray. A pure `MicStatusLog` (or one function) decides when to log, and what, from the English rendering (`mic_status_label(…).render(Lang::En)`) exactly as today, including the `virtual_mic_hint` line, which the log keeps in English. The tray gets the label in the shell's language. `refresh_mic_status` uses both.
- [x] Tests:
  - `from_tag` and `from_preferred` over every acceptance example: `ru`, `ru-RU`, `ru_RU.UTF-8`, `RU-by`, `ru@latin` and `ru.` give Russian; `en-US`, `uk-UA`, `be`, `rus`, `C`, an empty tag, an empty list and garbage give English; the lists `en, ru` and `fr, ru` give English;
  - `posix_language_tag` over every example of the requirement, with unset and empty variables, invalid bytes and `::`;
  - `first_multi_sz`;
  - the tray model, `mic_status_label`, `mic_indicator` and the refusal in both languages; the English expectations are unchanged from Task 1, and the Russian ones are independent literals;
  - the not-found text of every OS's entry in both languages;
  - the status-log decision through `capture_logs`, run once per language against the same English expectations, including a transition where the status changes while the tray label stays the same (it emits nothing in both languages);
  - the font table takes the converted texts from the catalogue.
- [x] Run the gates; they must pass before Task 3.

### Task 3: Typed config, edit and reload errors

**Files:**

- Modify: `crates/app/src/config.rs`, `crates/app/src/config_edit.rs`, `crates/app/src/controller.rs`, `crates/app/src/app.rs`, `crates/app/src/window/view/mod.rs`, `crates/app/src/window/view/tests.rs`, `crates/app/src/text/*`

- [x] `ConfigLoadError { path, kind: Read(io detail as String) | Parse(toml message) }`. Its English rendering and `Display` are today's chain ("failed to read config …: …", "failed to parse config …: invalid config: …"). `config::load` returns it. `ConfigState::Broken` keeps it in place of the `String`.
- [x] `EditFailure`, one enum for everything an edit or a reload can fail with:
  - `Refused(Refusal)`;
  - `Mic(MicRefusal)`;
  - `Update { path, step }`, where `step` is one of lock busy, lock (io), read, parse, would-be-invalid, write or no file name;
  - `Edit(EditError)`;
  - `Load(ConfigLoadError)`.

  `EditError::Invalid(String)` becomes typed variants: a gain that is not a number (`gain`), `mic` not a table, a sound entry not a table (`index`), `sound` not an array of tables, a sound entry not in the file (`index`). The English rendering and `Display` reproduce today's `{err:#}` text byte for byte.

- [x] `update_config`/`edit_config`, `Controller::edit`, `toggle_mic` and `reload` return the typed errors; `anyhow` stays only where no UI shows the result.
- [x] `WindowHost::edit`/`reload` and `Host` in `app.rs` return `EditFailure`. The message bar and the banner render through the catalogue in the view's language: the app-written layers are translated, and the io, TOML and path details are shown as they are. Every log keeps `Display` (`"{err:#}; keeping the previous config"` and the rest).
- [x] Tests:
  - every failure kind in both languages (English equal to the Task 1 goldens, Russian independent);
  - the banner and the message bar through headless frames in both languages;
  - log capture for a failed load, a failed edit and a failed reload, run per language against the same English lines;
  - the existing `downcast_ref` tests become matches on the typed error with the same meaning.
- [x] Run the gates; they must pass before Task 4.

### Task 4: Typed sound, hotkey and audition errors

**Files:**

- Modify: `crates/app/src/config.rs` (`SoundSource::resolve`), `crates/app/src/hotkeys.rs`, `crates/app/src/sound_list.rs`, `crates/app/src/actions.rs`, `crates/app/src/cli.rs`, `crates/app/src/hotkey_capture.rs`, `crates/app/src/window/model.rs`, `crates/app/src/window/audition.rs`, `crates/app/src/window/view/mod.rs`, `crates/app/src/text/*`

- [x] `ResolveError::{EmptyPath, UnknownBuiltin { raw }}`. `Display` is today's text, the list of available built-ins included. `cli.rs` keeps "cannot play {path}: {err}".
- [x] `Unplayable::{Resolve(ResolveError), Load(Arc<LoadError>)}`. The decode cache keeps an `Arc` (`LoadError` is not `Clone`). Rendering: the engine's layer ("cannot read", "unsupported format", "no audio track", "decode error", "no audio frames") is translated; the label, the io error and the decoder's reason are shown as they are. `Display` is today's text for the warnings. `SoundItem.unplayable`, `RowView.playable` and the disabled Play tooltip carry or render it.
- [x] `parse_hotkey` returns `HotkeyParseError { spec, detail }`. Its `Display` is "invalid hotkey {spec:?}: {detail}", for the `claim` warnings. `HotkeyProblem::Invalid` holds it.
- [x] `describe(problem, lang)` renders:
  - the blank name;
  - the invalid hotkey, translating the "invalid hotkey" layer and keeping the crate's detail;
  - the duplicate's owner ("Stop all", the quoted row name, or "another sound") through catalogue entries, worded in Russian without case inflection («Эта горячая клавиша уже занята: …»).
- [x] Audition errors:
  - `Auditions::toggle -> Result<(), AuditionError>`, where `AuditionError` is `CannotPlay { name, reason: ResolveError }` or `Spawn(SpawnError::{NoExecutable, Start, Waiter}(detail))`;
  - `exited -> Option<AuditionFailure>`, where `AuditionFailure` is `Child(extracted)`, `NoOutput { status }` or `Wait { detail }`.

  `failure_message`'s extraction is unchanged: the last `Error:` line with every retained line after it, else the last non-empty line, the backtrace hint skipped, `Error:` matched in both languages. The extracted text is shown as it is; the fallback and the launch and wait context are translated.

- [x] `add_file` returns `NotUtf8Path(PathBuf)`, rendered in the view's language.
- [x] Tests:
  - every form in both languages, English equal to the goldens;
  - the audition with a multi-line, an unmarked and an empty stderr in both languages;
  - the CLI's `play` messages unchanged;
  - the unplayable warning through log capture, unchanged.
- [x] Run the gates; they must pass before Task 5.

### Task 5: Engine fallbacks and a language-neutral mic report

**Files:**

- Modify: `crates/engine/src/{error,cpal_sink,sink,engine,lib}.rs` (and the fakes in `test_support.rs`), `crates/app/src/mic_report.rs`, `crates/app/src/hotkeys.rs`, `crates/app/src/cli.rs`, `crates/app/src/window/report.rs`, `crates/app/src/window/view/mod.rs`, `crates/app/src/actions.rs`, `crates/app/src/tray.rs`, `crates/app/src/platform/*`, `crates/app/src/text/*`

- [x] Engine:
  - `DeviceName::{Named(String), Unknown}`, whose `Display` is the name or today's `<unknown device>`, replaces the `String` in `StreamInfo.device_name`, `DeviceLabels.name`, `MicStatus::Active { device }`, `CaptureStatus::Running` and every other field filled from `device_name()` (`MicProbe::excluded_default` and `BuildError::FeedbackExcluded` if they are);
  - `BuildError::Backend` carries `BackendDetail::{Message(String), NoHost}`, whose `Display` is today's text and whose `BuildErrorKind` is unchanged.

  Re-export the new types. Engine logs are unchanged.

- [x] Notes become typed `ConfigNote`s, each with today's English `Display`:
  - no config file;
  - unreadable (detail);
  - malformed (`ConfigLoadError`);
  - cannot locate (detail);
  - a NaN gain (`what`);
  - a clamped gain (`what`, `value`, `clamped`);
  - a NaN master gain (`default`);
  - an empty `virtual_device` (`default`).

  They come from `raw_config_at`, `clamp_gain`, `resolve_master_gain`, `resolve_mic` and `cli_config_path`. `MicCheck.notes: Vec<ConfigNote>`. The places that log notes use `Display`, so `play` and the app log exactly what they log today.

- [x] `format_mic_check(check, missing_hint: Text, lang) -> MicReport` renders every line, `describe(info, lang)` (`Hz`/`ch`, or `Гц`/`кан.`), `access_text`, each problem line and each `BuildError` through the catalogue:
  - the engine's own layer is translated;
  - the backend's detail and the real device names are shown verbatim;
  - `DeviceName::Unknown` and `BackendDetail::NoHost` are translated.

  `platform::virtual_device_missing_hint() -> Text` per OS (and the fallback). `mic-check` renders `Lang::En`. `play` still probes nothing and logs only its notes in English. `ReportPanel` renders in the view's language.

- [x] The tray and the chip render `DeviceName` through the catalogue too.
- [x] Tests:
  - the Task 1 fixtures unchanged, byte for byte, through `mic-check`'s English path;
  - Russian expectations for a missing config, a clamped gain, a backend error with its detail kept, and a successful stream description;
  - a real device named exactly `<unknown device>` and a real backend message spelled exactly "no audio host could be opened" are shown verbatim in Russian, while the fallbacks are translated;
  - each platform's missing-device hint in both languages;
  - the engine's tests updated for the new types.
- [x] Run the gates; they must pass before Task 6.

### Task 6: Typed install failures and the missing-device block in both languages

**Files:**

- Modify: `crates/app/src/install/{runner,archive,manifest,driver,driver_runner,driver_flow,flow,note}.rs`, `crates/app/src/window/device_block.rs`, `crates/app/src/platform/{mod,macos,windows,linux}.rs` (`virtual_mic_hint`, `DeviceSetup`), `crates/app/src/app.rs`, `crates/app/src/text/*`

- [x] `FailReason`, one enum for the runners' failures, each with its typed values and an io or OS detail kept as text:
  - the VB-CABLE runner: lock, cleanup, no folder, create folder, `Pack(PackError)`, launch (detail), lost track (detail);
  - the driver runner: broken manifest (detail), no longer matches (`Mismatch`), non-UTF-8 path, cannot start (detail);
  - the app's unstarted cases: not available, no payload, no thread (detail).

  `PackError` and `NameProblem` (and the manifest's `Mismatch`) render through the catalogue. Their `Display` stays today's text.

- [x] Add `text::ru_plural(n, one, few, many)`. It is used for every count inside a Russian sentence (`TooManyEntries { count, max }`, `TooLarge { max }` bytes, the manifest's lengths, anything else found). Test it at 0, 1, 2, 5, 11, 12, 21, 22, 25, 111 and 112, and the messages at 1, 2, 5, 11, 21 and 111.
- [x] `runner::Step::Failed(FailReason)` and `DriverStep::Failed(FailReason)`.
- [x] `DriverStep::NotCommitted(TxStep)` and `OfferNote::NotCommitted(TxStep)`. `TxStep` gets a hand-written `Debug` that prints its quoted wire word, so `?step` still logs `NotCommitted("copy")`.
- [x] `DriverStep::Unknown(UnknownCause)` and `OfferNote::Unknown(UnknownCause)`. `UnknownCause` is one of:
  - exited (`code`, excerpt);
  - signal (excerpt);
  - no result;
  - unexpected output (excerpt);
  - authorization failed (`code`, excerpt);
  - the runner ended without a result.

  Excerpts go through the existing `diagnostic` sanitization. The English rendering and `Display` are today's string, the 300-character cut over the composed English text included. The Russian rendering cuts the excerpt the same way and keeps saying that it is unknown whether the files were copied.

- [x] `OfferNote::Failed(FailReason)` and `InstallState::Installed { enable: Option<Result<(), EditFailure>> }`. `enable_mic_after_install` stops flattening the error.
- [x] `DeviceSetup::Hint(Text)` and `Driver { hint: Text }`; `platform::virtual_mic_hint() -> Text`. The status log line renders it in English.
- [x] `device_block` returns lines built from catalogue entries and typed values, rendered with a `Lang`. This covers:
  - `INTRO`, the VB-CABLE and driver texts;
  - every status line;
  - every note and failure text;
  - the buttons, through `install_button_text`;
  - the post-install note (`note_text`, `MIC_ACCESS_DENIED_NOTE`, the enable failure);
  - `custom_not_found`;
  - `RESTART_NEEDED`, `ALREADY_RUNNING`, the three not-confirmed texts and `DRIVER_NO_PRIVILEGES_TEXT`.

  Codes stay exactly what each surface shows today: the exit code, the step, the denial code inside its excerpt. Wire words appear only in English and inside raw excerpts; a recognized step or reason is named in Russian. `capitalized` works on the rendered text in both languages. The Russian texts follow the glossary and keep every caution: the not-confirmed and unknown texts claim no more than the English ones, and the driver approval keeps both warnings.

- [x] Pure log functions. The shell's step handlers (`on_driver_install`, the VB-CABLE step handler) emit their logs through small functions that take the step and the language next to the rendering they feed.
- [x] Tests:
  - every block state and note in both languages;
  - the existing English fact tests stay English cases (`the_not_confirmed_texts_never_claim_a_working_driver`, the approval's password and audio-stop facts, no privileges, the step and unknown texts, `RESTART_NEEDED`), each with an independent Russian expectation (for example, the Russian not-confirmed texts say the files were copied, name the unconfirmed step, advise «перезагрузите Mac» and contain no claim of a working driver);
  - one failed event (`NotCommitted(Copy)`, a `Failed`, an `Unknown`) gives a Russian block line and the unchanged English log, through `capture_logs` per language;
  - the `Unknown` line in Russian still says it is unknown whether the files were copied;
  - each platform's setup hint in both languages.
- [x] Run the gates; they must pass before Task 7.

### Task 7: The rest of the window's texts, accessibility names and the picker

**Files:**

- Modify: `crates/app/src/window/view/{mod,widgets,tests}.rs`, `crates/app/src/window/model.rs` (`REFUSED_TEXT`), `crates/app/src/window/report.rs`, `crates/app/src/text/*`

- [x] Every remaining text in the view comes from the catalogue, rendered with `ViewPlatform.lang`:
  - `WAYLAND_NOTICE`;
  - the volume labels and tooltips;
  - `HOTKEY_TOOLTIP`, `PLAY_TOOLTIP`, `MIC_BOX_LABEL`/`TOOLTIP`, `SETTINGS`/`TOOLTIP`;
  - `CHECKING`, `MIC_OFF_SUFFIX`, `BROKEN_TEXT`, `RELOAD`, `DISMISS`;
  - `ADD_SOUND`/`TOOLTIP`, `LIST_CAPTION`;
  - `PLAY`/`STOP`, `REMOVE`/`TOOLTIP`;
  - `MINIMIZE_*`, `STOP_ALL_*`;
  - `WAITING`, `PRESS_A_KEY`, `NO_HOTKEY`;
  - `REFUSED_TEXT`;
  - the accessibility-only `BANNER_LABEL`, `BLOCK_LABEL` and `NOTE_LABEL`.

  `TITLE` ("Sound-Babound") is on `SAME_IN_BOTH`. The toolbar count stays a bare number.

- [x] `audio_file_dialog(lang)` sets the localized title and filter name.
- [x] Add a text-level test, like the colour-literal scan. It refuses string literals containing a letter in the non-test code of `window/view/`, `window/model.rs`, `window/device_block.rs`, `window/report.rs` and `tray.rs`, except a short explicit allowlist (egui style names, menu ids, the measuring `PLACEHOLDER`).
- [x] Tests:
  - headless frames in both languages assert the header, the volume panel, the toolbar, Play/Stop, the hotkey field's states, the settings page, the banner and the message bar texts, and the accessibility labels of the notice cards, the remove cross and the message bar's dismiss;
  - the picker's title and filter in both languages;
  - the scan test.
- [x] Run the gates; they must pass before Task 8.

### Task 8: Language-dependent widths, the layout matrix and font coverage from the catalogue

**Files:**

- Modify: `crates/app/src/window/layout.rs`, `crates/app/src/window/view/{mod,widgets,tests}.rs`

- [x] `layout::Widths::of(Lang) -> { play, hotkey, volume_label, percent }`. English is exactly 56, 140, 112 and 44. The Russian values come from measuring the Russian texts in the shipped fonts with room for icons, dots and padding. `columns(width, lang)` and `volume_columns(width, lang)` use them, and so does the settings page's Stop all field. The existing English layout tests keep their numbers.
- [x] Record each fixed control's rect, its text's full bounds and whether its text was elided in `widgets::records()`. This covers buttons with their icon's room, the volume labels, the captions, the Settings switch, the checkboxes, and the hotkey field's "Waiting…" and "Press a key…" states.
- [x] The headless matrix: both languages × both themes × `DEFAULT_SIZE` and `MIN_SIZE` × both pages, with the block, the note, a long report and a long message shown, and both hotkey capture states driven on a row and on the Stop all field. Assert that:
  - every fixed control's text bounds lie inside the control;
  - no fixed label and neither hotkey prompt is elided, while a long configured binding keeps its end elision and the chip its tooltip-backed elision;
  - nothing leaves the window;
  - nothing scrolls horizontally;
  - the slider is at least `MIN_SLIDER_WIDTH` at `MIN_SIZE`;
  - every scrolled item can be reached.
- [x] The built-in labels still fit their name column at `DEFAULT_SIZE` in both languages. "400%" fits `percent` in both.
- [x] The font coverage test builds its `(text, family)` table from `Text::samples()` rendered in both languages, in each entry's painting: upper-cased for captions, monospace for the report lines and the error insets. It adds the formatted report (both languages) and the formatted error messages. `NotPainted` entries are left to the catalogue test.
- [x] Run the gates; they must pass before Task 9.

### Task 9: macOS administrator prompt per language

**Files:**

- Modify: `crates/app/src/platform/macos_driver.rs`, `crates/app/src/platform/mod.rs` (`driver_backend` and its fallback), `crates/app/src/app.rs`, `crates/app/src/window/view/mod.rs` (`ViewPlatform::current`), `crates/app/src/window/device_block.rs`, `crates/app/src/text/*`

- [x] `DRIVER_PROMPT` becomes a catalogue entry (`NotPainted`). It is a fixed text per language, never built from input.
- [x] `privileged_script(lang)` substitutes it through the existing `applescript_string`.
- [x] `MacDriverBackend { lang }`, and `platform::driver_backend(lang)` (the shell passes its language). The script still goes as UTF-8 on `osascript`'s stdin with a cleared environment.
- [x] Tests (macOS, nothing elevated):
  - `the_wrapper_text_is_ascii` keeps its assertions for `WRAPPER_HANDLERS`, `WRAPPER_RUN` and the English prompt; the Russian prompt is asserted non-ASCII;
  - `the_privileged_handler_elevates_the_system_profile_with_the_prompt` checks both languages;
  - `the_privileged_script_compiles` compiles both complete scripts with `osacompile`, and runs neither;
  - a round trip: a harmless non-privileged run handler, `on run argv` returning `"@DRIVER_PROMPT@"` with the placeholder substituted by the same production substitution, goes through `run_osascript`, and its stdout equals the exact Russian prompt, «» included;
  - the existing device-block prompt test in both languages.
- [x] Run the gates; they must pass before Task 10.

### Task 10: macOS bundle: the Russian microphone permission text

**Files:**

- Create: `crates/app/macos/ru.lproj/InfoPlist.strings`
- Modify: `crates/app/macos/Info.plist`, `scripts/bundle-macos.sh`, `crates/app/tests/bundle_macos.rs`, `crates/app/src/platform/mod.rs` (plist test), `crates/app/src/text/*`

- [x] `Info.plist` keeps `CFBundleDevelopmentRegion` `en` and the English `NSMicrophoneUsageDescription`, and adds `CFBundleLocalizations` (`en`, `ru`).
- [x] `ru.lproj/InfoPlist.strings` (UTF-8) holds the Russian `NSMicrophoneUsageDescription`. The text is a catalogue entry (`NotPainted`) whose English rendering is the plist's value.
- [x] `bundle-macos.sh` creates `Contents/Resources/ru.lproj`, copies the strings file with `ditto --norsrc --noextattr --noacl --noqtn` and lints it with `plutil -lint`. This happens after the plist lint and before signing. Update the header comment. The signing rules are unchanged: no `--deep` signing, the driver not re-signed, `--strict --deep` verification.
- [x] The gate replaces only the `!Contents/Resources` assertion with checks, shared by both modes in `check_bundle`, that:
  - `Resources` holds exactly `ru.lproj/InfoPlist.strings`;
  - the plist declares `en` and `ru`;
  - the English value is the plist's;
  - the Russian value parses with `plutil` and equals the expected text.

  Every other check stays: `PlugIns` holds only the driver, the listing tool is not packaged, the deep signature, the manifest, the slices, the archive checks.

- [x] The plist unit test checks `CFBundleLocalizations`, and that the plist value and the strings file value equal the catalogue entry's English and Russian renderings.
- [x] Run `bash -n scripts/bundle-macos.sh`. Run the bundle gate in its build mode (universal: both Darwin targets are installed, so the archive checks run and must pass). Run its existing-bundle mode on a bundle from `bash scripts/bundle-macos.sh`. Nothing is launched and the microphone is never opened.
- [x] Run the gates; they must pass before Task 11.

### Task 11: Verify acceptance criteria

- [x] Walk the acceptance list and name each criterion's test:
  - the pure decision and the Linux algorithm; (`lang::tests::{russian_tags_give_russian, every_other_tag_gives_english, the_first_preference_decides, english_is_the_default}`, `platform::tests::{the_posix_language_comes_from_the_locale_or_language, the_first_multi_string_entry_is_the_preferred_language}`)
  - the catalogue walk and the checker's dropped and swapped cases; (`text::tests::{every_entry_has_both_renderings_with_every_value_in_order, the_checker_rejects_a_dropped_value, the_checker_rejects_two_swapped_values, the_checker_rejects_an_empty_or_untranslated_rendering}`)
  - the layout matrix and the catalogue-fed font test; (`view::tests::the_layout_matrix_holds_in_{english,russian}_at_the_{default,minimum}_size`, `the_shipped_fonts_cover_every_fixed_ui_string`, `text::tests::the_shipped_fonts_cover_cyrillic`, `the_built_in_labels_fit_the_default_size`)
  - the tray, the indicator, the block, the problem descriptions, the composed errors and the window report in both languages; (`tray::tests::{the_rows_read_in_russian, every_indicator_text_reads_in_russian}`, `device_block::tests::{every_install_state_and_note_reads_in_russian, the_russian_blocks_and_note, the_russian_not_confirmed_texts_never_claim_a_working_driver, the_russian_unknown_lines_say_the_copy_is_unknown}`, `model::tests` `describe(…, Lang::Ru)` cases, `config::tests::{a_load_error_renders_in_both_languages, every_update_step_renders_in_both_languages}`, `config_edit::tests::every_edit_error_renders_in_both_languages`, `controller::tests::every_refusal_renders_in_both_languages`, `install::fail::tests::every_reason_renders_in_both_languages`, the new `archive::tests::every_name_problem_and_pack_error_renders_in_both_languages` and `text::tests::every_build_error_renders_in_both_languages`, `report::tests::the_report_is_rendered_in_the_view_language`, the `mic_report` Russian cases)
  - the byte-exact English report fixtures and the unchanged default template (its existing byte test); (`mic_report::tests` `assert_fixture` over the 18 files in `testdata/report/` through `cli::mic_check_report`; `paths::tests::ensure_default_config_creates_once_and_never_overwrites` and `config::tests::default_template_lists_the_builtin_set_with_rimshot_on_a_hotkey`; `DEFAULT_CONFIG` is byte-identical to the merge base)
  - the log captures per language; (`tray::tests::the_status_log_keeps_english_in_every_language`, `app::tests::{failed_edits_and_reloads_log_the_same_english_in_both_languages, a_failed_install_step_logs_english_and_shows_the_window_s_language}`, `actions::tests::playing_an_unplayable_sound_logs_its_reason_as_today`)
  - the prompt tests; (`macos_driver::tests::{the_wrapper_text_is_ascii, the_privileged_handler_elevates_the_system_profile_with_the_prompt, the_privileged_script_compiles, the_russian_prompt_arrives_through_osascript_unchanged}`)
  - the bundle gate in both modes, with the archive checks on a universal bundle. (build mode: 7 passed, universal, archive checks run; existing-bundle mode on `target/release/Sound-Babound.app`: 7 passed)
- [x] Run the full test suite: `cargo test --workspace`.
- [x] Run the linters and checks:
  - `cargo fmt --all -- --check`;
  - `cargo clippy --workspace --all-targets`;
  - `cargo check --workspace --target x86_64-pc-windows-msvc`;
  - `cargo clippy --workspace --all-targets --target x86_64-pc-windows-msvc -- -D warnings`;
  - the stub Linux clippy cross-check;
  - the driver's loom and no-panic checks;
  - `bash -n` on the scripts;
  - `SOUND_BABOUND_BUNDLE_CHECK=1 cargo test -p sound-babound --test bundle_macos`.
- [x] Confirm 80 %+ coverage of the new pure code (`lang.rs`, `text/`, the new typed errors and their renderings). (measured with `-C instrument-coverage` and Xcode's `llvm-cov` over the app's unit tests: `lang.rs` 100 %, `install/fail.rs` 100 %, `text/mod.rs` 97 % of regions, every entry of `text/entries.rs` rendered in both languages by the sample walk; the changed non-test lines of the branch 91 % in all; the uncovered pack, name and build error mappings got the two new tests above)

### Task 12: Update documentation

- [x] `CLAUDE.md`, in the file's existing style:
  - `lang.rs` and the per-OS `system_language`, with its rules;
  - `text/` (the catalogue macro, `Text`, the painting kinds, `SAME_IN_BOTH`, the checker, `ru_plural`);
  - that the language is read once at startup and passed explicitly;
  - what is and is not translated;
  - the typed errors and notes, with their English `Display` for logs and the CLI;
  - the log and tray separation of the mic status;
  - `DeviceName` and `BackendDetail` in the engine;
  - the `Widths::of(Lang)` layout;
  - the prompt per language and `MacDriverBackend { lang }`;
  - the bundle's `ru.lproj` and the gate's new checks;
  - the rule for adding a new text: one catalogue entry with both renderings and a sample, never a literal in the view, model, block, tray or report; Russian follows the glossary, «вы», «…», «ё», no exclamation marks.
- [x] `README.md`: one note in the features list that the app is available in English and Russian and follows the system language (the CLI, logs and config stay English).
