//! The macOS side of the Sound-Babound Mic driver install: the root
//! transaction (`crates/app/macos/driver-install.sh`) and its elevation
//! wrapper (`crates/app/macos/driver-install.applescript` and
//! `driver-install-run.applescript`), embedded in the executable, and
//! [`MacDriverBackend`], which runs them through `/usr/bin/osascript`.
//!
//! The transaction is POSIX `sh`. The elevation wrapper runs it with the
//! `system` profile; the tests here run the real text with the `test`
//! profile, unprivileged, in a temp dir, with stubs for `chown`, `killall`,
//! `launchctl`, `pgrep`, `sw_vers` and `sysctl`, and read its result through
//! the shared [`crate::install::driver::parse_outcome`]. The wrapper's tests
//! run its shared handlers through real `osascript` with a non-privileged run
//! handler and a harmless receiver in place of the transaction; the
//! privileged run handler is only compiled (`osacompile`), never run.

use std::io::{self, Read, Write};
use std::process::{ChildStderr, Command, Stdio};
use std::sync::mpsc;

use crate::install::driver::{DriverBackend, RawOutcome, diagnostic};
use crate::lang::Lang;
use crate::text::Text;

/// The root transaction's text.
pub const TRANSACTION: &str = include_str!("../../macos/driver-install.sh");

/// The wrapper's shared handlers: `build_command(argv)`, `one_line` and the
/// error classification `classify`.
pub const WRAPPER_HANDLERS: &str = include_str!("../../macos/driver-install.applescript");

/// The wrapper's privileged run handler, with [`PROMPT_PLACEHOLDER`] where
/// the prompt goes.
pub const WRAPPER_RUN: &str = include_str!("../../macos/driver-install-run.applescript");

/// Where [`WRAPPER_RUN`] takes the authorization prompt's text.
pub const PROMPT_PLACEHOLDER: &str = "@DRIVER_PROMPT@";

/// The program that runs the wrapper.
const OSASCRIPT: &str = "/usr/bin/osascript";

/// The most of the wrapper's stderr kept for the log.
const MAX_STDERR: usize = 8 * 1024;

/// The program that lists the audio server.
const PGREP: &str = "/usr/bin/pgrep";

/// The audio server's process name.
const AUDIO_SERVER: &str = "coreaudiod";

/// How long one listing of the audio server may take.
const PGREP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// `text` as the inside of an AppleScript string literal.
fn applescript_string(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// `script` with [`PROMPT_PLACEHOLDER`] replaced by the authorization
/// prompt in `lang` ([`Text::DriverPrompt`], a fixed text per language), as
/// the inside of an AppleScript string literal.
fn with_prompt(script: &str, lang: Lang) -> String {
    script.replace(
        PROMPT_PLACEHOLDER,
        &applescript_string(&Text::DriverPrompt.render(lang)),
    )
}

/// The whole wrapper the backend runs: the shared handlers, then the
/// privileged run handler with the authorization prompt in `lang`.
pub fn privileged_script(lang: Lang) -> String {
    format!("{WRAPPER_HANDLERS}\n{}", with_prompt(WRAPPER_RUN, lang))
}

/// The driver install's OS side on macOS. `lang` is the authorization
/// prompt's language, the UI language the shell chose at startup.
pub struct MacDriverBackend {
    pub lang: Lang,
}

impl DriverBackend for MacDriverBackend {
    fn run_elevated(&self, source: &str, manifest: &str) -> io::Result<RawOutcome> {
        // The script, the Russian prompt included, goes to osascript's
        // stdin as UTF-8.
        run_osascript(
            &privileged_script(self.lang),
            &[TRANSACTION, source, manifest],
        )
    }

    fn audio_server_pids(&self) -> io::Result<Vec<u32>> {
        pids_of(AUDIO_SERVER)
    }

    fn process_gone(&self, pid: u32) -> bool {
        process_gone(pid)
    }
}

/// The pids of the processes named exactly `name`, through
/// `/usr/bin/pgrep -x`, bounded by [`PGREP_TIMEOUT`].
fn pids_of(name: &str) -> io::Result<Vec<u32>> {
    let mut command = Command::new(PGREP);
    command.args(["-x", name]).env_clear();
    match super::output_within(command, PGREP_TIMEOUT)? {
        Some(output) => parse_pgrep(output.status.code(), &output.stdout),
        None => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{PGREP} did not finish within {PGREP_TIMEOUT:?}"),
        )),
    }
}

/// `pgrep`'s answer: exit 0 with one pid per line, or exit 1 with nothing
/// (no process matched). Anything else (another exit, a line that is not a
/// positive decimal pid, a killed `pgrep`) is an error.
fn parse_pgrep(code: Option<i32>, stdout: &[u8]) -> io::Result<Vec<u32>> {
    let invalid = |what: String| io::Error::new(io::ErrorKind::InvalidData, what);
    let text = std::str::from_utf8(stdout)
        .map_err(|_| invalid(format!("{PGREP} printed something that is not UTF-8")))?;
    match code {
        Some(0) => {}
        Some(1) if text.trim().is_empty() => return Ok(Vec::new()),
        _ => {
            return Err(io::Error::other(format!(
                "{PGREP} failed (exit {code:?}): {}",
                diagnostic(text)
            )));
        }
    }
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            line.bytes()
                .all(|byte| byte.is_ascii_digit())
                .then(|| line.parse::<u32>().ok())
                .flatten()
                .filter(|pid| *pid > 0)
                .ok_or_else(|| {
                    invalid(format!("{PGREP} printed {:?}, not a pid", diagnostic(line)))
                })
        })
        .collect()
}

/// Whether the process `pid` is gone: `kill(pid, 0)` fails with `ESRCH`. A
/// process this one may not signal (`EPERM`, such as root's `coreaudiod`) is
/// alive. A pid that cannot name one process (0, or past `pid_t`) is gone:
/// `kill` would read it as a process group.
fn process_gone(pid: u32) -> bool {
    let Some(pid) = libc::pid_t::try_from(pid).ok().filter(|pid| *pid > 0) else {
        return true;
    };
    // SAFETY: signal 0 sends nothing; `kill` only checks that `pid` exists
    // and may be signalled. It touches no memory of this process.
    let result = unsafe { libc::kill(pid, 0) };
    result != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// The driver install's backend: [`MacDriverBackend`], whose authorization
/// prompt is in `lang`.
pub fn driver_backend(lang: Lang) -> Option<Box<dyn DriverBackend>> {
    Some(Box::new(MacDriverBackend { lang }))
}

/// Runs `/usr/bin/osascript - <args…>` with a cleared environment and
/// `script` on stdin, and waits for it on the calling thread (the runner's).
/// Its stdout is kept up to [`crate::install::driver::MAX_STDOUT`] bytes and
/// its stderr up to [`MAX_STDERR`] (logged, never parsed); both are read to
/// the end, so the child never blocks on a full pipe. The child is never
/// killed: the elevated transaction it runs must finish.
fn run_osascript(script: &str, args: &[&str]) -> io::Result<RawOutcome> {
    // The stderr reader starts before the child, so stdout and stderr are
    // always drained at the same time. The thread gets the pipe through a
    // channel once the child runs (it ends with nothing if the child fails
    // to start). Without that thread the child's stderr goes to null: read
    // here after stdout, a child that filled its stderr pipe would never
    // close stdout, and the runner would wait forever.
    let (pipe_tx, pipe_rx) = mpsc::channel::<ChildStderr>();
    let reader = std::thread::Builder::new()
        .name("driver-osascript-stderr".to_owned())
        .spawn(move || match pipe_rx.recv() {
            Ok(pipe) => read_bounded(pipe, MAX_STDERR),
            Err(_) => Ok(Vec::new()),
        });
    let stderr_to = match &reader {
        Ok(_) => Stdio::piped(),
        Err(err) => {
            tracing::warn!(error = %err, "no thread for the driver install's stderr; discarding it");
            Stdio::null()
        }
    };
    let mut child = Command::new(OSASCRIPT)
        .arg("-")
        .args(args)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr_to)
        .spawn()?;
    // The reader holds the pipe from here on; it only ever ends at the
    // pipe's EOF, so the read end is never dropped while osascript runs (a
    // write to a closed pipe would kill it with SIGPIPE and lose the result
    // line). The thread is alive (it blocks in `recv` until this send or
    // the sender's drop), so the send cannot fail.
    if let Some(pipe) = child.stderr.take() {
        let _ = pipe_tx.send(pipe);
    }
    drop(pipe_tx);
    // osascript reads the whole script before it runs it or prints
    // anything, so writing it first cannot deadlock; closing stdin ends it.
    let written = match child.stdin.take() {
        Some(mut stdin) => stdin.write_all(script.as_bytes()),
        None => Ok(()),
    };
    let stdout = match child.stdout.take() {
        Some(pipe) => read_bounded(pipe, crate::install::driver::MAX_STDOUT),
        None => Ok(Vec::new()),
    };
    let stderr = match reader {
        Ok(reader) => reader.join().unwrap_or_else(|_| Ok(Vec::new())),
        Err(_) => Ok(Vec::new()),
    };
    let status = child.wait()?;
    written?;
    let stdout = stdout?;
    let stderr = String::from_utf8_lossy(&stderr.unwrap_or_default()).into_owned();
    if !stderr.trim().is_empty() {
        if status.success() {
            tracing::debug!(stderr = %diagnostic(&stderr), "the driver install's wrapper wrote to stderr");
        } else {
            tracing::warn!(stderr = %diagnostic(&stderr), %status, "the driver install's wrapper failed");
        }
    }
    Ok(RawOutcome::new(status.code(), &stdout))
}

/// Reads `pipe` to the end, keeping at most `limit` bytes.
fn read_bounded(mut pipe: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    pipe.by_ref()
        .take(u64::try_from(limit).unwrap_or(u64::MAX))
        .read_to_end(&mut kept)?;
    io::copy(&mut pipe, &mut io::sink())?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    use sha2::{Digest, Sha256};

    use super::TRANSACTION;
    use crate::install::driver::{Outcome, RawOutcome, TxResult, TxStep, Uids, parse_outcome};
    use crate::install::driver_flow::{Cleanup, RestartRequest};
    use crate::test_support::TempDir;

    const BOOT: &str = "01234567-89AB-CDEF-0123-456789ABCDEF";
    const OTHER_BOOT: &str = "FEDCBA98-7654-3210-FEDC-BA9876543210";
    const BUNDLE: &str = "SoundBaboundMic.driver";
    const PID: u32 = 4242;
    const QUARANTINE: &str = "com.apple.quarantine";
    const QUARANTINE_VALUE: &str = "0081;5f5e1000;Sound-Babound test;";

    /// The bundle's executable and its other file, as the manifest names
    /// them.
    const EXECUTABLE: &str = "Contents/MacOS/SoundBaboundMic";
    const PLIST: &str = "Contents/Info.plist";
    const RESOURCE: &str = "Contents/Resources/readme.txt";

    fn command_text(program: &str, args: &[&str]) -> String {
        let output = Command::new(program).args(args).output().unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn uid(flag: &str) -> u32 {
        command_text("/usr/bin/id", &[flag]).parse().unwrap()
    }

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn executable(path: &Path, text: &str) {
        fs::write(path, text).unwrap();
        set_mode(path, 0o755);
    }

    /// One node of a tree snapshot: its kind, mode and content.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Node {
        Dir(u32),
        File(u32, Vec<u8>),
        Link(PathBuf),
        Other,
    }

    /// Every entry below `root` (the root itself as ""), by relative path.
    fn tree(root: &Path) -> BTreeMap<String, Node> {
        fn walk(root: &Path, rel: &str, out: &mut BTreeMap<String, Node>) {
            let path = if rel.is_empty() {
                root.to_path_buf()
            } else {
                root.join(rel)
            };
            let meta = fs::symlink_metadata(&path).unwrap();
            let mode = meta.mode() & 0o7777;
            let node = if meta.file_type().is_symlink() {
                Node::Link(fs::read_link(&path).unwrap())
            } else if meta.is_dir() {
                let mut names: Vec<String> = fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect();
                names.sort();
                for name in names {
                    let child = if rel.is_empty() {
                        name
                    } else {
                        format!("{rel}/{name}")
                    };
                    walk(root, &child, out);
                }
                Node::Dir(mode)
            } else if meta.is_file() {
                Node::File(mode, fs::read(&path).unwrap())
            } else {
                Node::Other
            };
            out.insert(rel.to_owned(), node);
        }
        let mut out = BTreeMap::new();
        if fs::symlink_metadata(root).is_ok() {
            walk(root, "", &mut out);
        }
        out
    }

    /// The contents of a tree without modes, to compare an installed copy
    /// with its source.
    fn contents(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
        tree(root)
            .into_iter()
            .map(|(rel, node)| match node {
                Node::File(_, bytes) => (rel, Some(bytes)),
                _ => (rel, None),
            })
            .collect()
    }

    /// The v1 manifest of the bundle at `bundle`, as `write_driver_manifest`
    /// makes it.
    fn manifest_of(bundle: &Path) -> String {
        let mut text = String::from("sound-babound-mic-manifest 1\narch arm64\n");
        let entries = tree(bundle);
        let mut paths: Vec<&String> = entries.keys().filter(|rel| !rel.is_empty()).collect();
        paths.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        for rel in paths {
            match &entries[rel] {
                Node::Dir(_) => text.push_str(&format!("dir {rel}\n")),
                Node::File(_, bytes) => {
                    let sum = sha_hex(bytes);
                    text.push_str(&format!("file {rel} {} {sum}\n", bytes.len()));
                }
                other => panic!("{rel}: {other:?} in a fixture bundle"),
            }
        }
        text
    }

    fn sha_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Writes a small driver-shaped bundle at `bundle` (a Mach-O executable,
    /// a plist and a resource) and signs it ad hoc.
    fn make_bundle(bundle: &Path) {
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::create_dir_all(bundle.join("Contents/Resources")).unwrap();
        fs::write(
            bundle.join(PLIST),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n<dict>\n\
             \t<key>CFBundleExecutable</key>\n\t<string>SoundBaboundMic</string>\n\
             \t<key>CFBundleIdentifier</key>\n\t<string>test.sound-babound.transaction</string>\n\
             </dict>\n</plist>\n",
        )
        .unwrap();
        fs::copy("/usr/bin/true", bundle.join(EXECUTABLE)).unwrap();
        fs::write(bundle.join(RESOURCE), "a resource\n").unwrap();
        sign(bundle);
    }

    fn sign(bundle: &Path) {
        let status = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(bundle)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
    }

    fn xattr_set(path: &Path, name: &str, value: &str) {
        let output = Command::new("/usr/bin/xattr")
            .args(["-w", name, value])
            .arg(path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn xattr_get(path: &Path, name: &str) -> Option<String> {
        let output = Command::new("/usr/bin/xattr")
            .args(["-p", name])
            .arg(path)
            .output()
            .unwrap();
        output.status.success().then(|| {
            String::from_utf8(output.stdout)
                .unwrap()
                .trim_end()
                .to_owned()
        })
    }

    /// A process that lives until it is dropped, for a held lock.
    struct Live(Child);

    impl Live {
        fn new() -> Live {
            Live(Command::new("/bin/sleep").arg("60").spawn().unwrap())
        }

        fn pid(&self) -> u32 {
            self.0.id()
        }
    }

    impl Drop for Live {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The pid of a process that has ended.
    fn dead_pid() -> u32 {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    /// A run of the transaction.
    #[derive(Debug)]
    struct Run {
        outcome: Outcome,
        uids: Option<Uids>,
        elapsed: Duration,
    }

    impl Run {
        fn result(&self) -> TxResult {
            match &self.outcome {
                Outcome::Transaction(result) => result.clone(),
                other => panic!("expected a transaction result, got {other:?}"),
            }
        }
    }

    fn committed(replaced: bool, cleanup: Cleanup) -> TxResult {
        TxResult::Committed {
            replaced,
            pid: Some(PID),
            restart: RestartRequest::Requested,
            cleanup,
        }
    }

    fn not_committed(step: TxStep) -> TxResult {
        TxResult::NotCommitted(step)
    }

    /// A temp root laid out like the system (`Library/Application Support`,
    /// the HAL folder, `private/tmp`), the stubs in `bin`, their call log,
    /// and a signed source bundle with its manifest.
    struct Txn {
        _tmp: TempDir,
        base: PathBuf,
        root: PathBuf,
        bin: PathBuf,
        log: PathBuf,
        src: PathBuf,
        manifest: String,
    }

    impl Txn {
        fn new(tag: &str) -> Txn {
            let tmp = TempDir::new(&format!("txn-{tag}"));
            let base = fs::canonicalize(tmp.path()).unwrap();
            let root = base.join("root");
            for dir in [
                "",
                "Library",
                "Library/Application Support",
                "Library/Audio",
                "Library/Audio/Plug-Ins",
                "Library/Audio/Plug-Ins/HAL",
                "private",
                "private/tmp",
            ] {
                let path = if dir.is_empty() {
                    root.clone()
                } else {
                    root.join(dir)
                };
                fs::create_dir_all(&path).unwrap();
                set_mode(&path, 0o755);
            }
            let bin = base.join("bin");
            fs::create_dir_all(&bin).unwrap();
            let src = base.join("src").join(BUNDLE);
            make_bundle(&src);
            let manifest = manifest_of(&src);
            let txn = Txn {
                base: base.clone(),
                root,
                bin,
                log: base.join("log"),
                src,
                manifest,
                _tmp: tmp,
            };
            let flag = |name: &str| txn.base.join(name).display().to_string();
            txn.stub(
                "chown",
                &format!("[ -e '{}' ] && exit 1\nexit 0", flag("chown.fail")),
            );
            for name in ["killall", "launchctl"] {
                txn.stub(
                    name,
                    &format!(
                        "[ -e '{}' ] && exit 1\nexit 0",
                        flag(&format!("{name}.fail"))
                    ),
                );
            }
            txn.stub("pgrep", &format!("echo {PID}"));
            txn.stub("sw_vers", "echo 15.1");
            txn.stub("sysctl", &format!("echo {BOOT}"));
            txn
        }

        /// Writes the stub `name`: it logs its arguments, then runs `body`.
        fn stub(&self, name: &str, body: &str) {
            executable(
                &self.bin.join(name),
                &format!(
                    "#!/bin/sh\necho \"{name} $*\" >> '{}'\n{body}\n",
                    self.log.display()
                ),
            );
        }

        fn fail(&self, tool: &str) {
            fs::write(self.base.join(format!("{tool}.fail")), "").unwrap();
        }

        fn log(&self) -> Vec<String> {
            fs::read_to_string(&self.log)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        /// The stubs called, by name, in order.
        fn calls(&self) -> Vec<String> {
            self.log()
                .iter()
                .map(|line| line.split(' ').next().unwrap().to_owned())
                .collect()
        }

        fn private(&self) -> PathBuf {
            self.root.join("Library/Application Support/Sound-Babound")
        }

        fn staging(&self) -> PathBuf {
            self.private().join("driver-staging")
        }

        fn hal(&self) -> PathBuf {
            self.root.join("Library/Audio/Plug-Ins/HAL")
        }

        fn dest(&self) -> PathBuf {
            self.hal().join(BUNDLE)
        }

        fn lock(&self, boot: &str) -> PathBuf {
            self.private().join(format!("driver-install.{boot}.lock"))
        }

        /// The names in the staging parent (none when it is absent).
        fn staged(&self) -> Vec<String> {
            fs::read_dir(self.staging())
                .map(|dir| {
                    dir.map(|entry| entry.unwrap().file_name().into_string().unwrap())
                        .collect()
                })
                .unwrap_or_default()
        }

        /// Creates the private directory and the staging parent as the
        /// transaction would.
        fn make_private(&self) {
            for dir in [self.private(), self.staging()] {
                fs::create_dir(&dir).unwrap();
                set_mode(&dir, 0o700);
            }
        }

        /// Installs an older driver at the destination.
        fn old_bundle(&self) {
            let contents = self.dest().join("Contents");
            fs::create_dir_all(&contents).unwrap();
            fs::write(contents.join("old.txt"), "the old driver\n").unwrap();
        }

        fn euid(&self) -> String {
            uid("-u").to_string()
        }

        fn run(&self) -> Run {
            self.run_as(&self.euid(), &self.src, &self.manifest)
        }

        fn run_with_manifest(&self, manifest: &str) -> Run {
            self.run_as(&self.euid(), &self.src, manifest)
        }

        fn run_as(&self, euid: &str, src: &Path, manifest: &str) -> Run {
            self.run_in(&["/bin/bash", "-p"], euid, src, manifest)
        }

        /// Runs the transaction through `shell` as the wrapper's command
        /// does: a cleared environment, then `<shell> -c <text> <name>
        /// test <root> <bin> <euid> <source> <manifest>`.
        fn run_in(&self, shell: &[&str], euid: &str, src: &Path, manifest: &str) -> Run {
            let started = Instant::now();
            let output = Command::new("/usr/bin/env")
                .args(["-i", "PATH=/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL=C"])
                .args(shell)
                .arg("-c")
                .arg(TRANSACTION)
                .arg("sound-babound-driver-install")
                .arg("test")
                .arg(&self.root)
                .arg(&self.bin)
                .arg(euid)
                .arg(src)
                .arg(manifest)
                .output()
                .unwrap();
            let elapsed = started.elapsed();
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            let mut stdout = b"SBOSA1 ok\n".to_vec();
            stdout.extend_from_slice(&output.stdout);
            let (outcome, uids) = parse_outcome(&RawOutcome::new(Some(0), &stdout));
            let lines = String::from_utf8_lossy(&output.stdout);
            assert_eq!(
                lines.lines().filter(|l| l.starts_with("SBTX1 ")).count(),
                1,
                "exactly one result line: {lines}"
            );
            Run {
                outcome,
                uids,
                elapsed,
            }
        }

        /// Asserts the source bundle was installed as it is.
        fn assert_installed(&self) {
            assert_eq!(contents(&self.dest()), contents(&self.src));
        }

        /// Asserts that the lock is released: the private directory holds
        /// no lock file.
        fn assert_released(&self) {
            let locks: Vec<String> = fs::read_dir(self.private())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.ends_with(".lock"))
                .collect();
            assert!(locks.is_empty(), "{locks:?}");
        }
    }

    // ---- Privileges ----------------------------------------------------------

    /// Asserts that a refused privilege check created nothing.
    fn assert_untouched_by_privileges(txn: &Txn, old: &BTreeMap<String, Node>, run: &Run) {
        assert_eq!(run.result(), not_committed(TxStep::Privileges));
        assert!(!txn.private().exists(), "no private dir");
        assert!(
            fs::read_dir(txn.root.join("private/tmp"))
                .unwrap()
                .next()
                .is_none(),
            "the probe is removed"
        );
        assert_eq!(&tree(&txn.dest()), old, "the old bundle is unchanged");
    }

    #[test]
    fn a_wrong_expected_euid_is_no_privileges_and_creates_nothing() {
        let txn = Txn::new("wrong-euid");
        txn.old_bundle();
        let old = tree(&txn.dest());
        let other = (uid("-u") + 1).to_string();
        let run = txn.run_as(&other, &txn.src, &txn.manifest);
        assert_untouched_by_privileges(&txn, &old, &run);
    }

    #[test]
    fn a_failing_root_only_probe_is_no_privileges_and_creates_nothing() {
        let txn = Txn::new("probe");
        txn.old_bundle();
        let old = tree(&txn.dest());
        txn.fail("chown");
        let run = txn.run();
        assert_untouched_by_privileges(&txn, &old, &run);
        assert_eq!(txn.calls(), ["chown"], "only the probe ran");
        assert!(txn.log()[0].starts_with("chown 1:1 "), "{:?}", txn.log());
    }

    #[test]
    fn an_expected_euid_of_zero_is_refused() {
        let txn = Txn::new("root-euid");
        txn.old_bundle();
        let old = tree(&txn.dest());
        let run = txn.run_as("0", &txn.src, &txn.manifest);
        assert_untouched_by_privileges(&txn, &old, &run);
    }

    #[test]
    fn a_missing_stub_is_refused() {
        let txn = Txn::new("stubs");
        fs::remove_file(txn.bin.join("killall")).unwrap();
        let run = txn.run();
        assert_eq!(run.result(), not_committed(TxStep::Privileges));
        assert!(!txn.private().exists());
    }

    #[test]
    fn the_uid_line_carries_the_callers_uids() {
        let txn = Txn::new("uids");
        let run = txn.run();
        assert_eq!(
            run.uids,
            Some(Uids {
                ruid: uid("-ru"),
                euid: uid("-u"),
            })
        );
        let refused = txn.run_as("0", &txn.src, &txn.manifest);
        assert_eq!(refused.uids, run.uids, "printed before the check");
    }

    // ---- Installs -------------------------------------------------------------

    #[test]
    fn a_first_install_commits_the_source_and_leaves_nothing_behind() {
        let txn = Txn::new("first");
        fs::remove_dir(txn.hal()).unwrap();
        let run = txn.run();
        assert_eq!(run.result(), committed(false, Cleanup::Done));
        txn.assert_installed();
        assert!(txn.staged().is_empty(), "{:?}", txn.staged());
        txn.assert_released();
        assert_eq!(mode(&txn.hal()), 0o755, "the HAL folder is created");
    }

    #[test]
    fn a_reinstall_replaces_the_old_content() {
        let txn = Txn::new("reinstall");
        txn.old_bundle();
        let run = txn.run();
        assert_eq!(run.result(), committed(true, Cleanup::Done));
        txn.assert_installed();
        assert!(!txn.dest().join("Contents/old.txt").exists());
        assert!(txn.staged().is_empty(), "{:?}", txn.staged());
        txn.assert_released();
    }

    #[test]
    fn the_transaction_runs_under_dash_zsh_and_bash() {
        for shell in [
            &["/bin/dash"][..],
            &["/bin/zsh", "--emulate", "sh", "-p"][..],
            &["/bin/bash", "-p"][..],
        ] {
            let txn = Txn::new("shells");
            txn.old_bundle();
            let run = txn.run_in(shell, &txn.euid(), &txn.src, &txn.manifest);
            assert_eq!(run.result(), committed(true, Cleanup::Done), "{shell:?}");
            txn.assert_installed();
            assert!(txn.staged().is_empty(), "{shell:?}");
        }
    }

    // ---- Recovery -------------------------------------------------------------

    #[test]
    fn abandoned_staging_is_removed() {
        let txn = Txn::new("abandoned");
        txn.make_private();
        let leftover = txn.staging().join("stage-abc123");
        fs::create_dir_all(leftover.join(BUNDLE).join("Contents")).unwrap();
        fs::write(leftover.join("junk"), "junk").unwrap();
        let run = txn.run();
        assert_eq!(run.result(), committed(false, Cleanup::Done));
        txn.assert_installed();
        assert!(txn.staged().is_empty(), "{:?}", txn.staged());
    }

    #[test]
    fn an_interrupted_reinstall_is_recovered_into_a_clean_install() {
        let txn = Txn::new("interrupted");
        txn.make_private();
        let old = txn.staging().join("stage-xyz789/old/Contents");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("old.txt"), "the old driver\n").unwrap();
        let run = txn.run();
        assert_eq!(run.result(), committed(false, Cleanup::Done));
        txn.assert_installed();
        assert!(txn.staged().is_empty(), "{:?}", txn.staged());
    }

    // ---- Cleanup failure --------------------------------------------------------

    #[test]
    fn a_failed_cleanup_still_commits_and_the_next_run_removes_the_leftover() {
        let txn = Txn::new("cleanup");
        txn.old_bundle();
        txn.stub(
            "rm",
            "case \"$*\" in *driver-staging/stage-*) exit 1 ;; esac\nexec /bin/rm \"$@\"",
        );
        let run = txn.run();
        assert_eq!(run.result(), committed(true, Cleanup::LeftOver));
        txn.assert_installed();
        assert_eq!(txn.staged().len(), 1, "{:?}", txn.staged());
        txn.assert_released();

        fs::remove_file(txn.bin.join("rm")).unwrap();
        let again = txn.run();
        assert_eq!(again.result(), committed(true, Cleanup::Done));
        txn.assert_installed();
        assert!(txn.staged().is_empty(), "{:?}", txn.staged());
    }

    // ---- The private directory and the guard ------------------------------------

    #[test]
    fn the_private_directory_is_created_at_mode_700_owned_by_the_caller() {
        let txn = Txn::new("private");
        txn.run();
        let meta = fs::symlink_metadata(txn.private()).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.mode() & 0o7777, 0o700);
        assert_eq!(meta.uid(), uid("-u"));
        assert_eq!(mode(&txn.staging()), 0o700);
    }

    #[test]
    fn a_group_writable_private_directory_is_refused_and_left_as_it_was() {
        let txn = Txn::new("private-wide");
        txn.old_bundle();
        let old = tree(&txn.dest());
        fs::create_dir(txn.private()).unwrap();
        set_mode(&txn.private(), 0o770);
        let run = txn.run();
        assert_eq!(run.result(), not_committed(TxStep::Ancestors));
        assert_eq!(mode(&txn.private()), 0o770, "never narrowed");
        assert!(fs::read_dir(txn.private()).unwrap().next().is_none());
        assert_eq!(tree(&txn.dest()), old);
    }

    #[test]
    fn a_private_directory_that_is_a_link_is_refused_and_left_as_it_was() {
        let txn = Txn::new("private-link");
        let elsewhere = txn.base.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        set_mode(&elsewhere, 0o700);
        symlink(&elsewhere, txn.private()).unwrap();
        let run = txn.run();
        assert_eq!(run.result(), not_committed(TxStep::Ancestors));
        assert_eq!(fs::read_link(txn.private()).unwrap(), elsewhere);
        assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());
        assert!(!txn.dest().exists());
    }

    #[test]
    fn a_lock_held_by_a_live_pid_is_busy_and_changes_nothing() {
        let txn = Txn::new("busy");
        txn.old_bundle();
        txn.make_private();
        let holder = Live::new();
        fs::write(txn.lock(BOOT), format!("{}\n", holder.pid())).unwrap();
        let old = tree(&txn.dest());
        let private = tree(&txn.private());
        let run = txn.run();
        assert_eq!(run.result(), TxResult::Busy);
        assert_eq!(tree(&txn.dest()), old);
        assert_eq!(tree(&txn.private()), private, "the lock is kept");
    }

    #[test]
    fn a_lock_with_a_dead_pid_is_reclaimed() {
        let txn = Txn::new("dead-lock");
        txn.make_private();
        fs::write(txn.lock(BOOT), format!("{}\n", dead_pid())).unwrap();
        // shlock takes a lock changed within the last second as possibly
        // fresh; a crashed holder's lock is older.
        std::thread::sleep(Duration::from_millis(2100));
        let run = txn.run();
        assert_eq!(run.result(), committed(false, Cleanup::Done));
        txn.assert_installed();
        txn.assert_released();
    }

    #[test]
    fn another_boots_lock_is_ignored_then_removed() {
        let txn = Txn::new("other-boot");
        txn.make_private();
        let holder = Live::new();
        fs::write(txn.lock(OTHER_BOOT), format!("{}\n", holder.pid())).unwrap();
        let run = txn.run();
        assert_eq!(run.result(), committed(false, Cleanup::Done));
        txn.assert_installed();
        assert!(!txn.lock(OTHER_BOOT).exists());
        txn.assert_released();
    }

    #[test]
    fn a_malformed_boot_session_is_a_guard_failure() {
        for boot in ["garbage", "", "01234567-89AB-CDEF-0123-456789ABCDEG"] {
            let txn = Txn::new("boot");
            txn.old_bundle();
            let old = tree(&txn.dest());
            txn.stub("sysctl", &format!("echo '{boot}'"));
            let run = txn.run();
            assert_eq!(run.result(), not_committed(TxStep::Guard), "{boot:?}");
            assert_eq!(tree(&txn.dest()), old);
            assert!(txn.staged().is_empty());
        }
    }

    // ---- Refusals -----------------------------------------------------------------

    /// Runs `txn` over an installed old bundle and asserts the refusal at
    /// `step`, with the old bundle byte-identical and no staging behind.
    fn assert_refused(txn: &Txn, manifest: &str, step: TxStep) -> Run {
        let old = tree(&txn.dest());
        let run = txn.run_with_manifest(manifest);
        assert_eq!(run.result(), not_committed(step));
        assert_eq!(tree(&txn.dest()), old, "the old bundle is unchanged");
        assert!(txn.staged().is_empty(), "{:?}", txn.staged());
        run
    }

    #[test]
    fn a_changed_byte_fails_the_check() {
        let txn = Txn::new("changed");
        txn.old_bundle();
        let path = txn.src.join(RESOURCE);
        let mut bytes = fs::read(&path).unwrap();
        bytes[0] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert_refused(&txn, &txn.manifest, TxStep::Verify);
    }

    #[test]
    fn an_extra_source_entry_is_refused() {
        let txn = Txn::new("extra");
        txn.old_bundle();
        fs::write(txn.src.join("Contents/extra.txt"), "extra").unwrap();
        assert_refused(&txn, &txn.manifest, TxStep::ExtraEntry);
        let txn = Txn::new("extra-link");
        txn.old_bundle();
        symlink("/etc/hosts", txn.src.join("Contents/link")).unwrap();
        assert_refused(&txn, &txn.manifest, TxStep::ExtraEntry);
    }

    #[test]
    fn a_missing_entry_is_refused() {
        let txn = Txn::new("missing");
        txn.old_bundle();
        fs::remove_file(txn.src.join(RESOURCE)).unwrap();
        assert_refused(&txn, &txn.manifest, TxStep::Copy);
    }

    #[test]
    fn a_symlink_in_place_of_a_file_is_refused() {
        let txn = Txn::new("symlink");
        txn.old_bundle();
        let path = txn.src.join(RESOURCE);
        let target = txn.base.join("target.txt");
        fs::copy(&path, &target).unwrap();
        fs::remove_file(&path).unwrap();
        symlink(&target, &path).unwrap();
        assert_refused(&txn, &txn.manifest, TxStep::Copy);
    }

    #[test]
    fn a_fifo_in_place_of_a_file_is_refused_without_hanging() {
        let txn = Txn::new("fifo");
        txn.old_bundle();
        let path = txn.src.join(RESOURCE);
        fs::remove_file(&path).unwrap();
        let status = Command::new("/usr/bin/mkfifo").arg(&path).status().unwrap();
        assert!(status.success());
        let run = assert_refused(&txn, &txn.manifest, TxStep::Copy);
        assert!(run.elapsed < Duration::from_secs(10), "{:?}", run.elapsed);
    }

    #[test]
    fn a_file_larger_than_its_manifest_length_is_refused() {
        let txn = Txn::new("oversized");
        txn.old_bundle();
        let path = txn.src.join(RESOURCE);
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b'!');
        fs::write(&path, bytes).unwrap();
        assert_refused(&txn, &txn.manifest, TxStep::Copy);
    }

    #[test]
    fn a_manifest_outside_the_grammar_is_refused() {
        let txn = Txn::new("manifest");
        txn.old_bundle();
        let good = txn.manifest.clone();
        let sum = "0".repeat(64);
        let mut bad = vec![
            good.replace("dir Contents\n", "dir Contents/../x\n"),
            good.replace("dir Contents\n", "dir ./Contents\n"),
            good.replace("dir Contents\n", "dir .Contents\n"),
            good.replace("dir Contents\n", "dir -Contents\n"),
            good.replace("dir Contents\n", "dir /Contents\n"),
            good.replace("dir Contents\n", "dir Contents/\n"),
            good.replace("dir Contents\n", "dir Con tents\n"),
            good.replace("dir Contents\n", "dir Contents*\n"),
            good.replace("dir Contents\n", "dir  Contents\n"),
            good.replace("dir Contents\n", "dir Contents \n"),
            good.replace("dir Contents\n", "folder Contents\n"),
            good.trim_end_matches('\n').to_owned(),
            good.replace(
                "sound-babound-mic-manifest 1",
                "sound-babound-mic-manifest 2",
            ),
            good.replace("arch arm64\n", ""),
            good.replace("arch arm64\n", "arch arm64\narch arm64\n"),
            good.replace("arch arm64\n", "arch ppc\n"),
            format!("{good}arch x86_64\n"),
            format!("{good}\n"),
            // Out of order, repeated, and an unlisted parent.
            format!("{good}dir Contents\n"),
            format!("{good}dir A\n"),
            format!("{good}dir Zzz/x\n"),
            // Lengths and sums.
            format!("{good}file zz 01 {sum}\n"),
            format!("{good}file zz -1 {sum}\n"),
            format!("{good}file zz 33554433 {sum}\n"),
            format!("{good}file zz 1 {}\n", "A".repeat(64)),
            format!("{good}file zz 1 {}\n", "0".repeat(63)),
            format!("{good}file zz 1\n"),
        ];
        // More than 64 entries.
        let mut many = good.clone();
        for i in 0..64 {
            many.push_str(&format!("dir z{i:03}\n"));
        }
        bad.push(many);
        for manifest in bad {
            let old = tree(&txn.dest());
            let run = txn.run_with_manifest(&manifest);
            assert_eq!(
                run.result(),
                not_committed(TxStep::Manifest),
                "{manifest:?}"
            );
            assert_eq!(tree(&txn.dest()), old);
            assert!(!txn.private().exists(), "nothing created: {manifest:?}");
        }
    }

    #[test]
    fn the_byte_order_check_accepts_what_the_generator_sorts() {
        // "a+b" < "a-b" < "a.b" < "a/b" < "a0" < "aA" < "a_" < "aa" in bytes.
        let txn = Txn::new("order");
        let sum = sha_hex(b"");
        let mut manifest = String::from("sound-babound-mic-manifest 1\narch arm64\narch x86_64\n");
        for path in ["a", "a+b", "a-b", "a.b", "a/b", "a0", "aA", "a_", "aa"] {
            if path == "a" {
                manifest.push_str("dir a\n");
            } else {
                manifest.push_str(&format!("file {path} 0 {sum}\n"));
            }
        }
        // Valid, so the run gets past the manifest (and stops at the copy:
        // the source has none of these).
        let run = txn.run_with_manifest(&manifest);
        assert_eq!(run.result(), not_committed(TxStep::Copy));
        // "a9" sorts before "aA", so after it is out of order.
        let swapped = manifest.replace(
            &format!("file aA 0 {sum}\n"),
            &format!("file aA 0 {sum}\nfile a9 0 {sum}\n"),
        );
        let run = txn.run_with_manifest(&swapped);
        assert_eq!(run.result(), not_committed(TxStep::Manifest));
    }

    #[test]
    fn an_unsafe_ancestor_is_refused() {
        let txn = Txn::new("ancestor");
        txn.old_bundle();
        set_mode(&txn.root.join("Library/Audio"), 0o775);
        assert_refused(&txn, &txn.manifest, TxStep::Ancestors);
        let txn = Txn::new("ancestor-private");
        txn.old_bundle();
        set_mode(&txn.root.join("Library/Application Support"), 0o757);
        assert_refused(&txn, &txn.manifest, TxStep::Ancestors);
        assert!(!txn.private().exists());
    }

    #[test]
    fn a_failed_signature_is_refused() {
        let txn = Txn::new("signature");
        txn.old_bundle();
        let path = txn.src.join(RESOURCE);
        fs::write(&path, "a changed resource\n").unwrap();
        let manifest = manifest_of(&txn.src);
        assert_refused(&txn, &manifest, TxStep::Signature);
    }

    // ---- Commit failure ------------------------------------------------------------

    /// A stub `mv` that fails the rename into the HAL folder, and the
    /// rollback too when `rollback` is set.
    fn failing_mv(txn: &Txn, rollback: bool) {
        let rollback = if rollback {
            "exit 1"
        } else {
            "exec /bin/mv \"$@\""
        };
        txn.stub(
            "mv",
            &format!(
                "case \"$1\" in */old) {rollback} ;; esac\n\
                 case \"$2\" in */HAL/{BUNDLE}) exit 1 ;; esac\n\
                 exec /bin/mv \"$@\""
            ),
        );
    }

    #[test]
    fn a_failed_rename_restores_the_old_bundle() {
        let txn = Txn::new("commit");
        txn.old_bundle();
        failing_mv(&txn, false);
        assert_refused(&txn, &txn.manifest, TxStep::Commit);
        txn.assert_released();
    }

    #[test]
    fn a_failed_rollback_is_nothing_in_place() {
        let txn = Txn::new("rollback");
        txn.old_bundle();
        let old = tree(&txn.dest());
        failing_mv(&txn, true);
        let run = txn.run();
        assert_eq!(run.result(), TxResult::NothingInPlace);
        assert!(!txn.dest().exists());
        let staged = txn.staged();
        assert_eq!(staged.len(), 1, "{staged:?}");
        let kept = txn.staging().join(&staged[0]).join("old");
        assert_eq!(tree(&kept), old, "the old bundle stays at its staging path");
        txn.assert_released();
    }

    #[test]
    fn a_failed_staging_directory_is_refused() {
        let txn = Txn::new("mktemp");
        txn.old_bundle();
        txn.stub(
            "mktemp",
            "[ \"$1\" = -d ] && exit 1\nexec /usr/bin/mktemp \"$@\"",
        );
        assert_refused(&txn, &txn.manifest, TxStep::Staging);
        txn.assert_released();
    }

    #[test]
    fn a_leftover_that_cannot_be_removed_is_refused() {
        let txn = Txn::new("leftover");
        txn.old_bundle();
        let old = tree(&txn.dest());
        txn.make_private();
        fs::create_dir(txn.staging().join("stage-leftover")).unwrap();
        txn.stub(
            "rm",
            "case \"$*\" in */driver-staging/stage-*) exit 1 ;; esac\nexec /bin/rm \"$@\"",
        );
        let run = txn.run();
        assert_eq!(run.result(), not_committed(TxStep::Staging));
        assert_eq!(tree(&txn.dest()), old, "the old bundle is unchanged");
        assert_eq!(txn.staged(), ["stage-leftover"]);
        txn.assert_released();
    }

    #[test]
    fn a_failed_ownership_change_on_a_staged_entry_is_refused() {
        let txn = Txn::new("metadata");
        txn.old_bundle();
        txn.stub(
            "chown",
            "case \"$2\" in */driver-staging/stage-*) exit 1 ;; esac\nexit 0",
        );
        assert_refused(&txn, &txn.manifest, TxStep::Metadata);
        txn.assert_released();
    }

    // ---- Restart ---------------------------------------------------------------------

    fn restart_calls(txn: &Txn) -> Vec<String> {
        txn.calls()
            .into_iter()
            .filter(|name| name == "killall" || name == "launchctl")
            .collect()
    }

    #[test]
    fn from_14_4_killall_comes_first() {
        let txn = Txn::new("killall");
        txn.stub("sw_vers", "echo 14.4");
        assert_eq!(txn.run().result(), committed(false, Cleanup::Done));
        assert_eq!(restart_calls(&txn), ["killall"]);
        assert!(txn.log().contains(&"killall coreaudiod".to_owned()));

        let txn = Txn::new("killall-fails");
        txn.stub("sw_vers", "echo 15.0.1");
        txn.fail("killall");
        assert_eq!(txn.run().result(), committed(false, Cleanup::Done));
        assert_eq!(restart_calls(&txn), ["killall", "launchctl"]);
        assert!(
            txn.log()
                .contains(&"launchctl kickstart -k system/com.apple.audio.coreaudiod".to_owned())
        );
    }

    #[test]
    fn before_14_4_launchctl_comes_first() {
        let txn = Txn::new("launchctl");
        txn.stub("sw_vers", "echo 14.3.1");
        assert_eq!(txn.run().result(), committed(false, Cleanup::Done));
        assert_eq!(restart_calls(&txn), ["launchctl"]);

        let txn = Txn::new("launchctl-fails");
        txn.stub("sw_vers", "echo 11.7");
        txn.fail("launchctl");
        assert_eq!(txn.run().result(), committed(false, Cleanup::Done));
        assert_eq!(restart_calls(&txn), ["launchctl", "killall"]);
    }

    #[test]
    fn an_unreadable_version_puts_launchctl_first() {
        for (tag, body) in [
            ("version-fails", "exit 1"),
            ("version-empty", "echo"),
            ("version-garbage", "echo abc"),
        ] {
            let txn = Txn::new(tag);
            txn.stub("sw_vers", body);
            assert_eq!(txn.run().result(), committed(false, Cleanup::Done), "{tag}");
            assert_eq!(restart_calls(&txn), ["launchctl"], "{tag}");
        }
        let txn = Txn::new("version-major");
        txn.stub("sw_vers", "echo 15");
        assert_eq!(txn.run().result(), committed(false, Cleanup::Done));
        assert_eq!(restart_calls(&txn), ["killall"]);
    }

    #[test]
    fn both_restart_commands_failing_is_a_failed_restart() {
        for version in ["15.1", "13.6"] {
            let txn = Txn::new("restart-failed");
            txn.stub("sw_vers", &format!("echo {version}"));
            txn.fail("killall");
            txn.fail("launchctl");
            assert_eq!(
                txn.run().result(),
                TxResult::Committed {
                    replaced: false,
                    pid: Some(PID),
                    restart: RestartRequest::BothFailed,
                    cleanup: Cleanup::Done,
                }
            );
            assert_eq!(restart_calls(&txn).len(), 2);
            txn.assert_installed();
        }
    }

    #[test]
    fn the_pid_is_sampled_after_the_commit() {
        let txn = Txn::new("pid-order");
        txn.old_bundle();
        txn.stub("mv", "exec /bin/mv \"$@\"");
        assert_eq!(txn.run().result(), committed(true, Cleanup::Done));
        let log = txn.log();
        let rename_in = log
            .iter()
            .rposition(|line| line.starts_with("mv ") && line.ends_with(&format!("/HAL/{BUNDLE}")))
            .unwrap();
        let pgrep = log
            .iter()
            .position(|line| line == "pgrep -x coreaudiod")
            .unwrap();
        let restart = log
            .iter()
            .position(|line| line.starts_with("killall"))
            .unwrap();
        assert!(rename_in < pgrep && pgrep < restart, "{log:?}");
    }

    #[test]
    fn no_single_pid_is_none() {
        for pgrep in ["exit 1", "echo 12\necho 34", "echo abc", "echo"] {
            let txn = Txn::new("no-pid");
            txn.stub("pgrep", pgrep);
            assert_eq!(
                txn.run().result(),
                TxResult::Committed {
                    replaced: false,
                    pid: None,
                    restart: RestartRequest::Requested,
                    cleanup: Cleanup::Done,
                },
                "{pgrep:?}"
            );
        }
    }

    // ---- Metadata ----------------------------------------------------------------------

    #[test]
    fn quarantine_is_carried_with_its_value_and_nothing_else_is() {
        let txn = Txn::new("quarantine");
        xattr_set(&txn.src, QUARANTINE, QUARANTINE_VALUE);
        xattr_set(&txn.src.join(EXECUTABLE), QUARANTINE, QUARANTINE_VALUE);
        xattr_set(&txn.src.join(RESOURCE), "com.example.other", "other");
        assert_eq!(txn.run().result(), committed(false, Cleanup::Done));
        let dest = txn.dest();
        assert_eq!(
            xattr_get(&dest, QUARANTINE).as_deref(),
            Some(QUARANTINE_VALUE)
        );
        assert_eq!(
            xattr_get(&dest.join(EXECUTABLE), QUARANTINE).as_deref(),
            Some(QUARANTINE_VALUE)
        );
        assert_eq!(xattr_get(&dest.join(RESOURCE), QUARANTINE), None);
        assert_eq!(xattr_get(&dest.join(RESOURCE), "com.example.other"), None);
        assert_eq!(xattr_get(&dest.join(PLIST), QUARANTINE), None);
    }

    #[test]
    fn no_quarantine_is_added_when_the_source_has_none() {
        let txn = Txn::new("no-quarantine");
        assert_eq!(txn.run().result(), committed(false, Cleanup::Done));
        for (rel, _) in tree(&txn.dest()) {
            assert_eq!(xattr_get(&txn.dest().join(&rel), QUARANTINE), None, "{rel}");
        }
    }

    #[test]
    fn the_installed_modes_are_755_644_and_755_for_the_executable() {
        let txn = Txn::new("modes");
        set_mode(&txn.src.join(RESOURCE), 0o600);
        set_mode(&txn.src.join(EXECUTABLE), 0o700);
        assert_eq!(txn.run().result(), committed(false, Cleanup::Done));
        for (rel, node) in tree(&txn.dest()) {
            match node {
                Node::Dir(mode) => assert_eq!(mode, 0o755, "{rel}"),
                Node::File(mode, _) if rel == EXECUTABLE => assert_eq!(mode, 0o755),
                Node::File(mode, _) => assert_eq!(mode, 0o644, "{rel}"),
                other => panic!("{rel}: {other:?}"),
            }
        }
        let chowned = txn
            .log()
            .iter()
            .filter(|line| line.starts_with("chown ") && !line.starts_with("chown 1:1 "))
            .count();
        // The private dir, the staging parent and every staged entry (the
        // HAL folder exists already).
        assert_eq!(chowned, 2 + tree(&txn.src).len());
    }

    // ---- Paths ---------------------------------------------------------------------------

    #[test]
    fn a_source_path_with_shell_characters_is_taken_as_it_is() {
        let txn = Txn::new("path");
        let odd = txn
            .base
            .join("a dir 'q\" $HOME `id` \n-x")
            .join("-dash.driver");
        fs::create_dir_all(odd.parent().unwrap()).unwrap();
        fs::rename(&txn.src, &odd).unwrap();
        let run = txn.run_as(&txn.euid(), &odd, &txn.manifest);
        assert_eq!(run.result(), committed(false, Cleanup::Done));
        assert_eq!(contents(&txn.dest()), contents(&odd));
    }
}

/// The elevation wrapper's tests. Real `osascript` runs only the shared
/// handlers with a non-privileged run handler (the production one with its
/// elevation clause removed) and a harmless receiver in place of the
/// transaction; the privileged script is only compiled.
#[cfg(test)]
mod wrapper_tests {
    use std::process::Command;

    use super::*;
    use crate::install::driver::{Outcome, parse_outcome};
    use crate::test_support::TempDir;

    /// The fixed start of every command `build_command` makes.
    const PREFIX: &str =
        "/usr/bin/env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C /bin/bash -p -c ";

    /// The clause the non-privileged run handler drops from the privileged
    /// one, and nothing else.
    const ELEVATION: &str = " with administrator privileges with prompt \"@DRIVER_PROMPT@\"";

    /// A receiver in place of the transaction: it prints `$#`, the shell's
    /// option flags, then `$0` and every argument in hex, one per line.
    const RECEIVER: &str = "printf '%s\\n' \"$#\" \"$-\"\n\
        for a in \"$0\" \"$@\"; do\n\
        printf '%s' \"$a\" | /usr/bin/od -An -v -tx1 | /usr/bin/tr -d ' \\n'\n\
        printf '\\n'\n\
        done\n";

    /// A source path with every character a shell or AppleScript could
    /// mangle.
    const SOURCE: &str = "-lead 'single' \"double\" $HOME `echo hi` \\back\nnext line é/Sound Babound.app/Contents/PlugIns/SoundBaboundMic.driver";

    const MANIFEST: &str = "sound-babound-mic-manifest 1\narch arm64\narch x86_64\ndir Contents\n\
        file Contents/Info.plist 12 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n";

    fn hex(text: &str) -> String {
        text.bytes().map(|b| format!("{b:02x}")).collect()
    }

    /// The production run handler without its elevation clause.
    fn unprivileged_run() -> String {
        assert_eq!(WRAPPER_RUN.matches(ELEVATION).count(), 1);
        let run = WRAPPER_RUN.replace(ELEVATION, "");
        assert!(
            run.lines()
                .filter(|line| !line.trim_start().starts_with("--"))
                .all(|line| !line.contains("administrator")),
            "{run}"
        );
        run
    }

    fn script(run: &str) -> String {
        format!("{WRAPPER_HANDLERS}\n{run}")
    }

    #[test]
    fn every_argument_arrives_unchanged_after_the_fixed_prefix() {
        let raw =
            run_osascript(&script(&unprivileged_run()), &[RECEIVER, SOURCE, MANIFEST]).unwrap();
        assert_eq!(raw.exit_code, Some(0), "{raw:?}");
        let mut lines = raw.stdout.lines();
        assert_eq!(lines.next(), Some("SBOSA1 ok"), "{raw:?}");
        assert_eq!(lines.next(), Some("3"), "{raw:?}");
        let flags = lines.next().unwrap();
        assert!(flags.contains('p'), "bash runs with -p: {flags}");
        let args: Vec<&str> = lines.take(4).collect();
        assert_eq!(
            args,
            [
                hex("sound-babound-driver-install"),
                hex("system"),
                hex(SOURCE),
                hex(MANIFEST),
            ],
            "{raw:?}"
        );
    }

    #[test]
    fn the_command_starts_with_the_fixed_prefix() {
        let raw = run_osascript(
            &script("on run argv\n\treturn build_command(argv)\nend run\n"),
            &["echo hi", SOURCE],
        )
        .unwrap();
        assert_eq!(raw.exit_code, Some(0), "{raw:?}");
        assert!(
            raw.stdout.starts_with(&format!(
                "{PREFIX}'echo hi' sound-babound-driver-install '-lead"
            )),
            "{raw:?}"
        );
    }

    #[test]
    fn a_failing_command_is_an_error_header_on_one_line() {
        let receiver = "printf 'partial\\n'; printf 'it broke\\nsecond line\\n' >&2; exit 3";
        let raw =
            run_osascript(&script(&unprivileged_run()), &[receiver, SOURCE, MANIFEST]).unwrap();
        assert_eq!(raw.exit_code, Some(0), "{raw:?}");
        assert_eq!(
            raw.stdout.trim_end(),
            "SBOSA1 error 3 it broke second line",
            "{raw:?}"
        );
        let (outcome, uids) = parse_outcome(&raw);
        assert_eq!(uids, None);
        let Outcome::Unknown(diagnostic) = outcome else {
            panic!("{outcome:?}");
        };
        let diagnostic = diagnostic.to_string();
        assert!(diagnostic.contains("error 3"), "{diagnostic}");
    }

    #[test]
    fn errors_are_classified_by_their_number() {
        let classify = script(
            "on run argv\n\treturn classify((item 1 of argv) as integer, item 2 of argv)\nend run\n",
        );
        for (code, header, outcome) in [
            ("-128", "SBOSA1 cancelled", Outcome::Cancelled),
            ("-60006", "SBOSA1 cancelled", Outcome::Cancelled),
            ("-60005", "SBOSA1 denied -60005", Outcome::Denied(-60005)),
            ("-60007", "SBOSA1 denied -60007", Outcome::Denied(-60007)),
        ] {
            let raw = run_osascript(&classify, &[code, "a message"]).unwrap();
            assert_eq!(raw.stdout.trim_end(), header, "{code}");
            assert_eq!(parse_outcome(&raw).0, outcome, "{code}");
        }
        let raw = run_osascript(&classify, &["-1743", "not\rallowed\r\nhere\nat all"]).unwrap();
        assert_eq!(
            raw.stdout.trim_end(),
            "SBOSA1 error -1743 not allowed here at all"
        );
        assert!(matches!(parse_outcome(&raw).0, Outcome::Unknown(_)));
    }

    #[test]
    fn a_wrong_argument_count_is_an_error_not_a_crash() {
        let raw = run_osascript(&script(&unprivileged_run()), &[RECEIVER]).unwrap();
        assert_eq!(raw.exit_code, Some(0), "{raw:?}");
        assert!(raw.stdout.starts_with("SBOSA1 error "), "{raw:?}");
    }

    #[test]
    fn the_privileged_handler_elevates_the_system_profile_with_the_prompt() {
        assert!(!WRAPPER_HANDLERS.contains("administrator"));
        assert!(!WRAPPER_HANDLERS.contains("on run"));
        assert!(
            WRAPPER_HANDLERS.contains(&format!("\"{PREFIX}\" & quoted form of (item 1 of argv)"))
        );
        assert!(WRAPPER_HANDLERS.contains("quoted form of (item i of argv)"));
        assert!(WRAPPER_RUN.contains("\"system\""));
        assert!(WRAPPER_RUN.contains("without altering line endings"));
        for lang in [Lang::En, Lang::Ru] {
            let full = privileged_script(lang);
            assert!(full.starts_with(WRAPPER_HANDLERS), "{lang:?}");
            let prompt = Text::DriverPrompt.render(lang);
            assert!(!prompt.contains(['"', '\\']), "{lang:?}: {prompt}");
            assert!(
                full.contains(&format!(
                    "with administrator privileges with prompt \"{prompt}\" without altering line endings"
                )),
                "{lang:?}"
            );
            assert!(!full.contains(PROMPT_PLACEHOLDER), "{lang:?}");
        }
        assert_ne!(privileged_script(Lang::En), privileged_script(Lang::Ru));
    }

    #[test]
    fn the_privileged_script_compiles() {
        // osacompile only compiles: nothing runs and nothing is elevated.
        for lang in [Lang::En, Lang::Ru] {
            let tmp = TempDir::new("wrapper-compile");
            let source = tmp.path().join("wrapper.applescript");
            std::fs::write(&source, privileged_script(lang)).unwrap();
            let output = Command::new("/usr/bin/osacompile")
                .arg("-o")
                .arg(tmp.path().join("wrapper.scpt"))
                .arg(&source)
                .output()
                .unwrap();
            assert!(output.status.success(), "{lang:?}: {output:?}");
        }
    }

    #[test]
    fn the_wrapper_text_is_ascii() {
        assert!(WRAPPER_HANDLERS.is_ascii());
        assert!(WRAPPER_RUN.is_ascii());
        assert!(Text::DriverPrompt.render(Lang::En).is_ascii());
        assert!(!Text::DriverPrompt.render(Lang::Ru).is_ascii());
    }

    #[test]
    fn the_russian_prompt_arrives_through_osascript_unchanged() {
        // A harmless non-privileged run handler returns the prompt, put in
        // by the production substitution; the script goes to osascript's
        // stdin as UTF-8, as the backend sends it.
        let run = with_prompt(
            "on run argv\n\treturn \"@DRIVER_PROMPT@\"\nend run\n",
            Lang::Ru,
        );
        let raw = run_osascript(&script(&run), &[]).unwrap();
        assert_eq!(raw.exit_code, Some(0), "{raw:?}");
        let prompt = Text::DriverPrompt.render(Lang::Ru);
        assert!(prompt.contains('«') && prompt.contains('»'), "{prompt}");
        assert_eq!(raw.stdout.trim_end_matches('\n'), prompt, "{raw:?}");
    }

    #[test]
    fn applescript_strings_escape_quotes_and_backslashes() {
        assert_eq!(applescript_string(r#"a "b" \c"#), r#"a \"b\" \\c"#);
    }

    #[test]
    fn bounded_reads_keep_the_start_and_drain_the_rest() {
        let data = vec![7u8; 100_000];
        let kept = read_bounded(&data[..], 10).unwrap();
        assert_eq!(kept, vec![7u8; 10]);
        assert_eq!(read_bounded(&b"short"[..], 10).unwrap(), b"short");
    }

    #[test]
    fn stdout_is_cut_to_the_bound() {
        let raw = run_osascript(
            "on run argv\n\treturn do shell script \"/usr/bin/head -c 100000 /dev/zero | /usr/bin/tr '\\\\000' x\"\nend run\n",
            &[],
        )
        .unwrap();
        assert_eq!(raw.exit_code, Some(0));
        assert_eq!(raw.stdout.len(), crate::install::driver::MAX_STDOUT);
    }
}

#[cfg(test)]
mod server_tests {
    use std::io;
    use std::process::{Command, Stdio};

    use super::*;

    fn kind(result: io::Result<Vec<u32>>) -> io::ErrorKind {
        result.expect_err("an error").kind()
    }

    #[test]
    fn pgrep_pids_are_read_one_per_line() {
        assert_eq!(parse_pgrep(Some(0), b"301\n").unwrap(), vec![301]);
        assert_eq!(
            parse_pgrep(Some(0), b"301\n412\n\n").unwrap(),
            vec![301, 412]
        );
        assert_eq!(parse_pgrep(Some(0), b" 77 \r\n").unwrap(), vec![77]);
    }

    #[test]
    fn pgrep_matching_nothing_is_no_pid() {
        assert_eq!(parse_pgrep(Some(1), b"").unwrap(), Vec::<u32>::new());
        assert_eq!(parse_pgrep(Some(1), b"\n").unwrap(), Vec::<u32>::new());
    }

    #[test]
    fn a_failed_pgrep_is_an_error() {
        for (code, stdout) in [
            (Some(2), &b""[..]),
            (Some(3), b"pgrep: fatal\n"),
            (None, b"301\n"),
            (Some(1), b"301\n"),
        ] {
            assert!(parse_pgrep(code, stdout).is_err(), "{code:?} {stdout:?}");
        }
    }

    #[test]
    fn a_garbled_pgrep_line_is_an_error() {
        for stdout in [
            &b"abc\n"[..],
            b"301 coreaudiod\n",
            b"-5\n",
            b"+5\n",
            b"0\n",
            b"99999999999\n",
            b"301\nx\n",
            b"\xff\n",
        ] {
            assert_eq!(
                kind(parse_pgrep(Some(0), stdout)),
                io::ErrorKind::InvalidData,
                "{stdout:?}"
            );
        }
    }

    #[test]
    fn pgrep_lists_a_running_process_by_its_exact_name() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let listed = pids_of("sleep");
        let _ = child.kill();
        let _ = child.wait();
        assert!(listed.unwrap().contains(&child.id()));
        // `-x`: a name that only a part of the process name matches lists
        // nothing.
        assert_eq!(pids_of("slee").unwrap(), Vec::<u32>::new());
    }

    #[test]
    fn this_process_and_launchd_are_alive() {
        assert!(!process_gone(std::process::id()));
        // launchd is root's: `kill` answers EPERM, which is alive.
        assert!(!process_gone(1));
    }

    #[test]
    fn a_reaped_child_is_gone() {
        let mut child = Command::new("/usr/bin/true").spawn().unwrap();
        child.wait().unwrap();
        assert!(process_gone(child.id()));
    }

    #[test]
    fn a_pid_that_names_no_single_process_is_gone() {
        assert!(process_gone(0));
        assert!(process_gone(u32::MAX));
        assert!(process_gone(u32::try_from(i32::MAX).unwrap() + 1));
    }
}
