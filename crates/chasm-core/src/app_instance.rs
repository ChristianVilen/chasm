//! One app per channel: the app holds [`LOCK`] and listens on [`SOCKET`]
//! in the channel's runtime directory, and a second launch or `chasm open`
//! asks it to show its window there instead of starting another.

use std::fs::{File, TryLockError};
use std::io::{self, BufRead as _, BufReader, Write as _};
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

/// Asks the channel's running app to show its window and come to the
/// front. `Ok(false)` if no app is listening.
pub fn show_running(paths: &ChannelPaths) -> io::Result<bool> {
    let Some(mut stream) = connect(paths) else {
        return Ok(false);
    };
    stream.set_read_timeout(Some(ANSWER_TIMEOUT))?;
    stream.set_write_timeout(Some(ANSWER_TIMEOUT))?;
    writeln!(stream, "{SHOW}")?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    if answer.trim_end() == SHOWN {
        Ok(true)
    } else {
        Err(io::Error::other(format!(
            "the running app answered {:?}",
            answer.trim_end()
        )))
    }
}

/// Starts the channel's one app: `Some` listener if this process is it,
/// `None` once the app already running showed its window. An app that is
/// starting at the same time is waited for while it starts listening; one
/// that holds [`LOCK`] without listening for [`LISTEN_TIMEOUT`] is an
/// error. The runtime directory must exist.
pub fn launch(
    paths: &ChannelPaths,
    show: impl Fn() + Send + Sync + 'static,
) -> io::Result<Option<Listener>> {
    launch_within(paths, show, LISTEN_TIMEOUT)
}

fn launch_within(
    paths: &ChannelPaths,
    show: impl Fn() + Send + Sync + 'static,
    timeout: Duration,
) -> io::Result<Option<Listener>> {
    let show = Arc::new(show);
    let deadline = Instant::now() + timeout;
    loop {
        let show = show.clone();
        if let Some(listener) = Listener::try_bind(paths, move || show())? {
            return Ok(Some(listener));
        }
        if show_running(paths).unwrap_or(false) {
            return Ok(None);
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
    /// over from an app that ended without removing it, and calls `show`
    /// on a thread of its own for each request to show the window. `None`
    /// if another app holds the lock or listens. The runtime directory must exist.
    pub fn try_bind(
        paths: &ChannelPaths,
        show: impl Fn() + Send + 'static,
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
                    if answer(stream).unwrap_or(false) {
                        show();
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

/// Reads one request; `true` if it asked to show the window, which is
/// answered before the window shows.
fn answer(stream: IpcStream) -> io::Result<bool> {
    stream.set_read_timeout(Some(ANSWER_TIMEOUT))?;
    stream.set_write_timeout(Some(ANSWER_TIMEOUT))?;
    let mut line = String::new();
    BufReader::new(stream.try_clone()?).read_line(&mut line)?;
    if line.trim_end() != SHOW {
        return Ok(false);
    }
    let mut stream = stream;
    writeln!(stream, "{SHOWN}")?;
    Ok(true)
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
        Listener::try_bind(paths, show).unwrap().unwrap()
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
        assert!(Listener::try_bind(&paths, || {}).unwrap().is_none());
        let (shown, seen) = mpsc::channel();
        assert!(launch(&paths, || {}).unwrap().is_none());
        listener.release();
        assert!(!running(&paths));
        let _next = launch(&paths, move || shown.send(()).unwrap())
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
                    launch(&paths, move || shown.lock().unwrap().send(()).unwrap()).unwrap()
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
        assert!(launch_within(&paths, || {}, timeout).is_err());
        assert!(started.elapsed() >= timeout);
    }
}
