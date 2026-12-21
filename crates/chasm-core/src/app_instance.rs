//! One app per channel: the app holds [`LOCK`] and listens on [`SOCKET`]
//! in the channel's runtime directory, and a second launch or `chasm open`
//! asks it to show its window there instead of starting another, or to
//! open links.
//!
//! A connection carries one request and its answer, each a line:
//!
//! - `show`, answered `shown` before the window shows;
//! - `open <n>`, then `n` lines, each a link with `\`, a new line and a
//!   carriage return escaped as `\\`, `\n` and `\r`, answered `queued` once the
//!   app holds them in its queue, `full` if its queue has no room, or
//!   `refused <why>` for a request it can't read. An app of a build before
//!   links closes the connection without an answer.
//!
//! Every line is bounded, so a request can't make the app read without end.

use std::fs::{File, TryLockError};
use std::io::{self, BufRead, BufReader, Read as _, Write as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::channel::ChannelPaths;
use crate::ipc::{IpcListener, IpcStream};

/// The app's socket, inside the channel's runtime directory.
pub const SOCKET: &str = "app.sock";
/// Held by the app for as long as it owns [`SOCKET`], so only one app
/// binds it, or removes one left by an app that ended.
pub const LOCK: &str = "app.lock";

const SHOW: &str = "show";
const SHOWN: &str = "shown";
const OPEN: &str = "open";
const QUEUED: &str = "queued";
const FULL: &str = "full";
const REFUSED: &str = "refused";
/// The most links one request carries.
pub const MAX_BATCH: usize = 64;
/// The longest line of a request, a link's escaped included, in bytes.
const MAX_LINE: usize = 64 * 1024;
/// The most a whole request may be, in bytes.
const MAX_REQUEST: usize = 512 * 1024;
/// How long a client waits on an app that accepted it.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a launch waits for the app holding [`LOCK`] to listen.
const LISTEN_TIMEOUT: Duration = Duration::from_secs(10);

fn socket(paths: &ChannelPaths) -> io::Result<PathBuf> {
    paths.socket_path(SOCKET).map_err(io::Error::other)
}

fn connect(paths: &ChannelPaths) -> Option<IpcStream> {
    IpcStream::connect(socket(paths).ok()?).ok()
}

/// Whether the channel's app is running and listening.
pub fn running(paths: &ChannelPaths) -> bool {
    connect(paths).is_some()
}

/// What a launch asks of the channel's app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Show the window and come to the front.
    Show,
    /// Open these links, in order: at most [`MAX_BATCH`].
    Open(Vec<String>),
}

/// What the app did with a request it read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    /// Taken: shown, or the links queued.
    Taken,
    /// The app's queue has no room for the links.
    Full,
}

/// Asks the channel's running app to show its window and come to the
/// front. `Ok(false)` if no app is listening.
pub fn show_running(paths: &ChannelPaths) -> io::Result<bool> {
    ask_running(paths, &Request::Show)
}

/// Asks the channel's running app to do `request`. `Ok(false)` if no app
/// is listening. A request the app read is never sent again: an app that
/// took it, refused it, had no room for it or didn't answer is `Ok(true)`
/// or an error.
pub fn ask_running(paths: &ChannelPaths, request: &Request) -> io::Result<bool> {
    let Some(stream) = connect(paths) else {
        return Ok(false);
    };
    ask(stream, request).map(|()| true)
}

fn ask(mut stream: IpcStream, request: &Request) -> io::Result<()> {
    stream.set_read_timeout(Some(ANSWER_TIMEOUT))?;
    stream.set_write_timeout(Some(ANSWER_TIMEOUT))?;
    let mut text = String::new();
    match request {
        Request::Show => text.push_str(&format!("{SHOW}\n")),
        Request::Open(links) => {
            if links.is_empty() || links.len() > MAX_BATCH {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("a request opens 1 to {MAX_BATCH} links"),
                ));
            }
            text.push_str(&format!("{OPEN} {}\n", links.len()));
            for link in links {
                let line = escape(link);
                if line.len() >= MAX_LINE {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "a link is too long",
                    ));
                }
                text.push_str(&line);
                text.push('\n');
            }
        }
    }
    if text.len() > MAX_REQUEST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the links are too long together",
        ));
    }
    let unsupported = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "the running app doesn't open links; quit it and open the link again",
        )
    };
    // An app before links reads the first line of a request and closes,
    // which cuts off the rest of a long one. macOS can report the closed
    // socket as not connected.
    let cut_off = |err: io::Error| match (request, err.kind()) {
        (
            Request::Open(_),
            io::ErrorKind::BrokenPipe
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::NotConnected,
        ) => unsupported(),
        _ => err,
    };
    stream.write_all(text.as_bytes()).map_err(cut_off)?;
    let mut answer = String::new();
    BufReader::new(stream.take(MAX_LINE as u64))
        .read_line(&mut answer)
        .map_err(cut_off)?;
    let answer = answer.trim_end();
    match (request, answer) {
        (Request::Show, SHOWN) | (Request::Open(_), QUEUED) => Ok(()),
        (Request::Open(_), FULL) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "the running app has too many links waiting to open",
        )),
        (Request::Open(_), "") => Err(unsupported()),
        (_, answer) => Err(io::Error::other(format!(
            "the running app answered {answer:?}"
        ))),
    }
}

/// `link` on one line: `\`, a new line and a carriage return escaped.
fn escape(link: &str) -> String {
    let mut out = String::with_capacity(link.len());
    for c in link.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

/// [`escape`] undone; `None` for an escape it doesn't write.
fn unescape(line: &str) -> Option<String> {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match chars.next()? {
            '\\' => '\\',
            'n' => '\n',
            'r' => '\r',
            _ => return None,
        });
    }
    Some(out)
}

/// Starts the channel's one app: `Some` listener, which hands `handle`
/// each request, if this process is it, `None` once the app already
/// running took `request`. An app that is starting at the same time is
/// waited for while it starts listening; one that holds [`LOCK`] without
/// listening for [`LISTEN_TIMEOUT`] is an error, as is one that read
/// `request` and didn't take it. The runtime directory must exist.
pub fn launch(
    paths: &ChannelPaths,
    request: &Request,
    handle: impl Fn(Request) -> Admission + Send + Sync + 'static,
) -> io::Result<Option<Listener>> {
    launch_within(paths, request, handle, LISTEN_TIMEOUT)
}

fn launch_within(
    paths: &ChannelPaths,
    request: &Request,
    handle: impl Fn(Request) -> Admission + Send + Sync + 'static,
    timeout: Duration,
) -> io::Result<Option<Listener>> {
    let handle = Arc::new(handle);
    let deadline = Instant::now() + timeout;
    loop {
        let handle = handle.clone();
        if let Some(listener) = Listener::try_bind(paths, move |r| handle(r))? {
            return Ok(Some(listener));
        }
        if let Some(stream) = connect(paths) {
            // Only a show is asked again: links an app read and didn't
            // take may have opened.
            match ask(stream, request) {
                Ok(()) => return Ok(None),
                Err(err) if *request != Request::Show => return Err(err),
                Err(_) => {}
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "another app of channel {} holds {LOCK} but doesn't answer",
                    paths.channel
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The app's end of [`SOCKET`], with [`LOCK`] held. [`Listener::release`],
/// or ending the process, lets an app started to replace this one take
/// both.
pub struct Listener {
    #[cfg_attr(unix, allow(dead_code))]
    listener: IpcListener,
    #[cfg_attr(windows, allow(dead_code))]
    path: PathBuf,
    _lock: File,
}

impl Listener {
    /// Takes [`LOCK`] and listens on the channel's [`SOCKET`], taking it
    /// over from an app that ended without removing it, and hands `handle`
    /// each request, on a thread of its own: a show once it is answered,
    /// links before. `None` if another app holds the lock or listens. The
    /// runtime directory must exist.
    pub fn try_bind(
        paths: &ChannelPaths,
        handle: impl Fn(Request) -> Admission + Send + 'static,
    ) -> io::Result<Option<Self>> {
        let lock = crate::os::private_file()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(paths.runtime_dir.join(LOCK))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
        let path = socket(paths)?;
        let listener = match IpcListener::bind(&path) {
            Ok(listener) => listener,
            // Only the lock's holder removes a socket, so no other app is
            // binding this path meanwhile.
            #[cfg(unix)]
            Err(e) if e.kind() == io::ErrorKind::AddrInUse && !running(paths) => {
                std::fs::remove_file(&path)?;
                IpcListener::bind(&path)?
            }
            // An app of an older build, which listens without the lock.
            #[cfg(unix)]
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Ok(None),
            Err(e) => return Err(e),
        };
        let accepting = listener.try_clone()?;
        std::thread::Builder::new()
            .name("app-instance".into())
            .spawn(move || {
                for stream in accepting.incoming() {
                    let Ok(stream) = stream else { continue };
                    if answer(stream, &handle).unwrap_or(false) {
                        handle(Request::Show);
                    }
                }
            })?;
        Ok(Some(Self {
            listener,
            path,
            _lock: lock,
        }))
    }

    /// Stops taking requests and gives up the socket and the lock.
    pub fn release(self) {
        // Nothing reaches a socket by its path once the path is gone.
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
        #[cfg(windows)]
        self.listener.close();
    }
}

/// Reads one request and answers it; `true` if it asked to show the
/// window, which is answered before the window shows. Links go to
/// `handle` before they are answered.
fn answer(stream: IpcStream, handle: &impl Fn(Request) -> Admission) -> io::Result<bool> {
    stream.set_read_timeout(Some(ANSWER_TIMEOUT))?;
    stream.set_write_timeout(Some(ANSWER_TIMEOUT))?;
    let mut reader = BufReader::new(stream.try_clone()?.take(MAX_REQUEST as u64));
    let mut stream = stream;
    let first = read_line(&mut reader)?;
    if first == SHOW {
        writeln!(stream, "{SHOWN}")?;
        return Ok(true);
    }
    let answer = match read_links(&first, &mut reader) {
        Ok(links) => match handle(Request::Open(links)) {
            Admission::Taken => QUEUED.to_owned(),
            Admission::Full => FULL.to_owned(),
        },
        Err(why) => format!("{REFUSED} {why}"),
    };
    writeln!(stream, "{answer}")?;
    Ok(false)
}

/// The links of an `open <n>` request whose first line is `first`.
fn read_links(first: &str, reader: &mut impl BufRead) -> Result<Vec<String>, &'static str> {
    let count = first
        .strip_prefix(OPEN)
        .and_then(|n| n.strip_prefix(' '))
        .filter(|n| !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse::<usize>().ok())
        .ok_or("unknown request")?;
    if count > MAX_BATCH {
        return Err("too many links");
    }
    (0..count)
        .map(|_| {
            let line = read_line(reader).map_err(|_| "a line too long or missing")?;
            unescape(&line).ok_or("an invalid escape")
        })
        .collect()
}

/// A line of at most [`MAX_LINE`] bytes, without its end; an error if it
/// is longer, doesn't end, or isn't UTF-8.
fn read_line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = Vec::new();
    reader.take(MAX_LINE as u64).read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a request line too long or unended",
        ));
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    String::from_utf8(line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::channel::Channel;
    use std::sync::mpsc;

    fn paths(dir: &std::path::Path) -> ChannelPaths {
        let mut paths = ChannelPaths::new(
            Channel::parse("test-app-instance").unwrap(),
            dir,
            rustix::process::geteuid().as_raw(),
        );
        paths.runtime_dir = dir.join("run");
        std::fs::create_dir_all(&paths.runtime_dir).unwrap();
        paths
    }

    fn bind(paths: &ChannelPaths, show: impl Fn() + Send + 'static) -> Listener {
        Listener::try_bind(paths, move |request| {
            if request == Request::Show {
                show();
            }
            Admission::Taken
        })
        .unwrap()
        .unwrap()
    }

    fn shows(
        show: impl Fn() + Send + Sync + 'static,
    ) -> impl Fn(Request) -> Admission + Send + Sync + 'static {
        move |request| {
            if request == Request::Show {
                show();
            }
            Admission::Taken
        }
    }

    #[test]
    fn a_second_launch_shows_the_running_app() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path());
        assert!(!running(&paths));
        assert!(!show_running(&paths).unwrap());
        let (shown, seen) = mpsc::channel();
        let listener = bind(&paths, move || shown.send(()).unwrap());
        assert!(show_running(&paths).unwrap());
        seen.recv_timeout(Duration::from_secs(5)).unwrap();
        // A second app can't take the socket while the first listens.
        assert!(
            Listener::try_bind(&paths, |_| Admission::Taken)
                .unwrap()
                .is_none()
        );
        let (shown, seen) = mpsc::channel();
        assert!(
            launch(&paths, &Request::Show, shows(|| {}))
                .unwrap()
                .is_none()
        );
        listener.release();
        assert!(!running(&paths));
        let _next = launch(
            &paths,
            &Request::Show,
            shows(move || shown.send(()).unwrap()),
        )
        .unwrap()
        .unwrap();
        assert!(show_running(&paths).unwrap());
        seen.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_socket_left_by_an_ended_app_is_taken_over() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path());
        drop(IpcListener::bind(socket(&paths).unwrap()).unwrap());
        assert!(socket(&paths).unwrap().exists());
        assert!(!running(&paths));
        let _listener = bind(&paths, || {});
        assert!(running(&paths));
    }

    #[test]
    fn launches_at_once_start_one_app() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path());
        // A socket left by an app that ended, which each launch may try
        // to take over.
        drop(IpcListener::bind(socket(&paths).unwrap()).unwrap());
        let (shown, seen) = mpsc::channel();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let launches: Vec<_> = (0..8)
            .map(|_| {
                let (paths, barrier, shown) = (paths.clone(), barrier.clone(), shown.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    let shown = std::sync::Mutex::new(shown);
                    launch(
                        &paths,
                        &Request::Show,
                        shows(move || shown.lock().unwrap().send(()).unwrap()),
                    )
                    .unwrap()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        let apps: Vec<_> = launches.into_iter().flatten().collect();
        assert_eq!(apps.len(), 1);
        // Every other launch reached the one app.
        for _ in 0..7 {
            seen.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        assert!(show_running(&paths).unwrap());
    }

    #[test]
    fn a_launch_fails_when_the_lock_holder_never_listens() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path());
        let lock = File::create(paths.runtime_dir.join(LOCK)).unwrap();
        lock.lock().unwrap();
        let timeout = Duration::from_millis(200);
        let started = Instant::now();
        assert!(launch_within(&paths, &Request::Show, shows(|| {}), timeout).is_err());
        assert!(started.elapsed() >= timeout);
    }

    #[test]
    fn links_are_queued_in_order_and_answered_once() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path());
        let (got, seen) = mpsc::channel();
        let got = std::sync::Mutex::new(got);
        let room = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let open_room = room.clone();
        let _listener = Listener::try_bind(&paths, move |request| {
            let room = &open_room;
            if !room.load(std::sync::atomic::Ordering::SeqCst) {
                return Admission::Full;
            }
            got.lock().unwrap().send(request).unwrap();
            Admission::Taken
        })
        .unwrap()
        .unwrap();
        let links = vec![
            "chasm://session/01JQ5N2Z8X6Y7W3V4T5S6R7Q8P#2".to_owned(),
            "odd\\ line\nbreak\r".to_owned(),
            "ünï".to_owned(),
        ];
        let open = Request::Open(links.clone());
        assert!(ask_running(&paths, &open).unwrap());
        assert_eq!(seen.recv_timeout(Duration::from_secs(5)).unwrap(), open);
        // An old client's show still works.
        assert!(show_running(&paths).unwrap());
        assert_eq!(
            seen.recv_timeout(Duration::from_secs(5)).unwrap(),
            Request::Show
        );
        // A second launch hands its links over and starts no app.
        assert!(
            launch(&paths, &open, |_| Admission::Taken)
                .unwrap()
                .is_none()
        );
        assert_eq!(seen.recv_timeout(Duration::from_secs(5)).unwrap(), open);
        let too_many = Request::Open(vec!["x".into(); MAX_BATCH + 1]);
        assert!(ask_running(&paths, &too_many).is_err());
        assert!(ask_running(&paths, &Request::Open(Vec::new())).is_err());
        room.store(false, std::sync::atomic::Ordering::SeqCst);
        let err = launch(&paths, &open, |_| Admission::Taken).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        assert!(seen.try_recv().is_err());
    }

    #[test]
    fn a_bad_request_is_refused_and_bounded() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path());
        let _listener = bind(&paths, || {});
        let send = |text: &[u8]| {
            let mut stream = connect(&paths).unwrap();
            stream.write_all(text).unwrap();
            stream.shutdown(std::net::Shutdown::Write).unwrap();
            let mut answer = String::new();
            let _ = BufReader::new(stream).read_line(&mut answer);
            answer
        };
        assert!(send(b"open 2\nonly one\n").starts_with("refused"));
        assert!(send(b"open 01\nx\n").starts_with("refused"));
        assert!(send(b"open 65\n").starts_with("refused"));
        assert!(send(b"open 1\nbad \\q escape\n").starts_with("refused"));
        assert!(send(b"launch the missiles\n").starts_with("refused"));
        let long = [b"open 1\n".as_slice(), &vec![b'a'; MAX_LINE + 10], b"\n"].concat();
        assert!(send(&long).starts_with("refused"));
        assert_eq!(send(b"show\n"), "shown\n");
    }

    #[test]
    fn an_app_before_links_is_reported_not_asked_again() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path());
        // As an older app answers what isn't a show: it closes.
        let old = IpcListener::bind(socket(&paths).unwrap()).unwrap();
        let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = reads.clone();
        std::thread::spawn(move || {
            for stream in old.incoming() {
                let Ok(stream) = stream else { continue };
                let mut line = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if line == "show\n" {
                    let mut stream = stream;
                    writeln!(stream, "shown").unwrap();
                }
            }
        });
        let open = Request::Open(vec!["chasm://open?path=%2Ftmp".into()]);
        let err = ask_running(&paths, &open).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported);
        // More than it reads before closing.
        let link = format!("chasm://open?path=%2F{}", "a".repeat(4000));
        let many = Request::Open(vec![link; MAX_BATCH]);
        let err = ask_running(&paths, &many).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Unsupported, "{err}");
        assert!(show_running(&paths).unwrap());
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn escapes_round_trip() {
        for link in ["plain", "a\\b", "\\n", "new\nline\r", "\\\\"] {
            let line = escape(link);
            assert!(!line.contains(['\n', '\r']));
            assert_eq!(unescape(&line).as_deref(), Some(link));
        }
        assert_eq!(unescape("bad\\"), None);
        assert_eq!(unescape("bad\\t"), None);
    }
}
