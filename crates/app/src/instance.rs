//! Single instance: the process started with no arguments either becomes
//! the owner or asks the running owner to show itself and exits.
//!
//! The election ([`elect`]) is pure over three injected parts: an
//! [`InstanceLock`] (an exclusive OS file lock in production), a
//! [`Transport`] (a Unix socket or a Windows named pipe) and a [`Clock`].
//! Whoever takes the lock owns the app: it removes a stale endpoint, binds a
//! new one and serves show requests on a listener thread ([`Instance`]).
//! A launch that finds the lock held connects and sends `SHOW`; until the
//! owner answers `OK` (it may still be starting, or quitting and about to
//! release the lock) it retries every [`RETRY_INTERVAL`] until a deadline.
//!
//! The protocol is one line each way, version-tagged ([`Message`]): the
//! owner greets with `HELLO 1 <pid>`, the client sends `SHOW <token|->`,
//! and the owner replies `OK` or `QUITTING`. Every read and write has an
//! [`IO_TIMEOUT`].

use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::platform;

/// The protocol version the owner announces in `HELLO`.
pub const PROTOCOL_VERSION: u32 = 1;

/// How long a launch keeps trying to reach the owner. It covers an owner's
/// bounded shutdown (3 s for the engine plus 10 s for the device worker), so
/// a launch during a quit becomes the next owner instead of failing.
pub const ELECTION_DEADLINE: Duration = Duration::from_secs(20);

/// The pause between two election attempts.
pub const RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// The timeout of every read and write on an instance connection.
pub const IO_TIMEOUT: Duration = Duration::from_secs(1);

/// The longest line either side accepts, newline included.
const MAX_LINE: usize = 1024;

/// The longest activation token sent; a longer one is dropped.
const MAX_TOKEN: usize = 512;

/// How long [`Instance::finish`] waits for the listener thread.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// The pause after a failed accept, so a broken listener does not spin.
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_millis(100);

/// One protocol line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// The owner's greeting: its protocol version and process id.
    Hello { version: u32, pid: u32 },
    /// The client's request, with the launch's activation token, if any.
    Show { token: Option<String> },
    /// The owner forwarded the request.
    Ok,
    /// The owner is shutting down; try again.
    Quitting,
}

/// A line that is not a [`Message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecError(pub String);

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unexpected instance message {:?}", self.0)
    }
}

/// Whether `token` can travel as one `SHOW` word: non-empty, not `-`, at
/// most [`MAX_TOKEN`] bytes of printable ASCII without spaces.
fn is_valid_token(token: &str) -> bool {
    !token.is_empty()
        && token != "-"
        && token.len() <= MAX_TOKEN
        && token.bytes().all(|byte| byte.is_ascii_graphic())
}

impl Message {
    /// The message as one line, newline included. A token that cannot
    /// travel as one word is sent as `-` (none).
    pub fn encode(&self) -> String {
        match self {
            Message::Hello { version, pid } => format!("HELLO {version} {pid}\n"),
            Message::Show { token } => {
                let token = token.as_deref().filter(|token| is_valid_token(token));
                format!("SHOW {}\n", token.unwrap_or("-"))
            }
            Message::Ok => "OK\n".to_string(),
            Message::Quitting => "QUITTING\n".to_string(),
        }
    }

    /// Parses one line, with or without its newline.
    pub fn decode(line: &str) -> Result<Message, CodecError> {
        let text = line.strip_suffix('\n').unwrap_or(line);
        let error = || CodecError(text.to_string());
        let mut words = text.split(' ');
        let verb = words.next().unwrap_or_default();
        let args: Vec<&str> = words.collect();
        match (verb, args.as_slice()) {
            ("HELLO", [version, pid]) => Ok(Message::Hello {
                version: version.parse().map_err(|_| error())?,
                pid: pid.parse().map_err(|_| error())?,
            }),
            ("SHOW", ["-"]) => Ok(Message::Show { token: None }),
            ("SHOW", [token]) if is_valid_token(token) => Ok(Message::Show {
                token: Some((*token).to_string()),
            }),
            ("OK", []) => Ok(Message::Ok),
            ("QUITTING", []) => Ok(Message::Quitting),
            _ => Err(error()),
        }
    }
}

/// The owner's answer to a show request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Delivered: this launch is done.
    Ok,
    /// The owner is quitting: retry, and maybe become the owner.
    Quitting,
}

/// Why one show attempt failed.
#[derive(Debug)]
pub enum ExchangeError {
    /// Connecting, reading or writing failed (no endpoint, refused, timed out).
    Io(io::Error),
    /// The other side sent something unexpected.
    Protocol(CodecError),
    /// The owner speaks another protocol version.
    Incompatible { version: u32 },
}

impl fmt::Display for ExchangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExchangeError::Io(err) => write!(f, "{err}"),
            ExchangeError::Protocol(err) => write!(f, "{err}"),
            ExchangeError::Incompatible { version } => write!(
                f,
                "the running instance speaks protocol {version}, this one {PROTOCOL_VERSION}"
            ),
        }
    }
}

impl From<io::Error> for ExchangeError {
    fn from(err: io::Error) -> Self {
        ExchangeError::Io(err)
    }
}

impl From<CodecError> for ExchangeError {
    fn from(err: CodecError) -> Self {
        ExchangeError::Protocol(err)
    }
}

/// Reads one line of at most [`MAX_LINE`] bytes, byte by byte so nothing
/// past the newline is consumed. The stream's timeouts bound the wait.
fn read_line(stream: &mut impl Read) -> Result<Message, ExchangeError> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if stream.read(&mut byte)? == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() >= MAX_LINE {
            return Err(CodecError(String::from_utf8_lossy(&line).into_owned()).into());
        }
    }
    let text = String::from_utf8(line)
        .map_err(|err| CodecError(String::from_utf8_lossy(err.as_bytes()).into_owned()))?;
    Ok(Message::decode(&text)?)
}

fn write_message(stream: &mut impl Write, message: &Message) -> io::Result<()> {
    stream.write_all(message.encode().as_bytes())?;
    stream.flush()
}

/// The client's side of one connection: read the greeting, let `approve`
/// vet the owner's pid (Windows checks its session and lets it take the
/// foreground), send `SHOW`, read the reply.
pub fn request_show<S: Read + Write>(
    stream: &mut S,
    token: Option<&str>,
    approve: impl FnOnce(&S, u32) -> io::Result<()>,
) -> Result<Reply, ExchangeError> {
    let pid = match read_line(stream)? {
        Message::Hello { version, pid } if version == PROTOCOL_VERSION => pid,
        Message::Hello { version, .. } => return Err(ExchangeError::Incompatible { version }),
        other => return Err(CodecError(other.encode().trim_end().to_string()).into()),
    };
    approve(stream, pid)?;
    let show = Message::Show {
        token: token.map(str::to_string),
    };
    write_message(stream, &show)?;
    match read_line(stream)? {
        Message::Ok => Ok(Reply::Ok),
        Message::Quitting => Ok(Reply::Quitting),
        other => Err(CodecError(other.encode().trim_end().to_string()).into()),
    }
}

/// Whether the owner still takes show requests, and where it sends them.
struct Gate<F> {
    quitting: bool,
    forward: F,
}

/// The owner's side of one connection: greet, read `SHOW`, forward it
/// unless shutdown has started (or the forward fails, which means the loop
/// is gone), and reply. The gate's lock is held across the check and the
/// forward, so once [`Instance::begin_shutdown`] returns no request is
/// forwarded. After the reply it waits (bounded by the read timeout) for the
/// client to close, so the reply is read before the connection goes away.
fn serve_one<S: Read + Write, F: FnMut(Option<String>) -> bool>(
    stream: &mut S,
    pid: u32,
    gate: &Mutex<Gate<F>>,
) -> Result<Reply, ExchangeError> {
    let hello = Message::Hello {
        version: PROTOCOL_VERSION,
        pid,
    };
    write_message(stream, &hello)?;
    let token = match read_line(stream)? {
        Message::Show { token } => token,
        other => return Err(CodecError(other.encode().trim_end().to_string()).into()),
    };
    let reply = match gate.lock() {
        Ok(mut gate) => {
            if !gate.quitting && (gate.forward)(token) {
                Reply::Ok
            } else {
                Reply::Quitting
            }
        }
        Err(_) => Reply::Quitting,
    };
    let message = match reply {
        Reply::Ok => Message::Ok,
        Reply::Quitting => Message::Quitting,
    };
    write_message(stream, &message)?;
    let _ = stream.read(&mut [0u8; 1]);
    Ok(reply)
}

/// The election lock: whoever holds it is the owner.
pub trait InstanceLock {
    /// Held for as long as this process owns the app.
    type Guard;
    /// `Ok(None)` when another process holds the lock.
    fn try_lock(&mut self) -> Result<Option<Self::Guard>>;
    /// Names the lock in errors.
    fn describe(&self) -> String;
}

/// The endpoint a client reaches the owner through.
pub trait Transport {
    type Stream: Read + Write;
    type Listener: Listener;
    /// Removes an endpoint a crashed owner left behind. Called only with the
    /// lock held, so no live owner uses it.
    fn remove_stale(&self) -> io::Result<()>;
    /// Creates the owner's endpoint.
    fn bind(&self) -> io::Result<Self::Listener>;
    /// Connects to the owner, with [`IO_TIMEOUT`] on every read and write.
    fn connect(&self) -> io::Result<Self::Stream>;
    /// Vets the owner whose greeting named `pid`, before `SHOW` is sent.
    fn approve(&self, _stream: &Self::Stream, _pid: u32) -> io::Result<()> {
        Ok(())
    }
}

/// The owner's bound endpoint, moved to the listener thread.
pub trait Listener: Send + 'static {
    type Stream: Read + Write;
    /// Waits for the next client; the stream has [`IO_TIMEOUT`] set.
    fn accept(&mut self) -> io::Result<Self::Stream>;
    /// Unblocks a pending [`accept`](Listener::accept) from another thread.
    fn waker(&self) -> Box<dyn Fn() + Send>;
    /// Removes the endpoint, once the listener thread has stopped.
    fn cleanup(&self) -> Box<dyn FnOnce() + Send>;
}

/// Time, injected so the election's retries and deadline are testable.
pub trait Clock {
    fn now(&self) -> Instant;
    fn sleep(&self, duration: Duration);
}

/// The real clock.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// The outcome of [`elect`].
pub enum Election<G, L> {
    /// This process owns the app: keep the guard, serve the listener.
    Owner { guard: G, listener: L },
    /// The running owner took the show request; this launch exits.
    Delivered,
}

/// Elects the owner, retrying every [`RETRY_INTERVAL`] until `deadline`.
///
/// Taking the lock makes this process the owner: it removes any stale
/// endpoint, then binds. With the lock contended it connects and sends
/// `SHOW` with `token`: `OK` means delivered; `QUITTING`, no endpoint, a
/// refusal or a timeout mean retry, since the owner may still be starting,
/// or quitting and about to release the lock. An owner speaking another
/// protocol version ends the election at once. At the deadline it fails,
/// naming the lock.
pub fn elect<K: InstanceLock, T: Transport, C: Clock>(
    lock: &mut K,
    transport: &T,
    clock: &C,
    deadline: Duration,
    token: Option<&str>,
) -> Result<Election<K::Guard, T::Listener>> {
    let start = clock.now();
    loop {
        if let Some(guard) = lock.try_lock()? {
            transport
                .remove_stale()
                .context("could not remove the stale instance endpoint")?;
            let listener = transport
                .bind()
                .context("could not create the instance endpoint")?;
            return Ok(Election::Owner { guard, listener });
        }
        let last = match show_once(transport, token) {
            Ok(Reply::Ok) => return Ok(Election::Delivered),
            Ok(Reply::Quitting) => "the running instance is quitting".to_string(),
            Err(err @ ExchangeError::Incompatible { .. }) => {
                bail!("another Sound-Babound instance is running, but {err}")
            }
            Err(err) => err.to_string(),
        };
        tracing::debug!("instance election: {last}; retrying");
        if clock.now().saturating_duration_since(start) >= deadline {
            bail!(
                "another Sound-Babound instance holds {} but did not take the show request within {deadline:?} (last: {last})",
                lock.describe()
            );
        }
        clock.sleep(RETRY_INTERVAL);
    }
}

fn show_once<T: Transport>(transport: &T, token: Option<&str>) -> Result<Reply, ExchangeError> {
    let mut stream = transport.connect()?;
    request_show(&mut stream, token, |stream, pid| {
        transport.approve(stream, pid)
    })
}

/// The election lock in production: an exclusive OS lock on a file, held
/// until its handle is dropped (or the process ends, so a crash never keeps
/// it). The file is never removed.
pub struct FileLock {
    path: PathBuf,
}

impl FileLock {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl InstanceLock for FileLock {
    type Guard = File;

    fn try_lock(&mut self) -> Result<Option<File>> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&self.path)
            .with_context(|| format!("could not open the lock file {}", self.path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(err)) => {
                Err(err).with_context(|| format!("could not lock {}", self.path.display()))
            }
        }
    }

    fn describe(&self) -> String {
        format!("the lock {}", self.path.display())
    }
}

/// The platform's listener type.
pub type PlatformListener = <platform::InstanceTransport as Transport>::Listener;

/// Runs the election on this user's and desktop session's endpoint, with
/// the real clock and [`ELECTION_DEADLINE`].
pub fn elect_here(token: Option<&str>) -> Result<Election<File, PlatformListener>> {
    let (lock_path, transport) = platform::instance_endpoint()?;
    let mut lock = FileLock::new(lock_path);
    elect(
        &mut lock,
        &transport,
        &SystemClock,
        ELECTION_DEADLINE,
        token,
    )
}

/// The running owner: the lock guard and the listener thread serving show
/// requests.
///
/// [`begin_shutdown`](Instance::begin_shutdown) makes the listener reply
/// `QUITTING`; [`finish`](Instance::finish) (or dropping it) stops the
/// thread, removes the endpoint and releases the lock last.
pub struct Instance<G> {
    gate: Arc<dyn QuitGate>,
    stop: Arc<AtomicBool>,
    wake: Box<dyn Fn() + Send>,
    stopped: mpsc::Receiver<()>,
    cleanup: Option<Box<dyn FnOnce() + Send>>,
    guard: Option<G>,
}

/// Turns the gate's quitting flag on, whatever its forward type.
trait QuitGate: Send + Sync {
    fn quit(&self);
}

impl<F: Send> QuitGate for Mutex<Gate<F>> {
    fn quit(&self) {
        match self.lock() {
            Ok(mut gate) => gate.quitting = true,
            Err(poisoned) => poisoned.into_inner().quitting = true,
        }
    }
}

impl<G> Instance<G> {
    /// Starts the listener thread. Each `SHOW` is handed to `forward` (with
    /// its token), which returns false once the event loop is gone; the
    /// greeting names `pid`.
    pub fn serve<L: Listener>(
        guard: G,
        mut listener: L,
        pid: u32,
        forward: impl FnMut(Option<String>) -> bool + Send + 'static,
    ) -> Result<Self> {
        let gate = Arc::new(Mutex::new(Gate {
            quitting: false,
            forward,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let wake = listener.waker();
        let cleanup = listener.cleanup();
        let (stopped_tx, stopped) = mpsc::channel();
        let thread_gate = Arc::clone(&gate);
        let thread_stop = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("instance-listener".to_string())
            .spawn(move || {
                let mut failing = false;
                loop {
                    let accepted = listener.accept();
                    if thread_stop.load(Ordering::Acquire) {
                        break;
                    }
                    match accepted {
                        Ok(mut stream) => {
                            failing = false;
                            match serve_one(&mut stream, pid, &thread_gate) {
                                Ok(reply) => tracing::debug!(?reply, "show request answered"),
                                Err(err) => tracing::debug!("instance request failed: {err}"),
                            }
                        }
                        Err(err) => {
                            if failing {
                                tracing::debug!("instance listener: {err}");
                            } else {
                                tracing::warn!("instance listener: {err}");
                            }
                            failing = true;
                            std::thread::sleep(ACCEPT_ERROR_PAUSE);
                        }
                    }
                }
                drop(listener);
                let _ = stopped_tx.send(());
            })
            .context("could not start the instance listener")?;
        Ok(Self {
            gate,
            stop,
            wake,
            stopped,
            cleanup: Some(cleanup),
            guard: Some(guard),
        })
    }

    /// From now on, show requests get `QUITTING`, so a launch retries and
    /// becomes the next owner once the lock is released.
    pub fn begin_shutdown(&self) {
        self.gate.quit();
    }

    /// Stops the listener thread (waiting at most [`STOP_TIMEOUT`]), removes
    /// the endpoint, then releases the lock.
    pub fn finish(mut self) {
        self.stop_now();
    }

    fn stop_now(&mut self) {
        let Some(guard) = self.guard.take() else {
            return;
        };
        self.begin_shutdown();
        self.stop.store(true, Ordering::Release);
        (self.wake)();
        if let Err(mpsc::RecvTimeoutError::Timeout) = self.stopped.recv_timeout(STOP_TIMEOUT) {
            tracing::warn!("the instance listener did not stop in time; leaving it");
        }
        if let Some(cleanup) = self.cleanup.take() {
            cleanup();
        }
        drop(guard);
    }
}

impl<G> Drop for Instance<G> {
    fn drop(&mut self) {
        self.stop_now();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Barrier;

    use super::*;

    #[test]
    fn the_codec_round_trips_every_message() {
        for message in [
            Message::Hello {
                version: 1,
                pid: 4242,
            },
            Message::Show { token: None },
            Message::Show {
                token: Some("abc_123-XYZ".to_string()),
            },
            Message::Ok,
            Message::Quitting,
        ] {
            let line = message.encode();
            assert!(line.ends_with('\n'), "{line:?}");
            assert_eq!(line.matches('\n').count(), 1, "{line:?}");
            assert_eq!(Message::decode(&line), Ok(message.clone()));
        }
        assert_eq!(
            Message::Hello { version: 1, pid: 7 }.encode(),
            "HELLO 1 7\n"
        );
        assert_eq!(Message::Show { token: None }.encode(), "SHOW -\n");
        assert_eq!(Message::Ok.encode(), "OK\n");
        assert_eq!(Message::Quitting.encode(), "QUITTING\n");
    }

    #[test]
    fn a_token_that_is_not_one_word_is_sent_as_none() {
        for token in [
            "",
            "-",
            "two words",
            "line\nbreak",
            "ünïcode",
            &"x".repeat(513),
        ] {
            let show = Message::Show {
                token: Some(token.to_string()),
            };
            assert_eq!(show.encode(), "SHOW -\n", "{token:?}");
        }
        let long = "x".repeat(512);
        let show = Message::Show {
            token: Some(long.clone()),
        };
        assert_eq!(
            Message::decode(&show.encode()),
            Ok(Message::Show { token: Some(long) })
        );
    }

    #[test]
    fn the_codec_refuses_unknown_lines() {
        for line in [
            "",
            "HELLO",
            "HELLO 1",
            "HELLO one 2",
            "HELLO 1 2 3",
            "SHOW",
            "SHOW a b",
            "OK now",
            "ok",
            "BYE",
        ] {
            assert_eq!(
                Message::decode(line),
                Err(CodecError(line.to_string())),
                "{line:?}"
            );
        }
    }

    /// An in-memory connection: reads come from `input`, writes go to
    /// `output`.
    struct Duplex {
        input: VecDeque<u8>,
        output: Vec<u8>,
    }

    impl Duplex {
        fn new(input: &str) -> Self {
            Self {
                input: input.bytes().collect(),
                output: Vec::new(),
            }
        }

        fn written(&self) -> &str {
            std::str::from_utf8(&self.output).unwrap()
        }
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn the_client_reads_hello_then_sends_show() {
        let mut stream = Duplex::new("HELLO 1 99\nOK\n");
        let mut approved = None;
        let reply = request_show(&mut stream, Some("tok"), |_, pid| {
            approved = Some(pid);
            Ok(())
        })
        .unwrap();
        assert_eq!(reply, Reply::Ok);
        assert_eq!(approved, Some(99));
        assert_eq!(stream.written(), "SHOW tok\n");

        let mut stream = Duplex::new("HELLO 1 99\nQUITTING\n");
        let reply = request_show(&mut stream, None, |_, _| Ok(())).unwrap();
        assert_eq!(reply, Reply::Quitting);
        assert_eq!(stream.written(), "SHOW -\n");
    }

    #[test]
    fn the_client_stops_at_a_refused_owner_or_a_bad_line() {
        // A refused owner gets no SHOW.
        let mut stream = Duplex::new("HELLO 1 99\nOK\n");
        let err = request_show(&mut stream, None, |_, _| {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .unwrap_err();
        assert!(matches!(err, ExchangeError::Io(_)), "{err}");
        assert_eq!(stream.written(), "");

        let mut stream = Duplex::new("HELLO 2 99\n");
        let err = request_show(&mut stream, None, |_, _| Ok(())).unwrap_err();
        assert!(matches!(err, ExchangeError::Incompatible { version: 2 }));

        let mut stream = Duplex::new("OK\n");
        let err = request_show(&mut stream, None, |_, _| Ok(())).unwrap_err();
        assert!(matches!(err, ExchangeError::Protocol(_)), "{err}");

        // A connection that closes mid-line.
        let mut stream = Duplex::new("HELLO 1 9");
        let err = request_show(&mut stream, None, |_, _| Ok(())).unwrap_err();
        assert!(matches!(err, ExchangeError::Io(_)), "{err}");

        // A line that never ends is cut off.
        let mut stream = Duplex::new(&"x".repeat(MAX_LINE * 2));
        let err = request_show(&mut stream, None, |_, _| Ok(())).unwrap_err();
        assert!(matches!(err, ExchangeError::Protocol(_)), "{err}");
    }

    /// The tokens a test gate forwarded.
    type Seen = Arc<Mutex<Vec<Option<String>>>>;

    type TestGate = Mutex<Gate<Box<dyn FnMut(Option<String>) -> bool + Send>>>;

    fn make_gate(quitting: bool, accept: bool) -> (TestGate, Seen) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let forward: Box<dyn FnMut(Option<String>) -> bool + Send> = Box::new(move |token| {
            log.lock().unwrap().push(token);
            accept
        });
        (Mutex::new(Gate { quitting, forward }), seen)
    }

    #[test]
    fn the_owner_forwards_show_and_replies_ok() {
        let (gate, seen) = make_gate(false, true);
        let mut stream = Duplex::new("SHOW tok\n");
        assert_eq!(serve_one(&mut stream, 7, &gate).unwrap(), Reply::Ok);
        assert_eq!(stream.written(), "HELLO 1 7\nOK\n");
        assert_eq!(*seen.lock().unwrap(), [Some("tok".to_string())]);
    }

    #[test]
    fn a_quitting_owner_replies_quitting_without_forwarding() {
        let (gate, seen) = make_gate(true, true);
        let mut stream = Duplex::new("SHOW -\n");
        assert_eq!(serve_one(&mut stream, 7, &gate).unwrap(), Reply::Quitting);
        assert_eq!(stream.written(), "HELLO 1 7\nQUITTING\n");
        assert!(seen.lock().unwrap().is_empty());

        // A forward that fails (the loop is gone) also means quitting.
        let (gate, seen) = make_gate(false, false);
        let mut stream = Duplex::new("SHOW -\n");
        assert_eq!(serve_one(&mut stream, 7, &gate).unwrap(), Reply::Quitting);
        assert_eq!(*seen.lock().unwrap(), [None]);
    }

    #[test]
    fn the_owner_refuses_anything_but_show() {
        let (gate, seen) = make_gate(false, true);
        let mut stream = Duplex::new("OK\n");
        assert!(matches!(
            serve_one(&mut stream, 7, &gate),
            Err(ExchangeError::Protocol(_))
        ));
        assert_eq!(stream.written(), "HELLO 1 7\n");
        assert!(seen.lock().unwrap().is_empty());
    }

    /// The fake endpoint's state.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Endpoint {
        Missing,
        /// A socket file a crashed owner left: connecting is refused.
        Stale,
        Live {
            quitting: bool,
        },
    }

    /// The other processes and the fake time.
    struct World {
        now: Duration,
        lock_held: bool,
        endpoint: Endpoint,
        /// When another owner, still starting, binds its endpoint.
        bind_at: Option<Duration>,
        /// When a quitting owner removes its endpoint and releases the lock.
        release_at: Option<Duration>,
        hello_version: u32,
        removed_stale: usize,
        binds: usize,
        shows: Vec<Option<String>>,
    }

    impl World {
        fn new() -> Arc<Mutex<World>> {
            Arc::new(Mutex::new(World {
                now: Duration::ZERO,
                lock_held: false,
                endpoint: Endpoint::Missing,
                bind_at: None,
                release_at: None,
                hello_version: PROTOCOL_VERSION,
                removed_stale: 0,
                binds: 0,
                shows: Vec::new(),
            }))
        }

        /// Applies what the other processes did by now.
        fn advance(&mut self) {
            if self.bind_at.is_some_and(|at| self.now >= at) {
                self.bind_at = None;
                self.endpoint = Endpoint::Live { quitting: false };
            }
            if self.release_at.is_some_and(|at| self.now >= at) {
                self.release_at = None;
                self.endpoint = Endpoint::Missing;
                self.lock_held = false;
            }
        }
    }

    type Shared = Arc<Mutex<World>>;

    struct FakeLock(Shared);

    struct FakeGuard(Shared);

    impl Drop for FakeGuard {
        fn drop(&mut self) {
            self.0.lock().unwrap().lock_held = false;
        }
    }

    impl InstanceLock for FakeLock {
        type Guard = FakeGuard;

        fn try_lock(&mut self) -> Result<Option<FakeGuard>> {
            let mut world = self.0.lock().unwrap();
            world.advance();
            if world.lock_held {
                return Ok(None);
            }
            world.lock_held = true;
            Ok(Some(FakeGuard(Arc::clone(&self.0))))
        }

        fn describe(&self) -> String {
            "the fake lock".to_string()
        }
    }

    /// A connection to the fake owner, which answers with the real codec.
    struct FakeStream {
        world: Shared,
        input: VecDeque<u8>,
        sent: Vec<u8>,
    }

    impl Read for FakeStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for FakeStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.sent.extend_from_slice(buf);
            if self.sent.ends_with(b"\n") {
                let line = String::from_utf8(std::mem::take(&mut self.sent)).unwrap();
                let Ok(Message::Show { token }) = Message::decode(&line) else {
                    panic!("unexpected client line {line:?}");
                };
                let mut world = self.world.lock().unwrap();
                let reply = match world.endpoint {
                    Endpoint::Live { quitting: false } => {
                        world.shows.push(token);
                        Message::Ok
                    }
                    _ => Message::Quitting,
                };
                self.input.extend(reply.encode().bytes());
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct FakeTransport(Shared);

    struct FakeListener;

    impl Listener for FakeListener {
        type Stream = Duplex;

        fn accept(&mut self) -> io::Result<Duplex> {
            unreachable!("the election never accepts")
        }

        fn waker(&self) -> Box<dyn Fn() + Send> {
            Box::new(|| {})
        }

        fn cleanup(&self) -> Box<dyn FnOnce() + Send> {
            Box::new(|| {})
        }
    }

    impl Transport for FakeTransport {
        type Stream = FakeStream;
        type Listener = FakeListener;

        fn remove_stale(&self) -> io::Result<()> {
            let mut world = self.0.lock().unwrap();
            if world.endpoint == Endpoint::Stale {
                world.endpoint = Endpoint::Missing;
                world.removed_stale += 1;
            }
            Ok(())
        }

        fn bind(&self) -> io::Result<FakeListener> {
            let mut world = self.0.lock().unwrap();
            if world.endpoint != Endpoint::Missing {
                return Err(io::ErrorKind::AddrInUse.into());
            }
            world.endpoint = Endpoint::Live { quitting: false };
            world.binds += 1;
            Ok(FakeListener)
        }

        fn connect(&self) -> io::Result<FakeStream> {
            let mut world = self.0.lock().unwrap();
            world.advance();
            match world.endpoint {
                Endpoint::Missing => Err(io::ErrorKind::NotFound.into()),
                Endpoint::Stale => Err(io::ErrorKind::ConnectionRefused.into()),
                Endpoint::Live { .. } => {
                    let hello = Message::Hello {
                        version: world.hello_version,
                        pid: 1,
                    };
                    Ok(FakeStream {
                        world: Arc::clone(&self.0),
                        input: hello.encode().bytes().collect(),
                        sent: Vec::new(),
                    })
                }
            }
        }
    }

    /// Fake time: sleeping advances the world's clock.
    struct FakeClock {
        world: Shared,
        start: Instant,
    }

    impl FakeClock {
        fn new(world: &Shared) -> Self {
            Self {
                world: Arc::clone(world),
                start: Instant::now(),
            }
        }
    }

    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            self.start + self.world.lock().unwrap().now
        }

        fn sleep(&self, duration: Duration) {
            self.world.lock().unwrap().now += duration;
        }
    }

    fn run_election(
        world: &Shared,
        token: Option<&str>,
    ) -> Result<Election<FakeGuard, FakeListener>> {
        elect(
            &mut FakeLock(Arc::clone(world)),
            &FakeTransport(Arc::clone(world)),
            &FakeClock::new(world),
            ELECTION_DEADLINE,
            token,
        )
    }

    #[test]
    fn a_free_lock_makes_the_owner() {
        let world = World::new();
        let election = run_election(&world, None).unwrap();
        assert!(matches!(election, Election::Owner { .. }));
        let w = world.lock().unwrap();
        assert!(w.lock_held);
        assert_eq!(w.endpoint, Endpoint::Live { quitting: false });
        assert_eq!(w.binds, 1);
        assert_eq!(w.now, Duration::ZERO);
    }

    #[test]
    fn a_running_owner_gets_the_show_request() {
        let world = World::new();
        {
            let mut w = world.lock().unwrap();
            w.lock_held = true;
            w.endpoint = Endpoint::Live { quitting: false };
        }
        let election = run_election(&world, Some("tok")).unwrap();
        assert!(matches!(election, Election::Delivered));
        let w = world.lock().unwrap();
        assert_eq!(w.shows, [Some("tok".to_string())]);
        assert_eq!(w.binds, 0);
    }

    #[test]
    fn an_owner_that_is_still_starting_is_delivered() {
        let world = World::new();
        {
            let mut w = world.lock().unwrap();
            w.lock_held = true;
            w.bind_at = Some(Duration::from_millis(200));
        }
        let election = run_election(&world, None).unwrap();
        assert!(matches!(election, Election::Delivered));
        let w = world.lock().unwrap();
        assert_eq!(w.shows, [None]);
        assert!(w.now >= Duration::from_millis(200), "{:?}", w.now);
        assert!(w.now < Duration::from_millis(300), "{:?}", w.now);
    }

    #[test]
    fn a_stale_socket_without_a_lock_is_taken_over() {
        let world = World::new();
        world.lock().unwrap().endpoint = Endpoint::Stale;
        let election = run_election(&world, None).unwrap();
        assert!(matches!(election, Election::Owner { .. }));
        let w = world.lock().unwrap();
        assert_eq!(w.removed_stale, 1);
        assert_eq!(w.binds, 1);
        assert_eq!(w.endpoint, Endpoint::Live { quitting: false });
    }

    #[test]
    fn a_quitting_owner_makes_the_second_launch_the_owner() {
        let world = World::new();
        {
            let mut w = world.lock().unwrap();
            w.lock_held = true;
            w.endpoint = Endpoint::Live { quitting: true };
            w.release_at = Some(Duration::from_millis(300));
        }
        let election = run_election(&world, Some("tok")).unwrap();
        assert!(matches!(election, Election::Owner { .. }));
        let w = world.lock().unwrap();
        assert!(w.shows.is_empty());
        assert_eq!(w.binds, 1);
        assert!(w.now >= Duration::from_millis(300), "{:?}", w.now);
    }

    #[test]
    fn an_owner_that_never_answers_fails_at_the_deadline() {
        let world = World::new();
        world.lock().unwrap().lock_held = true;
        let err = run_election(&world, None).err().unwrap();
        let text = format!("{err:#}");
        assert!(text.contains("the fake lock"), "{text}");
        assert!(text.contains("20s"), "{text}");
        let now = world.lock().unwrap().now;
        assert!(now >= ELECTION_DEADLINE, "{now:?}");
        assert!(now < ELECTION_DEADLINE + RETRY_INTERVAL * 2, "{now:?}");
    }

    #[test]
    fn an_owner_with_another_protocol_ends_the_election_at_once() {
        let world = World::new();
        {
            let mut w = world.lock().unwrap();
            w.lock_held = true;
            w.endpoint = Endpoint::Live { quitting: false };
            w.hello_version = 2;
        }
        let err = run_election(&world, None).err().unwrap();
        assert!(format!("{err:#}").contains("protocol 2"), "{err:#}");
        assert_eq!(world.lock().unwrap().now, Duration::ZERO);
    }

    #[test]
    fn two_simultaneous_first_launches_give_exactly_one_owner() {
        for _ in 0..20 {
            let world = World::new();
            let barrier = Arc::new(Barrier::new(2));
            let launches: Vec<_> = (0..2)
                .map(|_| {
                    let world = Arc::clone(&world);
                    let barrier = Arc::clone(&barrier);
                    std::thread::spawn(move || {
                        barrier.wait();
                        let election = elect(
                            &mut FakeLock(Arc::clone(&world)),
                            &FakeTransport(Arc::clone(&world)),
                            &SystemClock,
                            Duration::from_secs(5),
                            None,
                        )
                        .unwrap();
                        match election {
                            // Keep the lock: the owner stays running.
                            Election::Owner { guard, .. } => {
                                std::mem::forget(guard);
                                true
                            }
                            Election::Delivered => false,
                        }
                    })
                })
                .collect();
            let owners = launches
                .into_iter()
                .map(|launch| launch.join().unwrap())
                .filter(|&owner| owner)
                .count();
            assert_eq!(owners, 1);
            let w = world.lock().unwrap();
            assert_eq!(w.binds, 1);
            assert_eq!(w.shows.len(), 1);
        }
    }

    /// A listener fed connections through a channel; the waker sends an
    /// empty one.
    struct ChannelListener {
        incoming: mpsc::Receiver<Duplex>,
        sender: mpsc::Sender<Duplex>,
        log: Arc<Mutex<Vec<&'static str>>>,
    }

    impl Listener for ChannelListener {
        type Stream = Duplex;

        fn accept(&mut self) -> io::Result<Duplex> {
            self.incoming
                .recv()
                .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
        }

        fn waker(&self) -> Box<dyn Fn() + Send> {
            let sender = self.sender.clone();
            Box::new(move || {
                let _ = sender.send(Duplex::new(""));
            })
        }

        fn cleanup(&self) -> Box<dyn FnOnce() + Send> {
            let log = Arc::clone(&self.log);
            Box::new(move || log.lock().unwrap().push("endpoint removed"))
        }
    }

    struct LoggingGuard(Arc<Mutex<Vec<&'static str>>>);

    impl Drop for LoggingGuard {
        fn drop(&mut self) {
            self.0.lock().unwrap().push("lock released");
        }
    }

    #[test]
    fn the_listener_forwards_until_shutdown_then_removes_the_endpoint_before_the_lock() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let (sender, incoming) = mpsc::channel();
        let listener = ChannelListener {
            incoming,
            sender: sender.clone(),
            log: Arc::clone(&log),
        };
        let (shown_tx, shown) = mpsc::channel();
        let instance = Instance::serve(LoggingGuard(Arc::clone(&log)), listener, 5, move |token| {
            shown_tx.send(token).is_ok()
        })
        .unwrap();

        // A Duplex is moved into the thread, so the reply is checked through
        // what was forwarded.
        sender.send(Duplex::new("SHOW abc\n")).unwrap();
        let token = shown.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(token, Some("abc".to_string()));

        instance.begin_shutdown();
        sender.send(Duplex::new("SHOW later\n")).unwrap();
        assert!(log.lock().unwrap().is_empty());
        instance.finish();
        assert_eq!(*log.lock().unwrap(), ["endpoint removed", "lock released"]);
        // Nothing was forwarded after the shutdown began.
        assert!(shown.try_recv().is_err());
    }

    #[test]
    fn dropping_the_instance_also_stops_it_once() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let (sender, incoming) = mpsc::channel();
        let listener = ChannelListener {
            incoming,
            sender,
            log: Arc::clone(&log),
        };
        let instance =
            Instance::serve(LoggingGuard(Arc::clone(&log)), listener, 5, |_| true).unwrap();
        drop(instance);
        assert_eq!(*log.lock().unwrap(), ["endpoint removed", "lock released"]);
    }
}
