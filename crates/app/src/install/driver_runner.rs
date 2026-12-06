//! The macOS driver install attempt, on its own thread.
//!
//! [`run_attempt`] starts a detached thread (`driver-install`, never
//! joined) that runs [`attempt`]: it checks the bundled driver against its
//! manifest once more (the startup check may be stale), refuses a source
//! path that is not UTF-8 (it goes to the elevated shell as text), asks the
//! [`DriverBackend`] once to run the privileged transaction (so one click is
//! one authorization request), reads the result through [`parse_outcome`]
//! and sends its [`DriverStep`], then [`DriverStep::Finished`]. Steps reach
//! the event loop as [`DriverEvent`]s.

use std::path::Path;

use super::driver::{DriverBackend, DriverPayload, parse_outcome};
use super::driver_flow::{Cleanup, DriverEvent, DriverStep};
use super::manifest::{Manifest, Mismatch};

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
        .spawn(move || attempt(backend.as_ref(), &payload, verify, attempt_number, &send))
        .map(drop)
}

/// One install attempt: verify, run the transaction once, send its step,
/// then [`DriverStep::Finished`].
pub fn attempt(
    backend: &dyn DriverBackend,
    payload: &DriverPayload,
    verify: impl FnOnce(&Path, &Manifest) -> Result<(), Mismatch>,
    attempt_number: u64,
    send: &dyn Fn(DriverEvent),
) {
    let step = run(backend, payload, verify);
    send(DriverEvent {
        attempt: attempt_number,
        step,
    });
    send(DriverEvent {
        attempt: attempt_number,
        step: DriverStep::Finished,
    });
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

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::io;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;
    use crate::install::driver::RawOutcome;
    use crate::install::driver_flow::RestartRequest;
    use crate::install::manifest::{MismatchKind, verify_tree};

    /// A fake backend: answers `run_elevated` with a canned result and
    /// records its calls.
    struct FakeBackend {
        answer: Box<dyn Fn() -> io::Result<RawOutcome> + Send + Sync>,
        calls: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl FakeBackend {
        fn answering(stdout: &str) -> FakeBackend {
            let stdout = stdout.to_owned();
            FakeBackend::with(move || Ok(RawOutcome::new(Some(0), stdout.as_bytes())))
        }

        fn with(answer: impl Fn() -> io::Result<RawOutcome> + Send + Sync + 'static) -> Self {
            FakeBackend {
                answer: Box::new(answer),
                calls: Arc::default(),
            }
        }

        fn calls(&self) -> Vec<(String, String)> {
            self.calls.lock().unwrap().clone()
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
            Ok(Vec::new())
        }

        fn process_gone(&self, _pid: u32) -> bool {
            true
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
        attempt(backend, payload, verify, 7, &|event| {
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
}
