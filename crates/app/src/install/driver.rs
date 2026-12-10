//! The Sound-Babound Mic driver the macOS app bundle carries, and whether
//! it can be installed: pure but for the injected tree check.
//!
//! `scripts/bundle-macos.sh` copies the signed driver to
//! `Contents/PlugIns/SoundBaboundMic.driver` and builds its manifest into the
//! executable ([`super::driver_manifest`]). [`payload`] finds the driver
//! next to the running executable (so a relocated bundle works), checks
//! that the manifest has a slice for the machine's native architecture and
//! that the bundled tree matches the manifest exactly. The app runs it once
//! at startup (`platform::driver_payload`) and again right before the
//! install asks for authorization.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use super::driver_flow::{Cleanup, DriverStep, RestartRequest};
use super::manifest::{Arch, Manifest, Mismatch, MismatchKind, qualifies, verify_tree};

/// The driver bundle's directory name, in the app's `Contents/PlugIns`.
pub const DRIVER_BUNDLE: &str = "SoundBaboundMic.driver";

/// Where the app bundle that holds the executable `exe` keeps the driver:
/// `…/X.app/Contents/MacOS/<exe>` gives
/// `…/X.app/Contents/PlugIns/SoundBaboundMic.driver`. `None` when `exe` is
/// not the executable of an app bundle (a bare build, say).
pub fn bundle_driver_path(exe: &Path) -> Option<PathBuf> {
    exe.file_name()?;
    let macos = exe.parent()?;
    if macos.file_name()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()? != "Contents" {
        return None;
    }
    let app = contents.parent()?;
    if app.extension()? != "app" {
        return None;
    }
    Some(contents.join("PlugIns").join(DRIVER_BUNDLE))
}

/// A bundled driver that matched its manifest: what the install copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverPayload {
    /// The bundled driver's directory.
    pub source: PathBuf,
    /// The manifest bound into the executable.
    pub manifest: &'static str,
}

/// Why there is no driver to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// This build has no bound manifest (not built by `bundle-macos.sh`).
    NoManifest,
    /// The bound manifest does not parse (the build checked it, so this
    /// means a broken build).
    BadManifest(String),
    /// The running executable could not be found.
    NoExecutable(String),
    /// The executable is not inside an app bundle.
    NotInBundle(PathBuf),
    /// The driver has no slice for the machine's architecture.
    NoNativeSlice(Arch),
    /// The bundle has no driver.
    Missing(PathBuf),
    /// The bundled driver differs from the manifest.
    Mismatch(Mismatch),
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unavailable::NoManifest => {
                f.write_str("this build carries no driver manifest (not an app bundle build)")
            }
            Unavailable::BadManifest(error) => {
                write!(f, "the driver manifest of this build is broken: {error}")
            }
            Unavailable::NoExecutable(error) => {
                write!(f, "cannot find the running executable: {error}")
            }
            Unavailable::NotInBundle(exe) => {
                write!(f, "{} is not inside an app bundle", exe.display())
            }
            Unavailable::NoNativeSlice(arch) => {
                write!(f, "the bundled driver has no {} slice", arch.as_str())
            }
            Unavailable::Missing(source) => {
                write!(f, "the bundled driver {} is missing", source.display())
            }
            Unavailable::Mismatch(mismatch) => {
                write!(
                    f,
                    "the bundled driver does not match its manifest: {mismatch}"
                )
            }
        }
    }
}

/// The bundled driver the executable `exe` can install, given the bound
/// `manifest`, the machine's `native` architecture and the tree check
/// `verify` (`manifest::verify_tree` in the app). Checked in that order:
/// a manifest, a bundle, a native slice, then the whole tree.
pub fn payload(
    exe: &Path,
    manifest: Option<&'static str>,
    native: Arch,
    verify: impl FnOnce(&Path, &Manifest) -> Result<(), Mismatch>,
) -> Result<DriverPayload, Unavailable> {
    let text = manifest.ok_or(Unavailable::NoManifest)?;
    let parsed = Manifest::parse(text).map_err(|e| Unavailable::BadManifest(e.to_string()))?;
    let source = bundle_driver_path(exe).ok_or_else(|| Unavailable::NotInBundle(exe.into()))?;
    if !qualifies(&parsed, native) {
        return Err(Unavailable::NoNativeSlice(native));
    }
    match verify(&source, &parsed) {
        Ok(()) => Ok(DriverPayload {
            source,
            manifest: text,
        }),
        Err(Mismatch {
            path,
            kind: MismatchKind::Missing,
        }) if path.is_empty() => Err(Unavailable::Missing(source)),
        Err(mismatch) => Err(Unavailable::Mismatch(mismatch)),
    }
}

/// The driver bundled next to the running executable (canonicalized, so a
/// symlink to it finds the real bundle), checked in full against the
/// manifest bound into this build, for the machine's `native` architecture.
pub fn bundled(native: Arch) -> Result<DriverPayload, Unavailable> {
    let exe = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|e| Unavailable::NoExecutable(e.to_string()))?;
    payload(&exe, super::driver_manifest(), native, verify_tree)
}

/// The most of the wrapper's stdout a backend keeps (the transaction prints
/// a few short lines; anything past this is cut).
pub const MAX_STDOUT: usize = 64 * 1024;

/// The most characters a diagnostic keeps.
pub const MAX_DIAGNOSTIC: usize = 300;

/// The wrapper's header line starts with this word.
pub const WRAPPER_HEADER: &str = "SBOSA1";
/// The header word after [`WRAPPER_HEADER`]: the transaction ran, and its
/// stdout follows.
pub const WRAPPER_OK: &str = "ok";
/// The header word for a cancelled authorization prompt.
pub const WRAPPER_CANCELLED: &str = "cancelled";
/// The header word for a denied authorization, followed by its code.
pub const WRAPPER_DENIED: &str = "denied";
/// The header word for any other error, followed by its code and message.
pub const WRAPPER_ERROR: &str = "error";

/// The transaction's result line starts with this word and a space.
pub const TX_RESULT: &str = "SBTX1";
/// The transaction's diagnostic uid line starts with this word and a space.
pub const TX_UIDS: &str = "SBUID1";

/// The result words of [`TX_RESULT`].
pub const TX_BUSY: &str = "busy";
pub const TX_NOT_COMMITTED: &str = "not-committed";
pub const TX_NOTHING_IN_PLACE: &str = "nothing-in-place";
pub const TX_COMMITTED: &str = "committed";

/// The fields of a committed result, in order.
pub const FIELD_REPLACED: &str = "replaced";
pub const FIELD_PID: &str = "pid";
pub const FIELD_RESTART: &str = "restart";
pub const FIELD_CLEANUP: &str = "cleanup";
/// The fields of the uid line, in order.
pub const FIELD_RUID: &str = "ruid";
pub const FIELD_EUID: &str = "euid";

/// What the elevated wrapper gave back: its exit code (`None` when a signal
/// ended it) and its stdout, at most [`MAX_STDOUT`] bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawOutcome {
    pub exit_code: Option<i32>,
    pub stdout: String,
}

impl RawOutcome {
    /// The outcome of a wrapper that exited with `exit_code` and printed
    /// `stdout`: cut to [`MAX_STDOUT`] bytes, invalid UTF-8 replaced.
    // Only the macOS backend builds one (and the tests).
    #[allow(dead_code)]
    pub fn new(exit_code: Option<i32>, stdout: &[u8]) -> RawOutcome {
        let kept = stdout.get(..MAX_STDOUT).unwrap_or(stdout);
        RawOutcome {
            exit_code,
            stdout: String::from_utf8_lossy(kept).into_owned(),
        }
    }
}

/// What the driver install needs from the OS: the elevated transaction and,
/// for the restart's confirmation, the audio server's processes. The macOS
/// backend is `platform::driver_backend`; tests use a fake.
pub trait DriverBackend: Send {
    /// Runs the privileged transaction over the bundled driver at `source`
    /// with the bound `manifest` text, through the authorization prompt.
    /// Returns once the wrapper exits; an error means it could not run.
    fn run_elevated(&self, source: &str, manifest: &str) -> std::io::Result<RawOutcome>;
    /// The pids of every running `coreaudiod`. An error (the listing failed
    /// or timed out) counts as not confirmed.
    fn audio_server_pids(&self) -> std::io::Result<Vec<u32>>;
    /// Whether the process `pid` is gone. A process this one may not signal
    /// is alive.
    fn process_gone(&self, pid: u32) -> bool;
}

/// Whether the audio server `old` (the pid the transaction sampled before
/// its restart request) was replaced: `old` is gone, exactly one listed pid
/// differs from it, and that one is alive. `pids` are the listed
/// `coreaudiod` pids, each with whether it is alive. The old pid listed
/// again (gone and back, or never gone) is no replacement, and neither are
/// several servers at once.
pub fn replaced(old: u32, old_gone: bool, pids: &[(u32, bool)]) -> bool {
    if !old_gone {
        return false;
    }
    let mut others = pids.iter().filter(|(pid, _)| *pid != old);
    matches!((others.next(), others.next()), (Some((_, true)), None))
}

/// The transaction step a `not-committed` result names. Its `Debug` is its
/// quoted result-line word, so a logged step reads `NotCommitted("copy")`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TxStep {
    Privileges,
    Manifest,
    Ancestors,
    Guard,
    Staging,
    Copy,
    ExtraEntry,
    Metadata,
    Verify,
    Signature,
    Commit,
}

impl TxStep {
    pub const ALL: [TxStep; 11] = [
        TxStep::Privileges,
        TxStep::Manifest,
        TxStep::Ancestors,
        TxStep::Guard,
        TxStep::Staging,
        TxStep::Copy,
        TxStep::ExtraEntry,
        TxStep::Metadata,
        TxStep::Verify,
        TxStep::Signature,
        TxStep::Commit,
    ];

    /// The step's name in the result line.
    pub fn as_str(self) -> &'static str {
        match self {
            TxStep::Privileges => "privileges",
            TxStep::Manifest => "manifest",
            TxStep::Ancestors => "ancestors",
            TxStep::Guard => "guard",
            TxStep::Staging => "staging",
            TxStep::Copy => "copy",
            TxStep::ExtraEntry => "extra-entry",
            TxStep::Metadata => "metadata",
            TxStep::Verify => "verify",
            TxStep::Signature => "signature",
            TxStep::Commit => "commit",
        }
    }

    fn parse(text: &str) -> Option<TxStep> {
        TxStep::ALL.into_iter().find(|step| step.as_str() == text)
    }
}

impl fmt::Debug for TxStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

/// The transaction's result line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxResult {
    /// Another install holds the guard.
    Busy,
    /// Stopped before the commit at this step; nothing was changed.
    NotCommitted(TxStep),
    /// A reinstall's rollback failed: no driver is in place.
    NothingInPlace,
    /// The driver is in the HAL folder.
    Committed {
        /// Whether an installed driver was replaced.
        replaced: bool,
        /// The audio server's pid sampled before the restart, if exactly one
        /// ran.
        pid: Option<u32>,
        restart: RestartRequest,
        cleanup: Cleanup,
    },
}

/// The transaction's real and effective uids, from its diagnostic line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Uids {
    pub ruid: u32,
    pub euid: u32,
}

/// What an elevated run came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The authorization prompt was cancelled.
    Cancelled,
    /// The authorization was denied, with the wrapper's error code.
    Denied(i32),
    /// The transaction ran and gave this result.
    Transaction(TxResult),
    /// No result could be read (a missing or garbled one, a non-zero exit,
    /// a wrapper error): whether the files were copied is unknown, for this
    /// cause.
    Unknown(UnknownCause),
}

/// The installer's last line of output, for a diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Excerpt {
    /// No line held anything but whitespace: "no output" in each language.
    NoOutput,
    /// The last such line, sanitized ([`excerpt`]). It can be empty (a line
    /// of control characters only): the English diagnostic then ends after
    /// the colon, as it always did, and the Russian says there was no
    /// output.
    Line(String),
}

impl Excerpt {
    /// The excerpt of the last non-blank `line`, or no output.
    pub fn of(line: Option<&str>) -> Excerpt {
        match line {
            Some(line) => Excerpt::Line(excerpt(line)),
            None => Excerpt::NoOutput,
        }
    }
}

/// Why an elevated run's result is unknown. Each excerpt is the installer's
/// own output, sanitized ([`excerpt`]). Its `Display` is the one-line
/// English diagnostic the log shows, at most [`MAX_DIAGNOSTIC`] characters;
/// the window renders [`UnknownCause::text`] in its language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnknownCause {
    /// The wrapper exited with a non-zero `code`.
    Exited { code: i32, excerpt: Excerpt },
    /// A signal ended the wrapper.
    Signal { excerpt: Excerpt },
    /// No header, or no result line.
    NoResult,
    /// The header is not the wrapper's (or not one it sends).
    UnexpectedOutput { excerpt: String },
    /// The result line does not parse.
    UnreadableResult { excerpt: String },
    /// The authorization failed with the wrapper's error `code` and
    /// message. The code is as the wrapper printed it, control characters
    /// blanked ([`blank_controls`]) and nothing trimmed, which the English
    /// diagnostic keeps whole; the Russian trims its end ([`excerpt`]).
    AuthorizationFailed { code: String, excerpt: String },
    /// The runner finished without sending a result.
    RunnerEnded,
}

impl UnknownCause {
    /// The cause as a UI text.
    pub fn text(&self) -> crate::text::Text {
        use crate::text::Text;
        match self {
            UnknownCause::Exited { code, excerpt } => Text::UnknownExited {
                code: *code,
                excerpt: excerpt.clone(),
            },
            UnknownCause::Signal { excerpt } => Text::UnknownSignal {
                excerpt: excerpt.clone(),
            },
            UnknownCause::NoResult => Text::UnknownNoResult,
            UnknownCause::UnexpectedOutput { excerpt } => Text::UnknownUnexpectedOutput {
                excerpt: excerpt.clone(),
            },
            UnknownCause::UnreadableResult { excerpt } => Text::UnknownUnreadableResult {
                excerpt: excerpt.clone(),
            },
            UnknownCause::AuthorizationFailed { code, excerpt } => {
                Text::UnknownAuthorizationFailed {
                    code: code.clone(),
                    excerpt: excerpt.clone(),
                }
            }
            UnknownCause::RunnerEnded => Text::UnknownRunnerEnded,
        }
    }
}

impl fmt::Display for UnknownCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().render(crate::lang::Lang::En))
    }
}

impl Outcome {
    /// The runner's step for this outcome.
    pub fn step(self) -> DriverStep {
        match self {
            Outcome::Cancelled => DriverStep::Cancelled,
            Outcome::Denied(_) => DriverStep::Denied,
            Outcome::Unknown(cause) => DriverStep::Unknown(cause),
            Outcome::Transaction(result) => result.step(),
        }
    }
}

impl TxResult {
    /// The runner's step for this result: `not-committed privileges` is
    /// [`DriverStep::NoPrivileges`], `cleanup=failed` is
    /// [`Cleanup::LeftOver`].
    pub fn step(self) -> DriverStep {
        match self {
            TxResult::Busy => DriverStep::Busy,
            TxResult::NotCommitted(TxStep::Privileges) => DriverStep::NoPrivileges,
            TxResult::NotCommitted(step) => DriverStep::NotCommitted(step),
            TxResult::NothingInPlace => DriverStep::NothingInPlace,
            TxResult::Committed {
                pid,
                restart,
                cleanup,
                ..
            } => DriverStep::Committed {
                pid,
                restart,
                cleanup,
            },
        }
    }
}

/// `text` as one line of at most [`MAX_DIAGNOSTIC`] characters: control
/// characters (line breaks included) become spaces, the ends are trimmed.
// Only the macOS backend uses it for its own logs (and the tests).
#[allow(dead_code)]
pub fn diagnostic(text: &str) -> String {
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    line.trim().chars().take(MAX_DIAGNOSTIC).collect()
}

/// The installer's output `text` as an excerpt for a diagnostic: control
/// characters become spaces, the end is trimmed (the start is kept, as
/// [`diagnostic`] keeps it inside a line), and it is cut to
/// [`MAX_DIAGNOSTIC`] characters.
pub fn excerpt(text: &str) -> String {
    blank_controls(text)
        .trim_end()
        .chars()
        .take(MAX_DIAGNOSTIC)
        .collect()
}

/// `text` with every control character (line breaks included) turned into
/// a space, nothing trimmed or cut.
pub fn blank_controls(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// A diagnostic line: `prefix` (which ends in `": "`) followed by an
/// [`excerpt`], cut to [`MAX_DIAGNOSTIC`] characters. With the English
/// prefix it is exactly [`diagnostic`] of the prefix and the raw output
/// (an empty excerpt drops the prefix's trailing blank, as the trim did).
pub fn compose_diagnostic(prefix: &str, excerpt: &str) -> String {
    let line = if excerpt.is_empty() {
        prefix.trim_end().to_owned()
    } else {
        format!("{prefix}{excerpt}")
    };
    line.chars().take(MAX_DIAGNOSTIC).collect()
}

/// Reads what the wrapper gave back: the outcome, and the transaction's
/// uids when its diagnostic line is there (never taken as the result).
///
/// The first line is the wrapper's header. After `SBOSA1 ok`, the result is
/// the last line that starts with `SBTX1 `; a missing or unparsable one, a
/// non-zero exit and a wrapper error are [`Outcome::Unknown`].
pub fn parse_outcome(raw: &RawOutcome) -> (Outcome, Option<Uids>) {
    let mut lines = raw.stdout.lines();
    let header = lines.next().unwrap_or("");
    let body: Vec<&str> = lines.collect();
    let uids = body.iter().copied().find_map(parse_uids);
    (outcome(raw.exit_code, header, &body), uids)
}

fn outcome(exit_code: Option<i32>, header: &str, body: &[&str]) -> Outcome {
    match exit_code {
        Some(0) => {}
        Some(code) => {
            return Outcome::Unknown(UnknownCause::Exited {
                code,
                excerpt: Excerpt::of(last_line(header, body)),
            });
        }
        None => {
            return Outcome::Unknown(UnknownCause::Signal {
                excerpt: Excerpt::of(last_line(header, body)),
            });
        }
    }
    let unexpected = || {
        Outcome::Unknown(UnknownCause::UnexpectedOutput {
            excerpt: excerpt(header),
        })
    };
    let mut words = header.splitn(3, ' ');
    if words.next() != Some(WRAPPER_HEADER) {
        return if header.trim().is_empty() {
            Outcome::Unknown(UnknownCause::NoResult)
        } else {
            unexpected()
        };
    }
    let kind = words.next().unwrap_or("");
    let rest = words.next();
    match (kind, rest) {
        (WRAPPER_OK, None) => transaction(body),
        (WRAPPER_CANCELLED, None) => Outcome::Cancelled,
        (WRAPPER_DENIED, Some(code)) => match code.parse() {
            Ok(code) => Outcome::Denied(code),
            Err(_) => unexpected(),
        },
        (WRAPPER_ERROR, Some(rest)) => {
            let (code, message) = rest.split_once(' ').unwrap_or((rest, ""));
            Outcome::Unknown(UnknownCause::AuthorizationFailed {
                code: blank_controls(code),
                excerpt: excerpt(message),
            })
        }
        _ => unexpected(),
    }
}

/// The last line printed that holds more than whitespace, for a
/// diagnostic; `None` when there is none.
fn last_line<'a>(header: &'a str, body: &[&'a str]) -> Option<&'a str> {
    body.iter()
        .rev()
        .chain(std::iter::once(&header))
        .find(|line| !line.trim().is_empty())
        .copied()
}

fn transaction(body: &[&str]) -> Outcome {
    let prefix = format!("{TX_RESULT} ");
    let Some((line, rest)) = body
        .iter()
        .rev()
        .find_map(|line| Some((*line, line.strip_prefix(prefix.as_str())?)))
    else {
        return Outcome::Unknown(UnknownCause::NoResult);
    };
    match parse_result(rest) {
        Some(result) => Outcome::Transaction(result),
        None => Outcome::Unknown(UnknownCause::UnreadableResult {
            excerpt: excerpt(line),
        }),
    }
}

fn parse_result(text: &str) -> Option<TxResult> {
    let words: Vec<&str> = text.split(' ').collect();
    match words.as_slice() {
        [TX_BUSY] => Some(TxResult::Busy),
        [TX_NOTHING_IN_PLACE] => Some(TxResult::NothingInPlace),
        [TX_NOT_COMMITTED, step] => TxStep::parse(step).map(TxResult::NotCommitted),
        [TX_COMMITTED, replaced, pid, restart, cleanup] => {
            let replaced = match field(replaced, FIELD_REPLACED)? {
                "yes" => true,
                "no" => false,
                _ => return None,
            };
            let pid = match field(pid, FIELD_PID)? {
                "none" => None,
                digits => Some(number(digits)?),
            };
            let restart = match field(restart, FIELD_RESTART)? {
                "requested" => RestartRequest::Requested,
                "failed" => RestartRequest::BothFailed,
                _ => return None,
            };
            let cleanup = match field(cleanup, FIELD_CLEANUP)? {
                "ok" => Cleanup::Done,
                "failed" => Cleanup::LeftOver,
                _ => return None,
            };
            Some(TxResult::Committed {
                replaced,
                pid,
                restart,
                cleanup,
            })
        }
        _ => None,
    }
}

/// The value of `word` when it reads `<name>=<value>`.
fn field<'a>(word: &'a str, name: &str) -> Option<&'a str> {
    word.strip_prefix(name)?.strip_prefix('=')
}

/// A plain decimal `u32` (no sign, no blanks).
fn number(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_uids(line: &str) -> Option<Uids> {
    let rest = line.strip_prefix(TX_UIDS)?.strip_prefix(' ')?;
    let (ruid, euid) = rest.split_once(' ')?;
    Some(Uids {
        ruid: number(field(ruid, FIELD_RUID)?)?,
        euid: number(field(euid, FIELD_EUID)?)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn the_driver_lies_in_the_bundles_plugins() {
        assert_eq!(
            bundle_driver_path(Path::new(
                "/Applications/Sound-Babound.app/Contents/MacOS/sound-babound"
            )),
            Some(PathBuf::from(
                "/Applications/Sound-Babound.app/Contents/PlugIns/SoundBaboundMic.driver"
            ))
        );
    }

    #[test]
    fn a_relocated_or_renamed_bundle_still_finds_its_driver() {
        assert_eq!(
            bundle_driver_path(Path::new("/Users/me/Downloads/Copy.app/Contents/MacOS/x")),
            Some(PathBuf::from(
                "/Users/me/Downloads/Copy.app/Contents/PlugIns/SoundBaboundMic.driver"
            ))
        );
        assert_eq!(
            bundle_driver_path(Path::new("Rel.app/Contents/MacOS/x")),
            Some(PathBuf::from(
                "Rel.app/Contents/PlugIns/SoundBaboundMic.driver"
            ))
        );
    }

    #[test]
    fn spaces_quotes_and_a_newline_in_the_path_are_kept() {
        let base = "/Volumes/My \"Disk\"/it's\nhere/Sound Babound.app";
        assert_eq!(
            bundle_driver_path(&Path::new(base).join("Contents/MacOS/sound-babound")),
            Some(Path::new(base).join("Contents/PlugIns/SoundBaboundMic.driver"))
        );
    }

    #[test]
    fn an_executable_outside_a_bundle_has_no_driver() {
        for exe in [
            "/usr/local/bin/sound-babound",
            "/repo/target/release/sound-babound",
            "/X.app/Contents/Resources/sound-babound",
            "/X.app/Other/MacOS/sound-babound",
            "/X.bundle/Contents/MacOS/sound-babound",
            "/Contents/MacOS/sound-babound",
            "Contents/MacOS/sound-babound",
            "MacOS/sound-babound",
            "sound-babound",
            "/",
            "",
        ] {
            assert_eq!(bundle_driver_path(Path::new(exe)), None, "{exe:?}");
        }
    }

    fn fixture_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/driver-fixture")
    }

    fn leak(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }

    fn fixture_manifest() -> &'static str {
        leak(fs::read_to_string(fixture_dir().join("manifest.txt")).unwrap())
    }

    fn copy_tree(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for item in fs::read_dir(from).unwrap() {
            let item = item.unwrap();
            let target = to.join(item.file_name());
            if item.file_type().unwrap().is_dir() {
                copy_tree(&item.path(), &target);
            } else {
                fs::copy(item.path(), &target).unwrap();
            }
        }
    }

    /// An app bundle in a temp dir with an executable and, when
    /// `with_driver`, the fixture driver in its `PlugIns`. Gives the
    /// executable's path.
    fn app(dir: &TempDir, with_driver: bool) -> PathBuf {
        let app = dir.path().join("My App.app");
        let exe = app.join("Contents/MacOS/sound-babound");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"exe").unwrap();
        if with_driver {
            copy_tree(
                &fixture_dir().join("Fixture.driver"),
                &app.join("Contents/PlugIns").join(DRIVER_BUNDLE),
            );
        }
        exe
    }

    #[test]
    fn a_matching_bundled_driver_is_the_payload() {
        let dir = TempDir::new("payload-ok");
        let exe = app(&dir, true);
        let manifest = fixture_manifest();
        for native in [Arch::Arm64, Arch::X86_64] {
            assert_eq!(
                payload(&exe, Some(manifest), native, verify_tree),
                Ok(DriverPayload {
                    source: dir
                        .path()
                        .join("My App.app/Contents/PlugIns/SoundBaboundMic.driver"),
                    manifest,
                })
            );
        }
    }

    #[test]
    fn a_build_without_a_manifest_has_no_payload() {
        let dir = TempDir::new("payload-no-manifest");
        let exe = app(&dir, true);
        let result = payload(&exe, None, Arch::Arm64, |_, _| panic!("not verified"));
        assert_eq!(result, Err(Unavailable::NoManifest));
    }

    #[test]
    fn a_broken_manifest_has_no_payload() {
        let dir = TempDir::new("payload-bad-manifest");
        let exe = app(&dir, true);
        let result = payload(&exe, Some("nonsense\n"), Arch::Arm64, |_, _| {
            panic!("not verified")
        });
        assert!(
            matches!(result, Err(Unavailable::BadManifest(_))),
            "{result:?}"
        );
    }

    #[test]
    fn an_executable_outside_a_bundle_has_no_payload() {
        let dir = TempDir::new("payload-no-bundle");
        let exe = dir.path().join("sound-babound");
        fs::write(&exe, b"exe").unwrap();
        let result = payload(&exe, Some(fixture_manifest()), Arch::Arm64, |_, _| {
            panic!("not verified")
        });
        assert_eq!(result, Err(Unavailable::NotInBundle(exe)));
    }

    #[test]
    fn a_driver_without_the_native_slice_has_no_payload() {
        let dir = TempDir::new("payload-no-slice");
        let exe = app(&dir, true);
        let intel_only = leak(fixture_manifest().replace("arch arm64\n", ""));
        let result = payload(&exe, Some(intel_only), Arch::Arm64, |_, _| {
            panic!("not verified")
        });
        assert_eq!(result, Err(Unavailable::NoNativeSlice(Arch::Arm64)));
        let arm_only = leak(fixture_manifest().replace("arch x86_64\n", ""));
        let result = payload(&exe, Some(arm_only), Arch::X86_64, |_, _| {
            panic!("not verified")
        });
        assert_eq!(result, Err(Unavailable::NoNativeSlice(Arch::X86_64)));
        assert!(payload(&exe, Some(arm_only), Arch::Arm64, verify_tree).is_ok());
    }

    #[test]
    fn a_bundle_without_the_driver_has_no_payload() {
        let dir = TempDir::new("payload-missing");
        let exe = app(&dir, false);
        let result = payload(&exe, Some(fixture_manifest()), Arch::Arm64, verify_tree);
        assert_eq!(
            result,
            Err(Unavailable::Missing(
                dir.path()
                    .join("My App.app/Contents/PlugIns/SoundBaboundMic.driver")
            ))
        );
    }

    #[test]
    fn a_driver_that_differs_from_the_manifest_has_no_payload() {
        let dir = TempDir::new("payload-mismatch");
        let exe = app(&dir, true);
        let executable = dir
            .path()
            .join("My App.app/Contents/PlugIns/SoundBaboundMic.driver/Contents/MacOS/Fixture");
        let mut bytes = fs::read(&executable).unwrap();
        bytes[0] ^= 1;
        fs::write(&executable, bytes).unwrap();
        let result = payload(&exe, Some(fixture_manifest()), Arch::Arm64, verify_tree);
        assert_eq!(
            result,
            Err(Unavailable::Mismatch(Mismatch {
                path: "Contents/MacOS/Fixture".into(),
                kind: MismatchKind::Digest,
            }))
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Contents/MacOS/Fixture")
        );
    }

    #[test]
    fn an_extra_file_in_the_driver_has_no_payload() {
        let dir = TempDir::new("payload-extra");
        let exe = app(&dir, true);
        fs::write(
            dir.path()
                .join("My App.app/Contents/PlugIns/SoundBaboundMic.driver/Contents/extra"),
            b"x",
        )
        .unwrap();
        let result = payload(&exe, Some(fixture_manifest()), Arch::X86_64, verify_tree);
        assert_eq!(
            result,
            Err(Unavailable::Mismatch(Mismatch {
                path: "Contents/extra".into(),
                kind: MismatchKind::Extra,
            }))
        );
    }

    #[test]
    fn the_test_binary_carries_no_driver() {
        // The test build binds no manifest (and is no app bundle).
        assert_eq!(bundled(Arch::Arm64), Err(Unavailable::NoManifest));
    }

    #[test]
    fn every_reason_reads_as_a_sentence() {
        for (reason, detail) in [
            (Unavailable::NoManifest, "no driver manifest"),
            (Unavailable::BadManifest("bad header".into()), "bad header"),
            (
                Unavailable::NoExecutable("no such file".into()),
                "no such file",
            ),
            (Unavailable::NotInBundle("/opt/sb".into()), "/opt/sb"),
            (Unavailable::NoNativeSlice(Arch::Arm64), "arm64"),
            (
                Unavailable::Missing("/A.app/x.driver".into()),
                "/A.app/x.driver",
            ),
            (
                Unavailable::Mismatch(Mismatch {
                    path: "Contents/extra".into(),
                    kind: MismatchKind::Extra,
                }),
                "Contents/extra",
            ),
        ] {
            let text = reason.to_string();
            assert!(text.contains(detail), "{reason:?}: {text}");
        }
    }
}

#[cfg(test)]
mod replacement_tests {
    use super::replaced;

    #[test]
    fn one_other_live_server_after_the_old_one_is_gone_is_a_replacement() {
        assert!(replaced(301, true, &[(412, true)]));
        // The old pid still listed by a listing that raced its exit.
        assert!(replaced(301, true, &[(301, true), (412, true)]));
    }

    #[test]
    fn the_old_server_still_running_is_no_replacement() {
        assert!(!replaced(301, false, &[(412, true)]));
        assert!(!replaced(301, false, &[(301, true)]));
    }

    #[test]
    fn the_same_pid_back_is_no_replacement() {
        assert!(!replaced(301, true, &[(301, true)]));
    }

    #[test]
    fn no_server_is_no_replacement() {
        assert!(!replaced(301, true, &[]));
    }

    #[test]
    fn several_servers_are_no_replacement() {
        assert!(!replaced(301, true, &[(412, true), (413, true)]));
        assert!(!replaced(301, true, &[(412, true), (413, false)]));
    }

    #[test]
    fn a_new_server_that_is_already_gone_is_no_replacement() {
        assert!(!replaced(301, true, &[(412, false)]));
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;

    fn ok(lines: &str) -> RawOutcome {
        RawOutcome::new(Some(0), format!("SBOSA1 ok\n{lines}").as_bytes())
    }

    fn outcome_of(raw: &RawOutcome) -> Outcome {
        parse_outcome(raw).0
    }

    fn unknown(raw: &RawOutcome) -> String {
        match outcome_of(raw) {
            Outcome::Unknown(cause) => cause.to_string(),
            other => panic!("expected an unknown outcome, got {other:?}"),
        }
    }

    #[test]
    fn the_wrapper_headers_are_read() {
        let cancelled = RawOutcome::new(Some(0), b"SBOSA1 cancelled\n");
        assert_eq!(outcome_of(&cancelled), Outcome::Cancelled);
        let denied = RawOutcome::new(Some(0), b"SBOSA1 denied -60005\n");
        assert_eq!(outcome_of(&denied), Outcome::Denied(-60005));
        let error = RawOutcome::new(Some(0), b"SBOSA1 error -10810 Something broke.\n");
        let text = unknown(&error);
        assert!(
            text.contains("-10810") && text.contains("Something broke."),
            "{text}"
        );
    }

    #[test]
    fn every_transaction_result_is_read() {
        assert_eq!(
            outcome_of(&ok("SBTX1 busy\n")),
            Outcome::Transaction(TxResult::Busy)
        );
        assert_eq!(
            outcome_of(&ok("SBTX1 nothing-in-place\n")),
            Outcome::Transaction(TxResult::NothingInPlace)
        );
        for step in TxStep::ALL {
            assert_eq!(
                outcome_of(&ok(&format!("SBTX1 not-committed {}\n", step.as_str()))),
                Outcome::Transaction(TxResult::NotCommitted(step)),
                "{step:?}"
            );
        }
        assert_eq!(
            outcome_of(&ok(
                "SBTX1 committed replaced=no pid=412 restart=requested cleanup=ok\n"
            )),
            Outcome::Transaction(TxResult::Committed {
                replaced: false,
                pid: Some(412),
                restart: RestartRequest::Requested,
                cleanup: Cleanup::Done,
            })
        );
        assert_eq!(
            outcome_of(&ok(
                "SBTX1 committed replaced=yes pid=none restart=failed cleanup=ok\n"
            )),
            Outcome::Transaction(TxResult::Committed {
                replaced: true,
                pid: None,
                restart: RestartRequest::BothFailed,
                cleanup: Cleanup::Done,
            })
        );
    }

    #[test]
    fn privileges_and_guard_steps_are_named() {
        assert_eq!(
            outcome_of(&ok("SBTX1 not-committed privileges\n")).step(),
            DriverStep::NoPrivileges
        );
        assert_eq!(
            outcome_of(&ok("SBTX1 not-committed guard\n")).step(),
            DriverStep::NotCommitted(TxStep::Guard)
        );
        assert_eq!(
            outcome_of(&ok("SBTX1 not-committed extra-entry\n")).step(),
            DriverStep::NotCommitted(TxStep::ExtraEntry)
        );
    }

    #[test]
    fn a_failed_cleanup_is_a_leftover_of_a_commit() {
        let raw = ok("SBTX1 committed replaced=yes pid=88 restart=requested cleanup=failed\n");
        assert_eq!(
            outcome_of(&raw).step(),
            DriverStep::Committed {
                pid: Some(88),
                restart: RestartRequest::Requested,
                cleanup: Cleanup::LeftOver,
            }
        );
    }

    #[test]
    fn every_outcome_maps_to_its_step() {
        assert_eq!(Outcome::Cancelled.step(), DriverStep::Cancelled);
        assert_eq!(Outcome::Denied(-60007).step(), DriverStep::Denied);
        assert_eq!(
            Outcome::Unknown(UnknownCause::UnexpectedOutput {
                excerpt: "x".to_owned()
            })
            .step(),
            DriverStep::Unknown(UnknownCause::UnexpectedOutput {
                excerpt: "x".to_owned()
            })
        );
        assert_eq!(
            Outcome::Transaction(TxResult::Busy).step(),
            DriverStep::Busy
        );
        assert_eq!(
            Outcome::Transaction(TxResult::NothingInPlace).step(),
            DriverStep::NothingInPlace
        );
    }

    #[test]
    fn the_uid_line_is_read_apart_and_never_taken_as_the_result() {
        let raw = ok("SBUID1 ruid=501 euid=0\nSBTX1 busy\n");
        assert_eq!(
            parse_outcome(&raw),
            (
                Outcome::Transaction(TxResult::Busy),
                Some(Uids { ruid: 501, euid: 0 })
            )
        );
        let alone = ok("SBUID1 ruid=501 euid=501\n");
        let (outcome, uids) = parse_outcome(&alone);
        assert!(matches!(outcome, Outcome::Unknown(_)), "{outcome:?}");
        assert_eq!(
            uids,
            Some(Uids {
                ruid: 501,
                euid: 501
            })
        );
        // A garbled uid line is no uids, and changes nothing else.
        let garbled = ok("SBUID1 ruid=x euid=0\nSBTX1 busy\n");
        assert_eq!(
            parse_outcome(&garbled),
            (Outcome::Transaction(TxResult::Busy), None)
        );
    }

    #[test]
    fn the_last_result_line_counts_and_other_lines_are_ignored() {
        let raw = ok("noise\nSBTX1 busy\nmore noise\nSBTX1 not-committed copy\ntrailing\n");
        assert_eq!(
            outcome_of(&raw),
            Outcome::Transaction(TxResult::NotCommitted(TxStep::Copy))
        );
        // Without the space the word is not a result line.
        assert!(matches!(
            outcome_of(&ok("SBTX1busy\n")),
            Outcome::Unknown(_)
        ));
    }

    #[test]
    fn a_missing_garbled_or_truncated_result_is_unknown() {
        for raw in [
            ok(""),
            ok("SBTX1 \n"),
            ok("SBTX1 bogus\n"),
            ok("SBTX1 not-committed\n"),
            ok("SBTX1 not-committed somewhere\n"),
            ok("SBTX1 busy extra\n"),
            ok("SBTX1 committed replaced=no pid=412 restart=requested\n"),
            ok("SBTX1 committed replaced=no pid=412 restart=requested cleanup=\n"),
            ok("SBTX1 committed replaced=maybe pid=1 restart=requested cleanup=ok\n"),
            ok("SBTX1 committed replaced=no pid=-1 restart=requested cleanup=ok\n"),
            ok("SBTX1 committed replaced=no pid=+1 restart=requested cleanup=ok\n"),
            ok("SBTX1 committed replaced=no pid=99999999999 restart=requested cleanup=ok\n"),
            ok("SBTX1 committed replaced=no pid=1 restart=later cleanup=ok\n"),
            ok("SBTX1 committed replaced=no pid=1 restart=requested cleanup=maybe\n"),
            ok("SBTX1 committed pid=1 replaced=no restart=requested cleanup=ok\n"),
            ok("SBTX1 committed  replaced=no pid=1 restart=requested cleanup=ok\n"),
            RawOutcome::new(Some(0), b""),
            RawOutcome::new(Some(0), b"hello\nSBTX1 busy\n"),
            RawOutcome::new(Some(0), b"SBOSA1\n"),
            RawOutcome::new(Some(0), b"SBOSA1 ok extra\nSBTX1 busy\n"),
            RawOutcome::new(Some(0), b"SBOSA1 cancelled now\n"),
            RawOutcome::new(Some(0), b"SBOSA1 denied\n"),
            RawOutcome::new(Some(0), b"SBOSA1 denied soon\n"),
            RawOutcome::new(Some(0), b"SBOSA1 whatever\n"),
            RawOutcome::new(Some(0), b"SBOSA1 ok\nSBTX1 commi"),
        ] {
            let text = unknown(&raw);
            assert!(!text.is_empty() && !text.contains('\n'), "{raw:?}: {text}");
        }
    }

    #[test]
    fn a_non_zero_exit_is_unknown_whatever_it_printed() {
        let raw = RawOutcome::new(Some(1), b"SBOSA1 ok\nSBTX1 busy\n");
        let text = unknown(&raw);
        assert!(text.contains("code 1"), "{text}");
        let killed = RawOutcome::new(None, b"SBOSA1 ok\nSBTX1 busy\n");
        assert!(unknown(&killed).contains("signal"));
        let silent = RawOutcome::new(Some(2), b"");
        assert!(unknown(&silent).contains("no output"));
    }

    #[test]
    fn an_oversized_diagnostic_is_one_bounded_line() {
        let long = format!("{}\r\n{}", "é".repeat(400), "x".repeat(400));
        let raw = RawOutcome::new(Some(0), format!("SBOSA1 error 1 {long}\n").as_bytes());
        let text = unknown(&raw);
        assert_eq!(text.chars().count(), MAX_DIAGNOSTIC);
        assert!(!text.contains('\n') && !text.contains('\r'));
        let garbled = RawOutcome::new(Some(0), format!("{}\n", "z".repeat(5000)).as_bytes());
        assert_eq!(unknown(&garbled).chars().count(), MAX_DIAGNOSTIC);
        assert_eq!(diagnostic("  a\tb\nc  "), "a b c");
    }

    #[test]
    fn the_stdout_is_bounded_and_lossy() {
        let big = vec![b'a'; MAX_STDOUT + 10];
        assert_eq!(RawOutcome::new(Some(0), &big).stdout.len(), MAX_STDOUT);
        let invalid = RawOutcome::new(Some(0), b"SBOSA1 ok\n\xff\nSBTX1 busy\n");
        assert_eq!(outcome_of(&invalid), Outcome::Transaction(TxResult::Busy));
    }

    #[test]
    fn every_step_name_parses_back() {
        for step in TxStep::ALL {
            assert_eq!(TxStep::parse(step.as_str()), Some(step));
        }
        assert_eq!(TxStep::parse("Copy"), None);
    }
}

/// The root transaction (`crates/app/macos/driver-install.sh`) and
/// `scripts/driver-common.sh`, the manual scripts' shared file, agree on
/// every constant they share. Text only, so it runs on every OS.
#[cfg(test)]
mod shared_constants_tests {
    use super::DRIVER_BUNDLE;
    use crate::install::manifest::{HEADER, MAX_ENTRIES, MAX_FILE_BYTES};

    const TRANSACTION: &str = include_str!("../../macos/driver-install.sh");
    const COMMON: &str = include_str!("../../../../scripts/driver-common.sh");

    /// The value of the one top-level `NAME=value` line of `text`, quotes
    /// removed.
    fn value(text: &str, name: &str) -> String {
        let prefix = format!("{name}=");
        let values: Vec<&str> = text
            .lines()
            .filter_map(|line| line.strip_prefix(prefix.as_str()))
            .collect();
        assert_eq!(values.len(), 1, "{name} is defined once: {values:?}");
        let raw = values[0];
        for quote in ['"', '\''] {
            if let Some(inner) = raw.strip_prefix(quote).and_then(|v| v.strip_suffix(quote)) {
                return inner.to_owned();
            }
        }
        raw.to_owned()
    }

    #[test]
    fn the_transaction_and_driver_common_share_their_constants() {
        for name in [
            "HAL_PLUGIN_DIR",
            "DRIVER_BUNDLE",
            "DRIVER_EXECUTABLE",
            "COREAUDIOD_SERVICE",
            "PRIVATE_DIR",
            "DRIVER_INSTALL_GUARD_PREFIX",
            "DIR_MODE",
            "FILE_MODE",
            "EXEC_MODE",
            "KILLALL_FIRST_MAJOR",
            "KILLALL_FIRST_MINOR",
            "MANIFEST_HEADER",
            "MANIFEST_MAX_ENTRIES",
            "MANIFEST_MAX_FILE_BYTES",
        ] {
            assert_eq!(value(TRANSACTION, name), value(COMMON, name), "{name}");
        }
    }

    #[test]
    fn the_shared_constants_have_the_designed_values() {
        let get = |name| value(TRANSACTION, name);
        assert_eq!(get("HAL_PLUGIN_DIR"), "/Library/Audio/Plug-Ins/HAL");
        assert_eq!(get("DRIVER_BUNDLE"), DRIVER_BUNDLE);
        assert_eq!(get("DRIVER_EXECUTABLE"), "SoundBaboundMic");
        assert_eq!(
            get("COREAUDIOD_SERVICE"),
            "system/com.apple.audio.coreaudiod"
        );
        assert_eq!(
            get("PRIVATE_DIR"),
            "/Library/Application Support/Sound-Babound"
        );
        assert_eq!(get("DRIVER_INSTALL_GUARD_PREFIX"), "driver-install.");
        assert_eq!(get("DIR_MODE"), "755");
        assert_eq!(get("FILE_MODE"), "644");
        assert_eq!(get("EXEC_MODE"), "755");
        assert_eq!(
            (get("KILLALL_FIRST_MAJOR"), get("KILLALL_FIRST_MINOR")),
            ("14".into(), "4".into())
        );
        assert_eq!(get("MANIFEST_HEADER"), HEADER);
        assert_eq!(get("MANIFEST_MAX_ENTRIES"), MAX_ENTRIES.to_string());
        assert_eq!(get("MANIFEST_MAX_FILE_BYTES"), MAX_FILE_BYTES.to_string());
    }

    #[test]
    fn both_name_the_lock_and_apply_the_14_4_rule_through_the_constants() {
        assert!(TRANSACTION.contains("GUARD=$PRIVATE/$DRIVER_INSTALL_GUARD_PREFIX$BOOT.lock"));
        assert!(COMMON.contains("lock=\"$private/$DRIVER_INSTALL_GUARD_PREFIX$boot.lock\""));
        assert!(TRANSACTION.contains("PRIVATE=$ROOT$PRIVATE_DIR"));
        assert!(COMMON.contains("local private=\"$GUARD_ROOT$PRIVATE_DIR\""));
        assert!(TRANSACTION.contains("[ \"$major\" -gt \"$KILLALL_FIRST_MAJOR\" ]"));
        assert!(TRANSACTION.contains("[ \"$minor\" -ge \"$KILLALL_FIRST_MINOR\" ]"));
        // killall first from 14.4, launchctl first before, in both.
        assert!(TRANSACTION.contains(
            "if [ \"$killall_first\" = yes ]; then\n    \"$KILLALL\" coreaudiod >/dev/null 2>&1 ||\n        \"$LAUNCHCTL\" kickstart -k \"$COREAUDIOD_SERVICE\""
        ));
        assert!(COMMON.contains(
            "if macos_at_least \"$KILLALL_FIRST_MAJOR\" \"$KILLALL_FIRST_MINOR\"; then\n        killall coreaudiod || launchctl kickstart -k \"$COREAUDIOD_SERVICE\""
        ));
    }
}

#[cfg(test)]
mod unknown_cause_tests {
    use super::*;

    /// Today's diagnostic, as the parser composed it before the causes were
    /// typed: the whole line through [`diagnostic`].
    fn old_diagnostic(raw: &RawOutcome) -> String {
        let mut lines = raw.stdout.lines();
        let header = lines.next().unwrap_or("");
        let body: Vec<&str> = lines.collect();
        let last = body
            .iter()
            .rev()
            .chain(std::iter::once(&header))
            .find(|line| !line.trim().is_empty())
            .copied()
            .unwrap_or("no output");
        match raw.exit_code {
            Some(0) => {}
            Some(code) => {
                return diagnostic(&format!("the installer exited with code {code}: {last}"));
            }
            None => return diagnostic(&format!("the installer was ended by a signal: {last}")),
        }
        if header.trim().is_empty() {
            return "the installer gave no result".to_owned();
        }
        if let Some(rest) = header.strip_prefix("SBOSA1 error ") {
            let (code, message) = rest.split_once(' ').unwrap_or((rest, ""));
            return diagnostic(&format!(
                "the authorization failed with error {code}: {message}"
            ));
        }
        if header == "SBOSA1 ok" {
            return match body.iter().rev().find(|line| line.starts_with("SBTX1 ")) {
                Some(line) => diagnostic(&format!("unreadable installer result: {line}")),
                None => "the installer gave no result".to_owned(),
            };
        }
        diagnostic(&format!("unexpected installer output: {header}"))
    }

    #[test]
    fn an_unknown_cause_s_english_is_today_s_diagnostic_byte_for_byte() {
        let long = "x".repeat(400);
        // A run of blanks across the cut: the cut line ends in blanks.
        let spaced = format!("{}{}tail", "y".repeat(260), " ".repeat(40));
        let cases: Vec<(Option<i32>, String)> = vec![
            (Some(1), "SBOSA1 ok\nsomething\n".to_owned()),
            (Some(1), String::new()),
            (Some(1), "   \n\t\n".to_owned()),
            (Some(2), "SBOSA1 ok\n   indented line \t \n".to_owned()),
            (Some(3), format!("SBOSA1 ok\n{long}\n")),
            (Some(3), format!("SBOSA1 ok\n{spaced}\n")),
            (None, "partial\x07output\r\n".to_owned()),
            (Some(0), String::new()),
            (Some(0), "garbage header".to_owned()),
            (Some(0), format!("  {long}")),
            (Some(0), "SBOSA1 denied x".to_owned()),
            (Some(0), "SBOSA1 error -60008 not\tallowed  ".to_owned()),
            (Some(0), "SBOSA1 error -60008".to_owned()),
            (Some(0), "SBOSA1 error ".to_owned()),
            (Some(0), format!("SBOSA1 error 1 {long}")),
            (Some(0), "SBOSA1 ok\nSBTX1 committed what\n".to_owned()),
            (Some(0), format!("SBOSA1 ok\nSBTX1 {long}\n")),
            (Some(0), "SBOSA1 ok\nno result here\n".to_owned()),
            // A line of control characters only: the diagnostic ends after
            // the colon, it is not "no output".
            (Some(1), "\x07".to_owned()),
            (None, "\x07".to_owned()),
            // A control character inside the authorization error's code
            // stays a blank before the colon.
            (Some(0), "SBOSA1 error -42\x07 denied".to_owned()),
        ];
        for (exit_code, stdout) in cases {
            let raw = RawOutcome::new(exit_code, stdout.as_bytes());
            let (outcome, _) = parse_outcome(&raw);
            let Outcome::Unknown(cause) = outcome else {
                panic!("{outcome:?} for {stdout:?}");
            };
            let english = cause.to_string();
            assert_eq!(english, old_diagnostic(&raw), "{stdout:?}");
            assert_eq!(cause.text().render(crate::lang::Lang::En), english);
            assert!(english.chars().count() <= MAX_DIAGNOSTIC);
            let russian = cause.text().render(crate::lang::Lang::Ru);
            assert!(russian.chars().count() <= MAX_DIAGNOSTIC, "{russian}");
            assert!(!russian.contains('\n') && !russian.contains('\t'));
        }
    }

    fn unknown(exit_code: Option<i32>, stdout: &str) -> UnknownCause {
        let (outcome, _) = parse_outcome(&RawOutcome::new(exit_code, stdout.as_bytes()));
        match outcome {
            Outcome::Unknown(cause) => cause,
            other => panic!("{other:?} for {stdout:?}"),
        }
    }

    #[test]
    fn no_output_reads_as_no_output_in_each_language() {
        for stdout in ["", "   \n\t\n", "\n\n"] {
            let cause = unknown(Some(1), stdout);
            assert_eq!(
                cause,
                UnknownCause::Exited {
                    code: 1,
                    excerpt: Excerpt::NoOutput,
                }
            );
            assert_eq!(
                cause.to_string(),
                "the installer exited with code 1: no output"
            );
            assert_eq!(
                cause.text().render(crate::lang::Lang::Ru),
                "установщик завершился с кодом 1: нет вывода"
            );
            let cause = unknown(None, stdout);
            assert_eq!(
                cause.to_string(),
                "the installer was ended by a signal: no output"
            );
            assert_eq!(
                cause.text().render(crate::lang::Lang::Ru),
                "установщик был завершён сигналом: нет вывода"
            );
        }
    }

    #[test]
    fn a_line_of_control_characters_keeps_the_old_english_and_today_s_russian() {
        let cause = unknown(Some(1), "\x07");
        assert_eq!(
            cause,
            UnknownCause::Exited {
                code: 1,
                excerpt: Excerpt::Line(String::new()),
            }
        );
        assert_eq!(cause.to_string(), "the installer exited with code 1:");
        assert_eq!(
            cause.text().render(crate::lang::Lang::Ru),
            "установщик завершился с кодом 1: нет вывода"
        );

        let cause = unknown(None, "\x07");
        assert_eq!(cause.to_string(), "the installer was ended by a signal:");
        assert_eq!(
            cause.text().render(crate::lang::Lang::Ru),
            "установщик был завершён сигналом: нет вывода"
        );

        let cause = unknown(Some(0), "SBOSA1 error -42\x07 denied");
        assert_eq!(
            cause,
            UnknownCause::AuthorizationFailed {
                code: "-42 ".to_owned(),
                excerpt: "denied".to_owned(),
            }
        );
        assert_eq!(
            cause.to_string(),
            "the authorization failed with error -42 : denied"
        );
        assert_eq!(
            cause.text().render(crate::lang::Lang::Ru),
            "авторизация не удалась, ошибка -42: denied"
        );
    }

    #[test]
    fn a_step_debugs_as_its_quoted_word() {
        assert_eq!(format!("{:?}", TxStep::Copy), "\"copy\"");
        assert_eq!(
            format!("{:?}", DriverStep::NotCommitted(TxStep::ExtraEntry)),
            "NotCommitted(\"extra-entry\")"
        );
        for step in TxStep::ALL {
            assert_eq!(format!("{step:?}"), format!("{:?}", step.as_str()));
        }
    }
}
