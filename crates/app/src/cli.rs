//! Command-line interface.
//!
//! With no subcommand the app starts the soundboard (its window, the tray and
//! the hotkeys). `play [FILE]` plays a single sound headlessly and exits;
//! `FILE` is a path or `builtin:<name>`, and without it `play` plays the
//! built-in Rimshot.
//! `mic-check` reports whether the virtual microphone can work, without
//! opening a stream.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use babound_engine::{Engine, MicSettings, MicStatus, Sound, StartError, probe_mic};
use clap::{Parser, Subcommand};

use crate::actions::mic_settings;
use crate::config::{ConfigNote, MicConfig, SoundSource};
use crate::hotkeys::{MAX_GAIN, MIN_GAIN};
use crate::lang::Lang;
use crate::mic_report::{
    MicCheck, MicReport, PlayConfig, check_with, format_mic_check, mic_config_at, play_config_at,
};
use crate::platform;

#[derive(Debug, Parser, PartialEq)]
#[command(name = "sound-babound", version, about)]
pub struct Cli {
    /// Subcommand to run. Omit it to start the soundboard (its window and tray).
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum Command {
    /// Play a sound through the default output device and exit. With
    /// `[mic] enabled = true` in the config it also plays on the virtual mic.
    Play {
        /// Audio file to play (WAV, FLAC, OGG Vorbis, MP3), or a sound built
        /// into the app as `builtin:<name>` (for example `builtin:airhorn`;
        /// the names are in `SOURCES.md`, and an unknown one lists them).
        /// Omit it to play the built-in Rimshot.
        file: Option<PathBuf>,
        /// Play on the default output only, never into the virtual mic,
        /// whatever `[mic] enabled` says.
        #[arg(long)]
        output_only: bool,
        /// The master volume, from 0 to 4 (1 is the file's own level);
        /// overrides the config's `master_gain`.
        #[arg(long, value_name = "G", value_parser = parse_gain, allow_negative_numbers = true)]
        master_gain: Option<f32>,
        /// The sound's own volume, from 0 to 4, applied on top of the master
        /// volume.
        #[arg(long, value_name = "G", value_parser = parse_gain, default_value_t = 1.0,
              allow_negative_numbers = true)]
        gain: f32,
    },
    /// Check the virtual mic setup: the virtual device, the microphone input
    /// and the microphone permission. Opens no stream and plays nothing;
    /// exits non-zero when the virtual mic cannot work.
    MicCheck,
}

/// How often `play` checks whether playback has finished.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// How long `play` waits for the mixer to pick up the play command. The
/// engine keeps retrying when there is no output device, so without a limit a
/// machine with no audio output would wait forever.
const START_TIMEOUT: Duration = Duration::from_secs(10);

/// How long `play` waits for the mic sink after the monitor is up. Past it,
/// `play` warns and plays on the monitor only.
const MIC_START_TIMEOUT: Duration = Duration::from_secs(3);

/// Slack added to the reported output latency before `play` stops the
/// stream. It covers the poll interval; the reported latency already
/// includes the duration of the last callback's buffer.
const OUTPUT_DRAIN_MARGIN: Duration = Duration::from_millis(200);

/// The most output latency `play` waits out, so a bogus backend timestamp
/// cannot hold the process.
const MAX_OUTPUT_LATENCY: Duration = Duration::from_secs(5);

/// How long past the sound's own duration `play` waits for it to finish.
/// If the output device disappears mid-playback the voice never finishes,
/// so without a limit `play` would wait forever.
const FINISH_MARGIN: Duration = Duration::from_secs(10);

/// Parses a `--master-gain` or `--gain` value: a finite number, clamped to
/// [`MIN_GAIN`, `MAX_GAIN`].
fn parse_gain(text: &str) -> Result<f32, String> {
    let gain: f32 = text
        .trim()
        .parse()
        .map_err(|_| format!("{text:?} is not a number"))?;
    if !gain.is_finite() {
        return Err(format!("{text:?} is not a finite number"));
    }
    Ok(gain.clamp(MIN_GAIN, MAX_GAIN))
}

/// Plays `file` (or the built-in Rimshot) through the default output device and
/// returns once it has finished. With the mic enabled in the config, it also
/// plays on the virtual mic, unless `output_only` is set. It plays at the
/// config's `master_gain` (or `master_gain`, the `--master-gain` flag) times
/// `gain` (the `--gain` flag, the sound's own gain).
///
/// The sound is decoded before any audio starts, so a bad file fails fast
/// with an error that names it. Ctrl+C terminates the process the default
/// way.
pub fn run_play(
    file: Option<PathBuf>,
    output_only: bool,
    master_gain: Option<f32>,
    gain: f32,
) -> Result<()> {
    let sound = load_play_sound(file.as_deref())?;
    let (config, notes) = cli_play_config();
    let config = play_config(config, output_only, master_gain);
    for note in &notes {
        tracing::info!("{note}");
    }
    tracing::info!(
        sound = sound.label(),
        frames = sound.frames(),
        sample_rate = sound.sample_rate(),
        channels = sound.channels(),
        mic = config.mic.enabled,
        master_gain = config.master_gain,
        gain,
        "playing"
    );

    let mut engine = Engine::start().context("failed to start the audio engine")?;
    let outcome = play_to_end(&mut engine, &sound, &config, gain);
    engine.shutdown();
    outcome
}

/// The play config a `play` runs with: the mic off with `output_only` (see
/// [`play_mic_config`]) and the master gain overridden by `master_gain`.
fn play_config(config: PlayConfig, output_only: bool, master_gain: Option<f32>) -> PlayConfig {
    PlayConfig {
        master_gain: master_gain.unwrap_or(config.master_gain),
        mic: play_mic_config(config.mic, output_only),
    }
}

/// The [`Engine`] methods a headless play uses, so [`play_to_end`] can be
/// tested with a fake engine.
trait PlayEngine {
    fn set_master_gain(&self, gain: f32) -> bool;
    fn set_mic(&mut self, settings: Option<MicSettings>) -> Result<(), StartError>;
    fn has_output(&self) -> bool;
    fn has_mic_output(&self) -> bool;
    fn mic_status(&self) -> MicStatus;
    fn commands_applied(&self) -> u64;
    fn play(&self, sound: &Sound, gain: f32) -> bool;
    fn active_voices(&self) -> usize;
    fn output_latency(&self) -> Duration;
}

impl PlayEngine for Engine {
    fn set_master_gain(&self, gain: f32) -> bool {
        Engine::set_master_gain(self, gain)
    }
    fn set_mic(&mut self, settings: Option<MicSettings>) -> Result<(), StartError> {
        Engine::set_mic(self, settings)
    }
    fn has_output(&self) -> bool {
        Engine::has_output(self)
    }
    fn has_mic_output(&self) -> bool {
        Engine::has_mic_output(self)
    }
    fn mic_status(&self) -> MicStatus {
        Engine::mic_status(self)
    }
    fn commands_applied(&self) -> u64 {
        Engine::commands_applied(self)
    }
    fn play(&self, sound: &Sound, gain: f32) -> bool {
        Engine::play(self, sound, gain)
    }
    fn active_voices(&self) -> usize {
        Engine::active_voices(self)
    }
    fn output_latency(&self) -> Duration {
        Engine::output_latency(self)
    }
}

/// Sets the master gain, waits for the monitor, starts the mic path if
/// `config.mic` is enabled, plays `sound` at `sound_gain` and waits until it
/// has finished and the outputs have had time to drain.
///
/// The master gain is set before the mic path starts, so both paths play at
/// it (a mic path starts at the engine's current master gain). The mic path
/// runs without the capture: a headless play only puts the sound on the
/// virtual mic, so it never opens the microphone (or asks for its
/// permission). It does not create the Linux virtual device either; that is
/// the tray's job.
fn play_to_end(
    engine: &mut impl PlayEngine,
    sound: &Sound,
    config: &PlayConfig,
    sound_gain: f32,
) -> Result<()> {
    let mic = &config.mic;
    // Counted before the gain is queued: once the count has moved past it,
    // the monitor has applied the gain, so it cannot be mistaken for the
    // play's own command below.
    let before_gain = engine.commands_applied();
    let gain_queued = engine.set_master_gain(config.master_gain);
    if !gain_queued {
        tracing::warn!("the engine rejected the master gain; playing at full volume");
    }
    // A play queued while no stream runs is dropped, so wait for one first.
    wait_for_output(|| engine.has_output(), POLL_INTERVAL, START_TIMEOUT)?;
    if gain_queued
        && !poll_until(
            || engine.commands_applied() > before_gain,
            POLL_INTERVAL,
            START_TIMEOUT,
        )
    {
        tracing::warn!("the output did not apply the master gain in time");
    }
    if let Some(settings) = headless_mic_settings(mic)
        && let Err(err) = engine.set_mic(Some(settings))
    {
        tracing::warn!(error = %err, "cannot start the virtual mic; playing on the monitor only");
    }
    if mic.enabled && !poll_until(|| engine.has_mic_output(), POLL_INTERVAL, MIC_START_TIMEOUT) {
        tracing::warn!(
            status = ?engine.mic_status(),
            "the virtual mic did not come up within {}s; playing on the monitor only",
            MIC_START_TIMEOUT.as_secs()
        );
        engine
            .set_mic(None)
            .context("failed to stop the virtual mic")?;
    }

    // Each running path applies the play once.
    let expected = 1 + u64::from(engine.has_mic_output());
    let baseline = engine.commands_applied();
    if !engine.play(sound, sound_gain) {
        bail!("the engine rejected the play command: the output stream went away");
    }
    wait_for_playback(
        || {
            (
                engine.commands_applied().saturating_sub(baseline),
                engine.active_voices(),
            )
        },
        expected,
        POLL_INTERVAL,
        START_TIMEOUT,
        sound_duration(sound) + FINISH_MARGIN,
    )?;
    // The mixers report no voices once they have rendered the last samples,
    // but those have not reached the outputs yet; stopping now would cut them
    // off. The engine reports the larger latency of the two paths.
    thread::sleep(output_drain(engine.output_latency()));
    Ok(())
}

/// The `[mic]` table a `play` runs with: with `output_only` the mic is off,
/// whatever the config says, so neither the mic sink nor the wait for it
/// starts.
fn play_mic_config(mic: MicConfig, output_only: bool) -> MicConfig {
    MicConfig {
        enabled: mic.enabled && !output_only,
        ..mic
    }
}

/// The mic settings of a headless play: `None` with the mic off, and never
/// a capture, so `play` does not open the microphone.
fn headless_mic_settings(mic: &MicConfig) -> Option<MicSettings> {
    mic_settings(mic, false)
}

/// Reports whether the virtual mic can work with the `[mic]` config and
/// returns the process exit code: non-zero when it cannot.
///
/// It reads the config file without creating it, resolves the devices
/// through [`probe_mic`] and prints the report. It opens no stream and plays
/// nothing; on Linux it does not create the virtual device.
pub fn run_mic_check() -> Result<ExitCode> {
    let (config, mic, notes) = cli_mic_config();
    // Probe the devices even with the mic off, so the setup can be checked
    // before turning it on.
    let check = check_with(config, mic, notes, platform::microphone_access(), probe_mic);
    let report = mic_check_report(&check);
    print!("{}", report.text);
    Ok(if report.available {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The report `mic-check` prints: always in English, like the rest of the
/// CLI, with the platform's advice for a virtual device that is not found.
pub(crate) fn mic_check_report(check: &MicCheck) -> MicReport {
    format_mic_check(check, platform::virtual_device_missing_hint(), Lang::En)
}

/// The config file at its usual path, or the note that it cannot be
/// located (the CLI then uses the defaults).
fn cli_config_path() -> Result<PathBuf, ConfigNote> {
    crate::paths::config_file().map_err(|err| ConfigNote::CannotLocate {
        detail: format!("{err:#}"),
    })
}

/// The play config the CLI uses, from the config file at its usual path,
/// with notes on anything that made it fall back. The file is never created.
fn cli_play_config() -> (PlayConfig, Vec<ConfigNote>) {
    match cli_config_path() {
        Ok(path) => play_config_at(&path),
        Err(note) => (PlayConfig::default(), vec![note]),
    }
}

/// The `[mic]` table the CLI uses, from the config file at its usual path,
/// with notes on anything that made it fall back. The file is never created.
fn cli_mic_config() -> (Option<PathBuf>, MicConfig, Vec<ConfigNote>) {
    match cli_config_path() {
        Ok(path) => {
            let (mic, notes) = mic_config_at(&path);
            (Some(path), mic, notes)
        }
        Err(note) => (None, MicConfig::default(), vec![note]),
    }
}

/// How long to keep the stream up after the mixer has finished: the output
/// latency the engine measured until the last written frame is played
/// (backend buffering, device latency and the callback buffer itself, so
/// large buffers and wireless outputs are covered), capped, plus a margin.
fn output_drain(latency: Duration) -> Duration {
    latency.min(MAX_OUTPUT_LATENCY) + OUTPUT_DRAIN_MARGIN
}

/// Decodes the sound `play` should play: `file` if given, otherwise the
/// built-in Rimshot. A UTF-8 argument goes through the same resolver as the
/// config, so `builtin:<name>` names an embedded sound and any other text is a
/// file path relative to the working directory. This is the same decode path
/// the tray uses.
pub fn load_play_sound(file: Option<&Path>) -> Result<Sound> {
    play_source(file)?.load().with_context(|| match file {
        Some(path) => format!("cannot play {}", path.display()),
        None => format!("cannot decode {}", crate::config::DEFAULT_SOUND.path),
    })
}

/// The sound `play` names: Rimshot without an argument, a UTF-8 argument
/// through the config's resolver (relative to the working directory), and a
/// non-UTF-8 one always as a file.
fn play_source(file: Option<&Path>) -> Result<SoundSource> {
    match file {
        Some(path) => match path.to_str() {
            Some(text) => SoundSource::resolve(text, Path::new(""))
                .map_err(|err| anyhow::anyhow!("cannot play {}: {err}", path.display())),
            None => Ok(SoundSource::File(path.to_path_buf())),
        },
        None => Ok(SoundSource::Builtin(crate::config::DEFAULT_SOUND)),
    }
}

/// How long `sound` plays at its own sample rate.
fn sound_duration(sound: &Sound) -> Duration {
    match sound.sample_rate() {
        0 => Duration::ZERO,
        rate => Duration::from_secs_f64(sound.frames() as f64 / f64::from(rate)),
    }
}

/// Polls `ready` every `poll` until it holds. Fails after `timeout`, which
/// means no output stream came up.
fn wait_for_output(ready: impl Fn() -> bool, poll: Duration, timeout: Duration) -> Result<()> {
    if !poll_until(ready, poll, timeout) {
        bail!(
            "no output stream within {}s: no usable output device",
            timeout.as_secs()
        );
    }
    Ok(())
}

/// Polls `ready` every `poll` until it holds. Returns false after `timeout`.
fn poll_until(ready: impl Fn() -> bool, poll: Duration, timeout: Duration) -> bool {
    let started = Instant::now();
    while !ready() {
        if started.elapsed() >= timeout {
            return false;
        }
        thread::sleep(poll);
    }
    true
}

/// Polls `probe` (returning `(commands_applied, active_voices)`, the command
/// count since the play was queued) every `poll` until every path has
/// applied the play (`expected` commands: one per running path) and no voice
/// is left on any path.
///
/// Fails if no path has applied the command within `start_timeout`, which
/// means no output stream came up, or if the paths are not done
/// `finish_timeout` after the first one applied it, which means an output
/// stopped mid-playback.
fn wait_for_playback(
    probe: impl Fn() -> (u64, usize),
    expected: u64,
    poll: Duration,
    start_timeout: Duration,
    finish_timeout: Duration,
) -> Result<()> {
    let started = Instant::now();
    let mut applied_at = None;
    loop {
        let (applied, voices) = probe();
        if applied >= 1 {
            if applied >= expected && voices == 0 {
                return Ok(());
            }
            let since = *applied_at.get_or_insert_with(Instant::now);
            if since.elapsed() >= finish_timeout {
                bail!(
                    "playback did not finish within {}s: the output device stopped",
                    finish_timeout.as_secs()
                );
            }
        } else if started.elapsed() >= start_timeout {
            bail!(
                "playback did not start within {}s: no usable output device",
                start_timeout.as_secs()
            );
        }
        thread::sleep(poll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    use crate::test_support::TempDir;

    /// A finish timeout no test reaches.
    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn no_args_means_tray_mode() {
        let cli = Cli::try_parse_from(["sound-babound"]).unwrap();
        assert_eq!(cli.command, None);
    }

    #[test]
    fn play_without_file_parses_with_no_file() {
        let cli = Cli::try_parse_from(["sound-babound", "play"]).unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Play {
                file: None,
                output_only: false,
                master_gain: None,
                gain: 1.0
            })
        );
    }

    #[test]
    fn play_output_only_flag() {
        let cli = Cli::try_parse_from(["sound-babound", "play", "--output-only"]).unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Play {
                file: None,
                output_only: true,
                master_gain: None,
                gain: 1.0
            })
        );
    }

    #[test]
    fn play_output_only_with_builtin() {
        let cli =
            Cli::try_parse_from(["sound-babound", "play", "--output-only", "builtin:airhorn"])
                .unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Play {
                file: Some(PathBuf::from("builtin:airhorn")),
                output_only: true,
                master_gain: None,
                gain: 1.0
            })
        );
    }

    #[test]
    fn play_accepts_a_dash_led_file_after_the_separator() {
        let cli = Cli::try_parse_from(["sound-babound", "play", "--", "-odd.wav"]).unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Play {
                file: Some(PathBuf::from("-odd.wav")),
                output_only: false,
                master_gain: None,
                gain: 1.0
            })
        );
    }

    #[test]
    fn play_with_file() {
        let cli = Cli::try_parse_from(["sound-babound", "play", "path.wav"]).unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Play {
                file: Some(PathBuf::from("path.wav")),
                output_only: false,
                master_gain: None,
                gain: 1.0
            })
        );
    }

    #[test]
    fn unknown_subcommand_is_rejected() {
        assert!(Cli::try_parse_from(["sound-babound", "bogus"]).is_err());
    }

    #[test]
    fn play_rejects_extra_positional() {
        assert!(Cli::try_parse_from(["sound-babound", "play", "a.wav", "b.wav"]).is_err());
    }

    #[test]
    fn run_play_on_non_audio_file_names_the_file() {
        let dir = TempDir::new("play-garbage");
        let path = dir.path().join("not-audio.wav");
        std::fs::write(&path, b"this is definitely not a wav file").unwrap();
        // Decoding fails before the engine starts, so no audio is touched.
        let err = run_play(Some(path.clone()), false, None, 1.0).unwrap_err();
        let message = format!("{err:#}");
        assert!(
            message.contains(&path.display().to_string()),
            "message does not name the file: {message}"
        );
    }

    #[test]
    fn run_play_on_missing_file_names_the_file() {
        let dir = TempDir::new("play-missing");
        let path = dir.path().join("missing.flac");
        let message = format!(
            "{:#}",
            run_play(Some(path.clone()), false, None, 1.0).unwrap_err()
        );
        assert!(message.contains(&path.display().to_string()), "{message}");
    }

    #[test]
    fn no_argument_decodes_rimshot_through_cli_path() {
        let sound = load_play_sound(None).unwrap();
        assert_eq!(sound.label(), "builtin:rimshot");
        assert!(sound.frames() > 0);
    }

    #[test]
    fn builtin_argument_decodes_through_cli_path() {
        let sound = load_play_sound(Some(Path::new("builtin:airhorn"))).unwrap();
        assert_eq!(sound.label(), "builtin:airhorn");
        assert!(sound.frames() > 0);
    }

    #[test]
    fn unknown_builtin_argument_names_the_available_sounds() {
        let message = format!(
            "{:#}",
            load_play_sound(Some(Path::new("builtin:nope"))).unwrap_err()
        );
        assert!(message.contains("builtin:nope"), "{message}");
        assert!(message.contains("available:"), "{message}");
        assert!(message.contains("builtin:airhorn"), "{message}");
    }

    #[test]
    fn the_play_messages_read_as_today() {
        let message =
            |file: &str| format!("{:#}", load_play_sound(Some(Path::new(file))).unwrap_err());
        assert_eq!(
            message("builtin:nope"),
            format!(
                "cannot play builtin:nope: unknown built-in sound \"builtin:nope\"; available: {}",
                crate::config::available_builtins()
            )
        );
        assert_eq!(message(""), "cannot play : path is empty");
        let missing = "/nonexistent/sb/missing.wav";
        let io = std::fs::File::open(missing).unwrap_err();
        assert_eq!(
            message(missing),
            // The chain repeats the io error, its source, as it did before.
            format!("cannot play {missing}: {missing}: cannot read: {io}: {io}")
        );
    }

    #[test]
    fn a_relative_argument_stays_relative_to_the_working_directory() {
        assert_eq!(
            play_source(Some(Path::new("sounds/a.wav"))).unwrap(),
            SoundSource::File(PathBuf::from("sounds/a.wav"))
        );
    }

    #[test]
    fn no_argument_is_rimshot() {
        assert_eq!(
            play_source(None).unwrap(),
            SoundSource::Builtin(crate::config::builtin("rimshot").unwrap())
        );
        assert_eq!(crate::config::DEFAULT_SOUND.label, "Rimshot");
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_argument_is_always_a_file() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(OsStr::from_bytes(b"builtin:\xff"));
        assert_eq!(
            play_source(Some(path)).unwrap(),
            SoundSource::File(path.to_path_buf())
        );
    }

    #[test]
    fn output_only_turns_the_mic_off() {
        let mic = MicConfig {
            enabled: true,
            ..MicConfig::default()
        };
        assert!(headless_mic_settings(&mic).is_some());
        let mic = play_mic_config(mic, true);
        assert!(!mic.enabled);
        assert_eq!(headless_mic_settings(&mic), None);
    }

    #[test]
    fn without_output_only_the_mic_is_kept() {
        let mic = MicConfig {
            enabled: true,
            ..MicConfig::default()
        };
        let kept = play_mic_config(mic.clone(), false);
        assert_eq!(kept, mic);
        assert!(headless_mic_settings(&kept).is_some());
        let off = MicConfig::default();
        assert_eq!(play_mic_config(off.clone(), false), off);
    }

    #[test]
    fn demo_file_on_disk_decodes_through_cli_path() {
        let dir = TempDir::new("play-demo-file");
        let path = dir.path().join("demo.wav");
        std::fs::write(&path, crate::config::DEMO.bytes).unwrap();
        let from_file = load_play_sound(Some(&path)).unwrap();
        let embedded = load_play_sound(Some(Path::new("builtin:demo"))).unwrap();
        assert_eq!(from_file.frames(), embedded.frames());
        assert_eq!(from_file.channels(), embedded.channels());
    }

    #[test]
    fn output_drain_follows_the_reported_latency() {
        assert_eq!(output_drain(Duration::ZERO), OUTPUT_DRAIN_MARGIN);
        // A wireless output with two seconds of latency is waited out.
        assert_eq!(
            output_drain(Duration::from_secs(2)),
            Duration::from_secs(2) + OUTPUT_DRAIN_MARGIN
        );
        assert_eq!(
            output_drain(Duration::from_secs(600)),
            MAX_OUTPUT_LATENCY + OUTPUT_DRAIN_MARGIN
        );
    }

    #[test]
    fn wait_for_output_returns_once_ready() {
        let calls = Cell::new(0);
        let ready = || {
            calls.set(calls.get() + 1);
            calls.get() >= 4
        };
        wait_for_output(ready, Duration::ZERO, LONG).unwrap();
        assert_eq!(calls.get(), 4);
    }

    #[test]
    fn wait_for_output_times_out_without_a_device() {
        let err = wait_for_output(
            || false,
            Duration::from_millis(1),
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert!(err.to_string().contains("output device"), "{err}");
    }

    #[test]
    fn wait_returns_once_applied_and_silent() {
        // Not applied, then applied with a voice playing, then finished.
        let states = [(0, 0), (1, 1), (1, 1), (1, 0)];
        let calls = Cell::new(0);
        let probe = || {
            let i = calls.get();
            calls.set(i + 1);
            states[i.min(states.len() - 1)]
        };
        wait_for_playback(probe, 1, Duration::ZERO, Duration::from_secs(60), LONG).unwrap();
        assert_eq!(calls.get(), states.len());
    }

    #[test]
    fn wait_does_not_finish_before_command_is_applied() {
        // Zero voices before the command is applied must not count as done.
        let calls = Cell::new(0u64);
        let probe = || {
            calls.set(calls.get() + 1);
            if calls.get() < 5 { (0, 0) } else { (1, 0) }
        };
        wait_for_playback(probe, 1, Duration::ZERO, Duration::from_secs(60), LONG).unwrap();
        assert_eq!(calls.get(), 5);
    }

    #[test]
    fn wait_times_out_when_command_is_never_applied() {
        let err = wait_for_playback(
            || (0, 0),
            1,
            Duration::from_millis(1),
            Duration::from_millis(20),
            LONG,
        )
        .unwrap_err();
        assert!(err.to_string().contains("output device"), "{err}");
    }

    #[test]
    fn wait_has_no_timeout_once_playing() {
        // A long sound keeps playing past the start timeout.
        let calls = Cell::new(0u32);
        let probe = || {
            calls.set(calls.get() + 1);
            if calls.get() < 30 { (1, 1) } else { (1, 0) }
        };
        wait_for_playback(probe, 1, Duration::from_millis(1), Duration::ZERO, LONG).unwrap();
        assert_eq!(calls.get(), 30);
    }

    #[test]
    fn wait_times_out_when_a_voice_never_finishes() {
        // The output went away mid-playback: the voice count never drops.
        let err = wait_for_playback(
            || (1, 1),
            1,
            Duration::from_millis(1),
            Duration::ZERO,
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert!(err.to_string().contains("did not finish"), "{err}");
    }

    #[test]
    fn finish_timeout_counts_from_when_the_command_is_applied() {
        // Waiting for the stream to come up does not eat into the finish
        // timeout: the voice finishes 10 ms after the command is applied,
        // well inside a 200 ms finish timeout, after a 300 ms start wait.
        let started = Instant::now();
        let probe = || {
            let t = started.elapsed();
            if t < Duration::from_millis(300) {
                (0, 0)
            } else if t < Duration::from_millis(310) {
                (1, 1)
            } else {
                (1, 0)
            }
        };
        wait_for_playback(
            probe,
            1,
            Duration::from_millis(1),
            Duration::from_secs(60),
            Duration::from_millis(200),
        )
        .unwrap();
    }

    #[test]
    fn mic_check_subcommand() {
        let cli = Cli::try_parse_from(["sound-babound", "mic-check"]).unwrap();
        assert_eq!(cli.command, Some(Command::MicCheck));
    }

    #[test]
    fn there_is_no_settings_subcommand() {
        let err = Cli::try_parse_from(["sound-babound", "settings"]).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::InvalidSubcommand);
    }

    #[test]
    fn mic_check_takes_no_arguments() {
        assert!(Cli::try_parse_from(["sound-babound", "mic-check", "extra"]).is_err());
    }

    #[test]
    fn a_headless_play_never_captures_the_microphone() {
        assert_eq!(headless_mic_settings(&MicConfig::default()), None);
        let mic = MicConfig {
            enabled: true,
            ..MicConfig::default()
        };
        let settings = headless_mic_settings(&mic).unwrap();
        assert!(!settings.capture);
        assert_eq!(settings.device_match, mic.virtual_device);
        assert_eq!(settings.device_prefer, mic.device_prefer);
    }

    #[test]
    fn poll_until_returns_true_once_ready() {
        let calls = Cell::new(0);
        let ready = || {
            calls.set(calls.get() + 1);
            calls.get() >= 3
        };
        assert!(poll_until(ready, Duration::ZERO, LONG));
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn poll_until_gives_up_after_the_timeout() {
        let started = Instant::now();
        assert!(!poll_until(
            || false,
            Duration::from_millis(1),
            Duration::from_millis(20)
        ));
        assert!(started.elapsed() >= Duration::from_millis(20));
    }

    #[test]
    fn wait_for_playback_waits_for_every_path() {
        // Two paths: the monitor applies the play and finishes before the
        // mic sink has applied it; that is not the end.
        let states = [(1, 1), (1, 0), (1, 0), (2, 1), (2, 0)];
        let calls = Cell::new(0);
        let probe = || {
            let i = calls.get();
            calls.set(i + 1);
            states[i.min(states.len() - 1)]
        };
        wait_for_playback(probe, 2, Duration::ZERO, Duration::from_secs(60), LONG).unwrap();
        assert_eq!(calls.get(), states.len());
    }

    #[test]
    fn wait_for_playback_times_out_when_a_path_never_applies() {
        // The mic sink went away: only the monitor applied the play.
        let err = wait_for_playback(
            || (1, 0),
            2,
            Duration::from_millis(1),
            Duration::ZERO,
            Duration::from_millis(20),
        )
        .unwrap_err();
        assert!(err.to_string().contains("did not finish"), "{err}");
    }

    #[test]
    fn sound_duration_is_frames_over_rate() {
        let sound = load_play_sound(None).unwrap();
        let expected = sound.frames() as f64 / f64::from(sound.sample_rate());
        assert!((sound_duration(&sound).as_secs_f64() - expected).abs() < 1e-9);
        assert!(sound_duration(&sound) > Duration::ZERO);
    }

    #[test]
    fn play_gain_flags_parse() {
        let cli = Cli::try_parse_from([
            "sound-babound",
            "play",
            "--master-gain",
            "0.8",
            "--gain",
            "1.5",
            "builtin:airhorn",
        ])
        .unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Play {
                file: Some(PathBuf::from("builtin:airhorn")),
                output_only: false,
                master_gain: Some(0.8),
                gain: 1.5
            })
        );
    }

    #[test]
    fn play_gain_flags_are_clamped() {
        let cli = Cli::try_parse_from([
            "sound-babound",
            "play",
            "--master-gain",
            "9",
            "--gain",
            "-1",
        ])
        .unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Play {
                file: None,
                output_only: false,
                master_gain: Some(MAX_GAIN),
                gain: MIN_GAIN
            })
        );
        let cli = Cli::try_parse_from(["sound-babound", "play", "--gain=-0.5"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Play { gain, .. }) if gain == MIN_GAIN));
    }

    #[test]
    fn play_gain_flags_refuse_a_non_finite_value() {
        for flag in ["--master-gain", "--gain"] {
            for value in ["NaN", "nan", "inf", "-inf", "loud", ""] {
                let arg = format!("{flag}={value}");
                let err = Cli::try_parse_from(["sound-babound", "play", &arg]).unwrap_err();
                assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation, "{arg}");
            }
        }
    }

    #[test]
    fn the_gain_parser_clamps_and_refuses() {
        assert_eq!(parse_gain("0.25"), Ok(0.25));
        assert_eq!(parse_gain(" 2 "), Ok(2.0));
        assert_eq!(parse_gain("4.5"), Ok(MAX_GAIN));
        assert_eq!(parse_gain("-3"), Ok(MIN_GAIN));
        assert!(parse_gain("NaN").is_err());
        assert!(parse_gain("infinity").is_err());
        assert!(parse_gain("1e40").is_err());
    }

    #[test]
    fn the_flags_override_the_config() {
        let config = PlayConfig {
            master_gain: 0.8,
            mic: MicConfig {
                enabled: true,
                ..MicConfig::default()
            },
        };
        let kept = play_config(config.clone(), false, None);
        assert_eq!(kept, config);
        let overridden = play_config(config.clone(), true, Some(0.3));
        assert_eq!(overridden.master_gain, 0.3);
        assert!(!overridden.mic.enabled);
    }

    /// What the fake engine was asked, in order.
    #[derive(Debug, Clone, PartialEq)]
    enum Call {
        MasterGain(f32),
        Mic(Option<MicSettings>),
        Play(f32),
    }

    /// An engine whose outputs are always up and apply every command late:
    /// a command queued now counts in `commands_applied` only from the
    /// third call on, as a monitor that applies it some time after the
    /// push. A play finishes as soon as it is applied.
    #[derive(Default)]
    struct FakeEngine {
        calls: RefCell<Vec<Call>>,
        mic: bool,
        applied: Cell<u64>,
        /// Queued, not yet seen by the output.
        queued: Cell<u64>,
        /// Seen by the output, counted from the next call on.
        in_flight: Cell<u64>,
        reject_gain: bool,
    }

    impl FakeEngine {
        fn paths(&self) -> u64 {
            1 + u64::from(self.mic)
        }

        fn queue(&self) {
            self.queued.set(self.queued.get() + self.paths());
        }
    }

    impl PlayEngine for FakeEngine {
        fn set_master_gain(&self, gain: f32) -> bool {
            self.calls.borrow_mut().push(Call::MasterGain(gain));
            if self.reject_gain {
                return false;
            }
            self.queue();
            true
        }
        fn set_mic(&mut self, settings: Option<MicSettings>) -> Result<(), StartError> {
            self.mic = settings.is_some();
            self.calls.borrow_mut().push(Call::Mic(settings));
            Ok(())
        }
        fn has_output(&self) -> bool {
            true
        }
        fn has_mic_output(&self) -> bool {
            self.mic
        }
        fn mic_status(&self) -> MicStatus {
            MicStatus::Off
        }
        fn commands_applied(&self) -> u64 {
            let applied = self.applied.get();
            self.applied
                .set(applied + self.in_flight.replace(self.queued.take()));
            applied
        }
        fn play(&self, _sound: &Sound, gain: f32) -> bool {
            self.calls.borrow_mut().push(Call::Play(gain));
            self.queue();
            true
        }
        fn active_voices(&self) -> usize {
            0
        }
        fn output_latency(&self) -> Duration {
            Duration::ZERO
        }
    }

    /// Plays Rimshot on `engine` and returns its calls, checking that the
    /// play had been applied when `play_to_end` returned.
    fn play_on(mut engine: FakeEngine, config: &PlayConfig, sound_gain: f32) -> Vec<Call> {
        let sound = load_play_sound(None).unwrap();
        play_to_end(&mut engine, &sound, config, sound_gain).unwrap();
        assert_eq!(
            engine.queued.get() + engine.in_flight.get(),
            0,
            "returned before the play applied"
        );
        engine.calls.into_inner()
    }

    /// Plays Rimshot on a fake engine and returns its calls.
    fn fake_play(config: &PlayConfig, sound_gain: f32) -> Vec<Call> {
        play_on(FakeEngine::default(), config, sound_gain)
    }

    #[test]
    fn a_play_waits_for_the_master_gain_before_its_own_count() {
        // The gain is applied late. Without the wait for it, the
        // play's baseline would be taken before the gain counted, and the
        // gain would pass for the applied play.
        for mic in [false, true] {
            let config = PlayConfig {
                master_gain: 0.8,
                mic: MicConfig {
                    enabled: mic,
                    ..MicConfig::default()
                },
            };
            let calls = fake_play(&config, 1.0);
            assert_eq!(calls.first(), Some(&Call::MasterGain(0.8)), "{mic}");
            assert_eq!(calls.last(), Some(&Call::Play(1.0)), "{mic}");
        }
    }

    #[test]
    fn a_rejected_master_gain_still_plays() {
        let engine = FakeEngine {
            reject_gain: true,
            ..FakeEngine::default()
        };
        let config = PlayConfig {
            master_gain: 0.8,
            mic: MicConfig::default(),
        };
        assert_eq!(
            play_on(engine, &config, 1.0),
            vec![Call::MasterGain(0.8), Call::Play(1.0)]
        );
    }

    #[test]
    fn a_monitor_only_play_sets_the_master_gain_first() {
        let config = PlayConfig {
            master_gain: 0.8,
            mic: MicConfig::default(),
        };
        assert_eq!(
            fake_play(&config, 1.0),
            vec![Call::MasterGain(0.8), Call::Play(1.0)]
        );
    }

    #[test]
    fn a_mic_play_sets_the_master_gain_before_the_mic_path() {
        let mic = MicConfig {
            enabled: true,
            sound_gain: 0.7,
            mic_gain: 1.3,
            ..MicConfig::default()
        };
        let config = PlayConfig {
            master_gain: 0.8,
            mic: mic.clone(),
        };
        let calls = fake_play(&config, 1.0);
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert_eq!(calls[0], Call::MasterGain(0.8));
        let Call::Mic(Some(settings)) = &calls[1] else {
            panic!("no mic start: {calls:?}");
        };
        assert!(!settings.capture);
        assert_eq!(settings.sound_gain, 0.7);
        assert_eq!(settings.device_match, mic.virtual_device);
        assert_eq!(calls[2], Call::Play(1.0));
    }

    #[test]
    fn the_gain_flags_reach_the_engine() {
        let config = PlayConfig {
            master_gain: 0.8,
            mic: MicConfig {
                enabled: true,
                ..MicConfig::default()
            },
        };
        let config = play_config(config, false, Some(0.25));
        let calls = fake_play(&config, 1.5);
        assert_eq!(calls.first(), Some(&Call::MasterGain(0.25)));
        assert_eq!(calls.last(), Some(&Call::Play(1.5)));
        // With --output-only the mic path never starts.
        let config = PlayConfig {
            master_gain: 0.8,
            mic: MicConfig {
                enabled: true,
                ..MicConfig::default()
            },
        };
        let config = play_config(config, true, Some(0.25));
        assert_eq!(
            fake_play(&config, 1.5),
            vec![Call::MasterGain(0.25), Call::Play(1.5)]
        );
    }
}
