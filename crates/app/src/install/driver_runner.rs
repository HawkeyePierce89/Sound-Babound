//! The macOS driver install attempt, on its own thread.
//!
//! [`run_attempt`] starts a detached thread (`driver-install`, never
//! joined) that runs [`attempt`]: it checks the bundled driver against its
//! manifest once more (the startup check may be stale), refuses a source
//! path that is not UTF-8 (it goes to the elevated shell as text), asks the
//! [`DriverBackend`] once to run the privileged transaction (so one click is
//! one authorization request), reads the result through [`parse_outcome`]
//! and sends its [`DriverStep`]. After a commit whose restart was requested
//! for a known server pid (whatever the cleanup), it then polls the audio
//! server every [`POLL_INTERVAL`] until it sees the old server replaced
//! ([`replaced`]; then it sends [`DriverStep::ServerReplaced`]) or
//! [`DEVICE_WAIT`] has passed since the result. [`DriverStep::Finished`] is
//! always the last step. Steps reach the event loop as [`DriverEvent`]s.

use std::path::Path;
use std::time::{Duration, Instant};

use super::driver::{DriverBackend, DriverPayload, parse_outcome, replaced};
use super::driver_flow::{Cleanup, DriverEvent, DriverStep, RestartRequest};
use super::flow::DEVICE_WAIT;
use super::manifest::{Manifest, Mismatch};

/// How often the runner checks the audio server after a commit.
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// The runner's time: the real clock and sleeps, or a fake in tests.
pub trait Pacer {
    fn now(&self) -> Instant;
    fn sleep(&self, duration: Duration);
}

/// Real time.
struct RealPacer;

impl Pacer for RealPacer {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Runs [`attempt`] on a new, detached thread named `driver-install`. An
/// error means the thread could not be started (the caller fails the
/// attempt).
pub fn run_attempt<V, F>(
    backend: Box<dyn DriverBackend>,
    payload: DriverPayload,
    verify: V,
    attempt_number: u64,
    send: F,
) -> std::io::Result<()>
where
    V: FnOnce(&Path, &Manifest) -> Result<(), Mismatch> + Send + 'static,
    F: Fn(DriverEvent) + Send + 'static,
{
    std::thread::Builder::new()
        .name("driver-install".to_owned())
        .spawn(move || {
            attempt(
                backend.as_ref(),
                &RealPacer,
                &payload,
                verify,
                attempt_number,
                &send,
            )
        })
        .map(drop)
}

/// One install attempt: verify, run the transaction once, send its step,
/// confirm the restart after a commit, then send [`DriverStep::Finished`].
pub fn attempt(
    backend: &dyn DriverBackend,
    pacer: &dyn Pacer,
    payload: &DriverPayload,
    verify: impl FnOnce(&Path, &Manifest) -> Result<(), Mismatch>,
    attempt_number: u64,
    send: &dyn Fn(DriverEvent),
) {
    let send_step = |step| {
        send(DriverEvent {
            attempt: attempt_number,
            step,
        })
    };
    let step = run(backend, payload, verify);
    let old_server = match step {
        DriverStep::Committed {
            pid: Some(pid),
            restart: RestartRequest::Requested,
            ..
        } => Some(pid),
        _ => None,
    };
    send_step(step);
    if let Some(old) = old_server
        && confirm_replacement(backend, pacer, old)
    {
        send_step(DriverStep::ServerReplaced);
    }
    send_step(DriverStep::Finished);
}

fn run(
    backend: &dyn DriverBackend,
    payload: &DriverPayload,
    verify: impl FnOnce(&Path, &Manifest) -> Result<(), Mismatch>,
) -> DriverStep {
    let manifest = match Manifest::parse(payload.manifest) {
        Ok(manifest) => manifest,
        Err(err) => {
            return DriverStep::Failed(format!(
                "the driver manifest of this build is broken: {err}"
            ));
        }
    };
    if let Err(mismatch) = verify(&payload.source, &manifest) {
        return DriverStep::Failed(format!(
            "the bundled driver no longer matches its manifest: {mismatch}"
        ));
    }
    let Some(source) = payload.source.to_str() else {
        return DriverStep::Failed(format!(
            "the app's path is not valid UTF-8: {}",
            payload.source.display()
        ));
    };
    tracing::info!("asking for authorization to install the Sound-Babound Mic driver");
    let raw = match backend.run_elevated(source, payload.manifest) {
        Ok(raw) => raw,
        Err(err) => return DriverStep::Failed(format!("cannot start the installer: {err}")),
    };
    let (outcome, uids) = parse_outcome(&raw);
    if let Some(uids) = uids {
        tracing::info!(
            ruid = uids.ruid,
            euid = uids.euid,
            "the driver install transaction ran"
        );
    }
    let step = outcome.step();
    if let DriverStep::Committed {
        cleanup: Cleanup::LeftOver,
        ..
    } = step
    {
        tracing::warn!(
            "the driver was installed, but its staging was left behind; the next install \
             removes it"
        );
    }
    step
}

/// Polls the audio server every [`POLL_INTERVAL`] until the server `old`
/// was replaced (true) or [`DEVICE_WAIT`] has passed (false). A listing that
/// fails counts as not confirmed for that poll.
fn confirm_replacement(backend: &dyn DriverBackend, pacer: &dyn Pacer, old: u32) -> bool {
    let deadline = pacer.now() + DEVICE_WAIT;
    loop {
        let now = pacer.now();
        if now >= deadline {
            tracing::info!(
                old,
                "the audio server's replacement was not confirmed in time"
            );
            return false;
        }
        if let Some(new) = replacement(backend, old) {
            tracing::info!(old, new, "the audio server was replaced");
            return true;
        }
        pacer.sleep(POLL_INTERVAL.min(deadline.saturating_duration_since(now)));
    }
}

/// One poll: the new server's pid if `old` was replaced.
fn replacement(backend: &dyn DriverBackend, old: u32) -> Option<u32> {
    let old_gone = backend.process_gone(old);
    if !old_gone {
        return None;
    }
    let pids = match backend.audio_server_pids() {
        Ok(pids) => pids,
        Err(err) => {
            tracing::debug!(%err, "cannot list the audio server");
            return None;
        }
    };
    let listed: Vec<(u32, bool)> = pids
        .iter()
        .map(|&pid| (pid, pid != old && !backend.process_gone(pid)))
        .collect();
    replaced(old, old_gone, &listed)
        .then(|| {
            listed
                .iter()
                .find(|(pid, _)| *pid != old)
                .map(|(pid, _)| *pid)
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::io;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::install::driver::RawOutcome;
    use crate::install::driver_flow::RestartRequest;
    use crate::install::manifest::{MismatchKind, verify_tree};

    /// The fake time, shared by [`FakePacer`] and the fake backend's
    /// timelines: how long the attempt has run.
    type Elapsed = Arc<Mutex<Duration>>;

    /// A fake backend: answers `run_elevated` with a canned result, and the
    /// audio server's listing and liveness from timelines over the fake
    /// time, and records its calls.
    struct FakeBackend {
        answer: Box<dyn Fn() -> io::Result<RawOutcome> + Send + Sync>,
        calls: Arc<Mutex<Vec<(String, String)>>>,
        elapsed: Elapsed,
        pids: Box<dyn Fn(Duration) -> io::Result<Vec<u32>> + Send + Sync>,
        gone: Box<dyn Fn(u32, Duration) -> bool + Send + Sync>,
        /// When each listing was asked for.
        listings: Arc<Mutex<Vec<Duration>>>,
    }

    impl FakeBackend {
        fn answering(stdout: &str) -> FakeBackend {
            let stdout = stdout.to_owned();
            FakeBackend::with(move || Ok(RawOutcome::new(Some(0), stdout.as_bytes())))
        }

        /// No server is ever listed, and every pid is gone.
        fn with(answer: impl Fn() -> io::Result<RawOutcome> + Send + Sync + 'static) -> Self {
            FakeBackend {
                answer: Box::new(answer),
                calls: Arc::default(),
                elapsed: Arc::default(),
                pids: Box::new(|_| Ok(Vec::new())),
                gone: Box::new(|_, _| true),
                listings: Arc::default(),
            }
        }

        /// A commit of server 301 whose restart was requested, with these
        /// timelines.
        fn restarting(
            pids: impl Fn(Duration) -> io::Result<Vec<u32>> + Send + Sync + 'static,
            gone: impl Fn(u32, Duration) -> bool + Send + Sync + 'static,
        ) -> Self {
            FakeBackend {
                pids: Box::new(pids),
                gone: Box::new(gone),
                ..FakeBackend::answering(&ok(
                    "SBTX1 committed replaced=no pid=301 restart=requested cleanup=ok",
                ))
            }
        }

        fn calls(&self) -> Vec<(String, String)> {
            self.calls.lock().unwrap().clone()
        }

        fn listings(&self) -> Vec<Duration> {
            self.listings.lock().unwrap().clone()
        }

        fn now(&self) -> Duration {
            *self.elapsed.lock().unwrap()
        }
    }

    impl DriverBackend for FakeBackend {
        fn run_elevated(&self, source: &str, manifest: &str) -> io::Result<RawOutcome> {
            self.calls
                .lock()
                .unwrap()
                .push((source.to_owned(), manifest.to_owned()));
            (self.answer)()
        }

        fn audio_server_pids(&self) -> io::Result<Vec<u32>> {
            let now = self.now();
            self.listings.lock().unwrap().push(now);
            (self.pids)(now)
        }

        fn process_gone(&self, pid: u32) -> bool {
            (self.gone)(pid, self.now())
        }
    }

    /// A fake clock over the shared [`Elapsed`]: `sleep` advances it.
    struct FakePacer {
        start: Instant,
        elapsed: Elapsed,
    }

    impl Pacer for FakePacer {
        fn now(&self) -> Instant {
            self.start + *self.elapsed.lock().unwrap()
        }

        fn sleep(&self, duration: Duration) {
            *self.elapsed.lock().unwrap() += duration;
        }
    }

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/driver-fixture")
    }

    fn payload() -> DriverPayload {
        DriverPayload {
            source: fixture().join("Fixture.driver"),
            manifest: Box::leak(
                fs::read_to_string(fixture().join("manifest.txt"))
                    .unwrap()
                    .into_boxed_str(),
            ),
        }
    }

    /// Runs one attempt (number 7) and returns the steps it sent.
    fn steps(
        backend: &FakeBackend,
        payload: &DriverPayload,
        verify: impl FnOnce(&Path, &Manifest) -> Result<(), Mismatch>,
    ) -> Vec<DriverStep> {
        let sent = RefCell::new(Vec::new());
        let pacer = FakePacer {
            start: Instant::now(),
            elapsed: Arc::clone(&backend.elapsed),
        };
        attempt(backend, &pacer, payload, verify, 7, &|event| {
            assert_eq!(event.attempt, 7);
            sent.borrow_mut().push(event.step);
        });
        sent.into_inner()
    }

    fn ok(result: &str) -> String {
        format!("SBOSA1 ok\nSBUID1 ruid=501 euid=0\n{result}\n")
    }

    #[test]
    fn a_payload_that_no_longer_matches_calls_no_backend() {
        let backend = FakeBackend::answering(&ok("SBTX1 busy"));
        let sent = steps(&backend, &payload(), |_, _| {
            Err(Mismatch {
                path: "Contents/MacOS/Fixture".into(),
                kind: MismatchKind::Digest,
            })
        });
        assert!(
            matches!(&sent[..], [DriverStep::Failed(reason), DriverStep::Finished]
                if reason.contains("no longer matches") && reason.contains("Contents/MacOS/Fixture")),
            "{sent:?}"
        );
        assert!(backend.calls().is_empty());
    }

    #[test]
    fn a_broken_manifest_calls_no_backend() {
        let backend = FakeBackend::answering(&ok("SBTX1 busy"));
        let broken = DriverPayload {
            manifest: "nonsense\n",
            ..payload()
        };
        let sent = steps(&backend, &broken, |_, _| panic!("not verified"));
        assert!(matches!(sent[0], DriverStep::Failed(_)), "{sent:?}");
        assert!(backend.calls().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_source_path_that_is_not_utf8_calls_no_backend() {
        use std::os::unix::ffi::OsStrExt;
        let backend = FakeBackend::answering(&ok("SBTX1 busy"));
        let odd = DriverPayload {
            source: PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/\xff/x.driver")),
            ..payload()
        };
        let sent = steps(&backend, &odd, |_, _| Ok(()));
        assert!(
            matches!(&sent[..], [DriverStep::Failed(reason), DriverStep::Finished]
                if reason.contains("UTF-8")),
            "{sent:?}"
        );
        assert!(backend.calls().is_empty());
    }

    #[test]
    fn the_fixture_payload_verifies_and_is_passed_to_the_backend_once() {
        let backend = FakeBackend::answering(&ok("SBTX1 busy"));
        let payload = payload();
        let sent = steps(&backend, &payload, verify_tree);
        assert_eq!(sent, vec![DriverStep::Busy, DriverStep::Finished]);
        assert_eq!(
            backend.calls(),
            vec![(
                payload.source.to_str().unwrap().to_owned(),
                payload.manifest.to_owned()
            )]
        );
    }

    #[test]
    fn each_result_is_sent_then_finished() {
        let cases: Vec<(String, DriverStep)> = vec![
            ("SBOSA1 cancelled\n".into(), DriverStep::Cancelled),
            ("SBOSA1 denied -60005\n".into(), DriverStep::Denied),
            (
                ok("SBTX1 not-committed privileges"),
                DriverStep::NoPrivileges,
            ),
            (
                ok("SBTX1 not-committed signature"),
                DriverStep::NotCommitted("signature".into()),
            ),
            (ok("SBTX1 nothing-in-place"), DriverStep::NothingInPlace),
            (
                ok("SBTX1 committed replaced=no pid=301 restart=requested cleanup=ok"),
                DriverStep::Committed {
                    pid: Some(301),
                    restart: RestartRequest::Requested,
                    cleanup: Cleanup::Done,
                },
            ),
            (
                ok("SBTX1 committed replaced=yes pid=301 restart=requested cleanup=failed"),
                DriverStep::Committed {
                    pid: Some(301),
                    restart: RestartRequest::Requested,
                    cleanup: Cleanup::LeftOver,
                },
            ),
        ];
        for (stdout, expected) in cases {
            let backend = FakeBackend::answering(&stdout);
            let sent = steps(&backend, &payload(), |_, _| Ok(()));
            assert_eq!(sent, vec![expected, DriverStep::Finished], "{stdout:?}");
            assert_eq!(backend.calls().len(), 1);
        }
    }

    #[test]
    fn an_unreadable_result_is_unknown() {
        for raw in [
            RawOutcome::new(Some(0), b"SBOSA1 ok\nSBUID1 ruid=501 euid=0\n"),
            RawOutcome::new(Some(1), b""),
            RawOutcome::new(Some(0), b"garbage"),
        ] {
            let backend = FakeBackend::with(move || Ok(raw.clone()));
            let sent = steps(&backend, &payload(), |_, _| Ok(()));
            assert!(
                matches!(&sent[..], [DriverStep::Unknown(_), DriverStep::Finished]),
                "{sent:?}"
            );
        }
    }

    #[test]
    fn a_backend_that_cannot_start_fails_the_attempt() {
        let backend = FakeBackend::with(|| Err(io::Error::other("no osascript")));
        let sent = steps(&backend, &payload(), |_, _| Ok(()));
        assert!(
            matches!(&sent[..], [DriverStep::Failed(reason), DriverStep::Finished]
                if reason.contains("no osascript")),
            "{sent:?}"
        );
        assert_eq!(backend.calls().len(), 1);
    }

    #[test]
    fn the_attempt_runs_on_its_own_thread() {
        let (tx, rx) = mpsc::channel();
        let backend = FakeBackend::answering(&ok("SBTX1 busy"));
        let calls = Arc::clone(&backend.calls);
        run_attempt(Box::new(backend), payload(), verify_tree, 3, move |event| {
            let name = std::thread::current().name().map(str::to_owned);
            tx.send((event, name)).unwrap();
        })
        .unwrap();
        let mut events = Vec::new();
        for _ in 0..2 {
            events.push(rx.recv_timeout(Duration::from_secs(10)).unwrap());
        }
        assert_eq!(
            events,
            vec![
                (
                    DriverEvent {
                        attempt: 3,
                        step: DriverStep::Busy
                    },
                    Some("driver-install".to_owned())
                ),
                (
                    DriverEvent {
                        attempt: 3,
                        step: DriverStep::Finished
                    },
                    Some("driver-install".to_owned())
                ),
            ]
        );
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    fn secs(seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds)
    }

    fn committed(cleanup: Cleanup) -> DriverStep {
        DriverStep::Committed {
            pid: Some(301),
            restart: RestartRequest::Requested,
            cleanup,
        }
    }

    #[test]
    fn a_server_replaced_after_a_gap_with_none_is_confirmed() {
        // The old server exits at 1 s; none runs until launchd starts the
        // new one at 3 s.
        let backend = FakeBackend::restarting(
            |now| {
                Ok(if now < secs(1.0) {
                    vec![301]
                } else if now < secs(3.0) {
                    vec![]
                } else {
                    vec![412]
                })
            },
            |pid, now| match pid {
                301 => now >= secs(1.0),
                412 => now < secs(3.0),
                _ => true,
            },
        );
        let sent = steps(&backend, &payload(), |_, _| Ok(()));
        assert_eq!(
            sent,
            vec![
                committed(Cleanup::Done),
                DriverStep::ServerReplaced,
                DriverStep::Finished
            ]
        );
        // Confirmed at the first poll from 3 s on, every 250 ms.
        assert_eq!(backend.now(), secs(3.0));
        let listings = backend.listings();
        assert_eq!(listings.first(), Some(&secs(1.0)));
        assert!(
            listings
                .windows(2)
                .all(|pair| pair[1] - pair[0] == POLL_INTERVAL),
            "{listings:?}"
        );
    }

    #[test]
    fn a_commit_that_left_staging_behind_is_confirmed_too() {
        let backend = FakeBackend {
            answer: Box::new(|| {
                Ok(RawOutcome::new(
                    Some(0),
                    ok("SBTX1 committed replaced=yes pid=301 restart=requested cleanup=failed")
                        .as_bytes(),
                ))
            }),
            ..FakeBackend::restarting(|_| Ok(vec![412]), |pid, _| pid == 301)
        };
        let sent = steps(&backend, &payload(), |_, _| Ok(()));
        assert_eq!(
            sent,
            vec![
                committed(Cleanup::LeftOver),
                DriverStep::ServerReplaced,
                DriverStep::Finished
            ]
        );
        assert_eq!(backend.now(), Duration::ZERO);
    }

    /// Asserts that the attempt sent no replacement and polled until the
    /// deadline, then finished.
    fn unconfirmed(backend: &FakeBackend) {
        let sent = steps(backend, &payload(), |_, _| Ok(()));
        assert_eq!(sent, vec![committed(Cleanup::Done), DriverStep::Finished]);
        assert_eq!(backend.now(), DEVICE_WAIT);
    }

    #[test]
    fn the_same_pid_back_is_not_confirmed() {
        // Gone for a moment, then listed and alive again under its pid.
        let backend = FakeBackend::restarting(
            |now| Ok(if now < secs(2.0) { vec![] } else { vec![301] }),
            |pid, now| pid != 301 || (secs(1.0)..secs(2.0)).contains(&now),
        );
        unconfirmed(&backend);
        assert!(!backend.listings().is_empty());
    }

    #[test]
    fn an_old_server_that_never_exits_is_not_confirmed() {
        let backend = FakeBackend::restarting(|_| Ok(vec![301, 412]), |_, _| false);
        unconfirmed(&backend);
        // The listing is only asked for once the old server is gone.
        assert!(backend.listings().is_empty());
    }

    #[test]
    fn several_servers_are_not_confirmed() {
        let backend =
            FakeBackend::restarting(|_| Ok(vec![412, 413]), |pid, _| !matches!(pid, 412 | 413));
        unconfirmed(&backend);
    }

    #[test]
    fn a_listed_server_that_is_already_gone_is_not_confirmed() {
        let backend = FakeBackend::restarting(|_| Ok(vec![412]), |_, _| true);
        unconfirmed(&backend);
    }

    #[test]
    fn failing_listings_until_the_deadline_are_not_confirmed() {
        let backend = FakeBackend::restarting(
            |_| Err(io::Error::new(io::ErrorKind::TimedOut, "pgrep timed out")),
            |pid, _| pid == 301,
        );
        unconfirmed(&backend);
        let listings = backend.listings();
        // One listing per poll, from the result to the deadline.
        let polls = (DEVICE_WAIT.as_millis() / POLL_INTERVAL.as_millis()) as usize;
        assert_eq!(listings.len(), polls);
        assert!(listings.iter().all(|at| *at < DEVICE_WAIT));
    }

    #[test]
    fn nothing_is_polled_without_a_pid_or_after_a_failed_restart() {
        for result in [
            "SBTX1 committed replaced=no pid=none restart=requested cleanup=ok",
            "SBTX1 committed replaced=no pid=301 restart=failed cleanup=ok",
            "SBTX1 busy",
        ] {
            let mut backend = FakeBackend::answering(&ok(result));
            backend.pids = Box::new(|_| panic!("listed"));
            backend.gone = Box::new(|_, _| panic!("checked"));
            let sent = steps(&backend, &payload(), |_, _| Ok(()));
            assert_eq!(sent.len(), 2, "{result}: {sent:?}");
            assert_eq!(sent.last(), Some(&DriverStep::Finished), "{result}");
            assert!(!sent.contains(&DriverStep::ServerReplaced), "{result}");
            assert_eq!(backend.now(), Duration::ZERO, "{result}");
        }
    }
}
