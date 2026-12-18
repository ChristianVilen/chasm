//! One app per channel: the running app listens on [`SOCKET`] in the
//! channel's runtime directory, and a second launch or `chasm open` asks
//! it to show its window there instead of starting another.

use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::PathBuf;
use std::time::Duration;

use crate::channel::ChannelPaths;
use crate::ipc::{IpcListener, IpcStream};

/// The app's socket, inside the channel's runtime directory.
pub const SOCKET: &str = "app.sock";

const SHOW: &str = "show";
const SHOWN: &str = "shown";
/// How long a client waits on an app that accepted it.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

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

/// The app's end of [`SOCKET`]. [`Listener::release`] stops it taking
/// requests, so an app started to replace this one can take the socket.
pub struct Listener {
    #[cfg_attr(unix, allow(dead_code))]
    listener: IpcListener,
    #[cfg_attr(windows, allow(dead_code))]
    path: PathBuf,
}

impl Listener {
    /// Listens on the channel's [`SOCKET`], taking it over from an app
    /// that ended without removing it, and calls `show` on a thread of its
    /// own for each request to show the window. Fails if another app is
    /// listening. The runtime directory must exist.
    pub fn bind(paths: &ChannelPaths, show: impl Fn() + Send + 'static) -> io::Result<Self> {
        let path = socket(paths)?;
        let listener = match IpcListener::bind(&path) {
            Ok(listener) => listener,
            #[cfg(unix)]
            Err(e) if e.kind() == io::ErrorKind::AddrInUse && !running(paths) => {
                std::fs::remove_file(&path)?;
                IpcListener::bind(&path)?
            }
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
        Ok(Self { listener, path })
    }

    /// Stops taking requests and gives up the socket.
    pub fn release(&self) {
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

    #[test]
    fn a_second_launch_shows_the_running_app() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = paths(tmp.path());
        assert!(!running(&paths));
        assert!(!show_running(&paths).unwrap());
        let (shown, seen) = mpsc::channel();
        let listener = Listener::bind(&paths, move || shown.send(()).unwrap()).unwrap();
        assert!(show_running(&paths).unwrap());
        seen.recv_timeout(Duration::from_secs(5)).unwrap();
        // A second app can't take the socket while the first listens.
        assert!(Listener::bind(&paths, || {}).is_err());
        listener.release();
        assert!(!running(&paths));
        let (shown, seen) = mpsc::channel();
        let _next = Listener::bind(&paths, move || shown.send(()).unwrap()).unwrap();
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
        let _listener = Listener::bind(&paths, || {}).unwrap();
        assert!(running(&paths));
    }
}
