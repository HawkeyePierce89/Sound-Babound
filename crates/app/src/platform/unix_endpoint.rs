//! The single-instance endpoint on Unix: a socket file next to the lock
//! file, in a directory only the user can enter.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use crate::instance::{IO_TIMEOUT, Listener, Transport};

/// Connects to and binds the socket at `path`.
pub struct UnixTransport {
    path: PathBuf,
}

impl UnixTransport {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

/// Sets [`IO_TIMEOUT`] on every read and write.
fn with_timeouts(stream: UnixStream) -> io::Result<UnixStream> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(stream)
}

impl Transport for UnixTransport {
    type Stream = UnixStream;
    type Listener = UnixEndpointListener;

    fn remove_stale(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    fn bind(&self) -> io::Result<UnixEndpointListener> {
        let listener = UnixListener::bind(&self.path)
            .map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", self.path.display())))?;
        Ok(UnixEndpointListener {
            listener,
            path: self.path.clone(),
        })
    }

    fn connect(&self) -> io::Result<UnixStream> {
        with_timeouts(UnixStream::connect(&self.path)?)
    }
}

/// The owner's bound socket.
pub struct UnixEndpointListener {
    listener: UnixListener,
    path: PathBuf,
}

impl Listener for UnixEndpointListener {
    type Stream = UnixStream;

    fn accept(&mut self) -> io::Result<UnixStream> {
        let (stream, _) = self.listener.accept()?;
        with_timeouts(stream)
    }

    /// Connects once, which ends a blocked `accept`.
    fn waker(&self) -> Box<dyn Fn() + Send> {
        let path = self.path.clone();
        Box::new(move || {
            let _ = UnixStream::connect(&path);
        })
    }

    /// Removes the socket file. Only the lock holder calls it, so the file
    /// is this process's.
    fn cleanup(&self) -> Box<dyn FnOnce() + Send> {
        let path = self.path.clone();
        Box::new(move || {
            let _ = fs::remove_file(&path);
        })
    }
}

/// Why an existing directory is refused, or `None`: it must be a real
/// directory (not a symlink) owned by `user`. Pure.
fn private_dir_problem(is_dir: bool, owner: u32, user: u32) -> Option<&'static str> {
    if !is_dir {
        Some("is not a directory")
    } else if owner != user {
        Some("is owned by another user")
    } else {
        None
    }
}

/// Makes sure `dir` exists and only the user can enter it: its parents are
/// created as usual, the directory itself with mode 0700; an existing one
/// must be the user's own (a wider mode is narrowed to 0700), otherwise it
/// is refused, since whoever owns it could replace the socket.
pub fn private_dir(dir: &Path) -> io::Result<()> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    match DirBuilder::new().mode(0o700).create(dir) {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
        _ => {}
    }
    let meta = fs::symlink_metadata(dir)?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let user = unsafe { libc::geteuid() };
    if let Some(problem) = private_dir_problem(meta.file_type().is_dir(), meta.uid(), user) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} {problem}", dir.display()),
        ));
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier, mpsc};
    use std::time::Duration;

    use super::*;
    use crate::instance::{Election, FileLock, Instance, InstanceLock, SystemClock, elect};
    use crate::test_support::TempDir;

    #[test]
    fn a_private_dir_is_created_with_mode_0700() {
        let temp = TempDir::new("inst-dir");
        let dir = temp.path().join("a").join("sound-babound");
        private_dir(&dir).unwrap();
        let meta = fs::metadata(&dir).unwrap();
        assert!(meta.is_dir());
        assert_eq!(meta.mode() & 0o777, 0o700);
        // An existing one of the user's own is kept, and narrowed.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        private_dir(&dir).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
    }

    #[test]
    fn a_dir_that_is_not_the_users_own_is_refused() {
        assert_eq!(private_dir_problem(true, 501, 501), None);
        assert_eq!(
            private_dir_problem(true, 0, 501),
            Some("is owned by another user")
        );
        assert_eq!(
            private_dir_problem(false, 501, 501),
            Some("is not a directory")
        );
        // A symlink to a directory counts as not a directory.
        let temp = TempDir::new("inst-link");
        let target = temp.path().join("target");
        fs::create_dir(&target).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let err = private_dir(&link).unwrap_err();
        assert!(err.to_string().contains("is not a directory"), "{err}");
        // The root directory belongs to root.
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            let err = private_dir(Path::new("/")).unwrap_err();
            assert!(err.to_string().contains("another user"), "{err}");
        }
    }

    struct Endpoint {
        _temp: TempDir,
        lock: PathBuf,
        socket: PathBuf,
    }

    fn endpoint(tag: &str) -> Endpoint {
        let temp = TempDir::new(tag);
        let lock = temp.path().join("i.lock");
        let socket = temp.path().join("i.sock");
        Endpoint {
            _temp: temp,
            lock,
            socket,
        }
    }

    fn run_election(
        endpoint: &Endpoint,
        deadline: Duration,
        token: Option<&str>,
    ) -> anyhow::Result<Election<fs::File, UnixEndpointListener>> {
        elect(
            &mut FileLock::new(endpoint.lock.clone()),
            &UnixTransport::new(endpoint.socket.clone()),
            &SystemClock,
            deadline,
            token,
        )
    }

    fn serve(
        election: Election<fs::File, UnixEndpointListener>,
    ) -> (Instance<fs::File>, mpsc::Receiver<Option<String>>) {
        let Election::Owner { guard, listener } = election else {
            panic!("expected to own the instance");
        };
        let (shown_tx, shown) = mpsc::channel();
        let instance = Instance::serve(guard, listener, std::process::id(), move |token| {
            shown_tx.send(token).is_ok()
        })
        .unwrap();
        (instance, shown)
    }

    #[test]
    fn a_second_launch_reaches_the_owner_over_a_real_socket() {
        let endpoint = endpoint("inst-rt");
        let (instance, shown) =
            serve(run_election(&endpoint, Duration::from_secs(5), None).unwrap());
        assert!(endpoint.socket.exists());

        let second = run_election(&endpoint, Duration::from_secs(5), Some("tok")).unwrap();
        assert!(matches!(second, Election::Delivered));
        assert_eq!(
            shown.recv_timeout(Duration::from_secs(5)).unwrap(),
            Some("tok".to_string())
        );

        // Shutdown removes the socket, then releases the lock.
        instance.finish();
        assert!(!endpoint.socket.exists());
        let again = run_election(&endpoint, Duration::from_secs(5), None).unwrap();
        assert!(matches!(again, Election::Owner { .. }));
    }

    #[test]
    fn a_launch_during_a_quit_becomes_the_next_owner() {
        let endpoint = endpoint("inst-quit");
        let (instance, shown) =
            serve(run_election(&endpoint, Duration::from_secs(5), None).unwrap());
        instance.begin_shutdown();

        let lock = endpoint.lock.clone();
        let socket = endpoint.socket.clone();
        let launch = std::thread::spawn(move || {
            let election = elect(
                &mut FileLock::new(lock),
                &UnixTransport::new(socket),
                &SystemClock,
                Duration::from_secs(10),
                None,
            )
            .unwrap();
            matches!(election, Election::Owner { .. })
        });
        // The launch is told QUITTING meanwhile and keeps retrying.
        std::thread::sleep(Duration::from_millis(200));
        instance.finish();
        assert!(
            launch.join().unwrap(),
            "the launch did not become the owner"
        );
        assert!(shown.try_recv().is_err());
    }

    #[test]
    fn a_stale_socket_file_is_taken_over() {
        let endpoint = endpoint("inst-stale");
        // A crashed owner's socket: the file stays, nobody listens. (Not
        // checked by connecting: a concurrent test's fork can hold the
        // dropped listener's descriptor for a moment.)
        drop(UnixListener::bind(&endpoint.socket).unwrap());
        assert!(endpoint.socket.exists());

        let (instance, _shown) =
            serve(run_election(&endpoint, Duration::from_secs(5), None).unwrap());
        let second = run_election(&endpoint, Duration::from_secs(5), None).unwrap();
        assert!(matches!(second, Election::Delivered));
        instance.finish();
    }

    #[test]
    fn two_threads_racing_on_a_real_lock_file_give_one_owner() {
        for round in 0..5 {
            let endpoint = endpoint(&format!("inst-race{round}"));
            let barrier = Arc::new(Barrier::new(2));
            let launches: Vec<_> = (0..2)
                .map(|_| {
                    let barrier = Arc::clone(&barrier);
                    let lock = endpoint.lock.clone();
                    let socket = endpoint.socket.clone();
                    std::thread::spawn(move || {
                        barrier.wait();
                        let election = elect(
                            &mut FileLock::new(lock),
                            &UnixTransport::new(socket),
                            &SystemClock,
                            Duration::from_secs(10),
                            None,
                        )
                        .unwrap();
                        match election {
                            Election::Owner { guard, listener } => {
                                Some(Instance::serve(guard, listener, 1, |_| true).unwrap())
                            }
                            Election::Delivered => None,
                        }
                    })
                })
                .collect();
            let owners: Vec<_> = launches
                .into_iter()
                .filter_map(|launch| launch.join().unwrap())
                .collect();
            assert_eq!(owners.len(), 1);
        }
    }

    #[test]
    fn the_lock_file_admits_one_holder() {
        let endpoint = endpoint("inst-lock");
        let mut first = FileLock::new(endpoint.lock.clone());
        let mut second = FileLock::new(endpoint.lock.clone());
        let held = first.try_lock().unwrap();
        assert!(held.is_some());
        assert!(second.try_lock().unwrap().is_none());
        assert!(second.describe().contains("i.lock"));
    }
}
