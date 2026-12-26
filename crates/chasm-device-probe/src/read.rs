//! Asks the library in an app what is on the screen.

#[cfg(unix)]
use std::io::{self, Read as _, Write as _};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Deserialize;

/// How long an app may take to say that it is there. One that is suspended
/// never does.
const HELLO: Duration = Duration::from_millis(1500);
/// The library gives itself 8 s, after 3 s of waiting for the app.
const SCREEN: Duration = Duration::from_secs(13);
/// The most read of a screen.
const MAX: u64 = 64 << 20;

/// Why there is no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unread {
    /// No library runs in the app.
    Absent,
    /// The app doesn't get to it, as when it hangs or is suspended.
    Busy,
    /// What reads the views ended early, with its exit status.
    Failed(i32),
}

/// An image of the app's own that code was called from.
#[derive(Clone, Debug, Deserialize)]
pub struct Image {
    pub image: usize,
    pub path: String,
    #[serde(default)]
    pub uuid: String,
}

/// A return address, as an image's number and the offset in it. One without
/// either stands for the system's code between two of the app's.
pub type Return = Vec<u64>;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct View {
    pub view: u32,
    pub class: String,
    #[serde(rename = "in")]
    pub parent: Option<u32>,
    pub frame: [f32; 4],
    /// What its ancestors leave to see of it, if not all.
    pub seen: Option<[f32; 4]>,
    pub draws: bool,
    pub text: Option<String>,
    pub id: Option<String>,
    /// The app's classes among its class and those above it.
    pub own: Vec<String>,
    pub reuse: Option<String>,
    /// The app's class nearest in the responder chain, and its property
    /// that holds the view.
    pub owner: Option<String>,
    pub property: Option<String>,
    /// It is the view of `owner`, a view controller.
    pub root: bool,
    /// The app's code that led to it, innermost first.
    pub from: Vec<Return>,
    /// Only initialisers lie between that code and the view.
    pub direct: bool,
    /// The number of the loading, then the nib's name, the directory it is
    /// in and the path of its strings file.
    pub nib: Option<(u32, String, String, String)>,
}

/// A view of SwiftUI's in a hosting view.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Node {
    pub host: u32,
    pub node: u32,
    #[serde(rename = "in")]
    pub parent: Option<u32>,
    #[serde(rename = "type")]
    pub kind: String,
    /// The app's types that show in its type.
    pub apps: Vec<String>,
    pub frame: Option<[f32; 4]>,
}

/// A SwiftUI view of a build with exact lines.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Tag {
    pub host: u32,
    pub file: String,
    /// Line and column.
    pub at: [u32; 2],
    /// Its type without modifiers and arguments.
    #[serde(rename = "type")]
    pub kind: String,
    /// It is a type of the app's.
    pub own: bool,
    pub frame: [f32; 4],
}

/// What was read of an app's screen.
#[derive(Clone, Debug, Default)]
pub struct Raw {
    pub images: Vec<Image>,
    pub views: Vec<View>,
    pub nodes: Vec<Node>,
    /// In the order they were made in: one that is in another comes later.
    pub tags: Vec<Tag>,
    /// The app has exact lines, and reading them ended early.
    pub untold: bool,
    /// Hosting views whose SwiftUI views couldn't be read.
    pub unread: Vec<u32>,
    /// There was more than is told.
    pub cut: bool,
}

#[derive(Deserialize)]
struct Mark {
    #[serde(default)]
    unread: Option<u32>,
    #[serde(default)]
    untold: Option<i32>,
    #[serde(default)]
    cut: bool,
    #[serde(default)]
    failed: Option<String>,
    #[serde(default)]
    why: i32,
}

impl Raw {
    fn parse(text: &str) -> Result<Self, Unread> {
        let mut raw = Self::default();
        for line in text.lines().filter(|l| !l.is_empty()) {
            // The kind is told by a line's key, and one cut short by the end
            // of its reader is none.
            let has = |key: &str| line.contains(key);
            if has("\"tag\":") {
                raw.tags.extend(serde_json::from_str::<Tag>(line));
            } else if has("\"node\":") {
                raw.nodes.extend(serde_json::from_str::<Node>(line));
            } else if has("\"view\":") {
                raw.views.extend(serde_json::from_str::<View>(line));
            } else if has("\"image\":") {
                raw.images.extend(serde_json::from_str::<Image>(line));
            } else if let Ok(mark) = serde_json::from_str::<Mark>(line) {
                raw.unread.extend(mark.unread);
                raw.untold |= mark.untold.is_some();
                raw.cut |= mark.cut;
                match mark.failed.as_deref() {
                    None => {}
                    Some("busy") => return Err(Unread::Busy),
                    Some(_) if raw.views.is_empty() => return Err(Unread::Failed(mark.why)),
                    Some(_) => raw.cut = true,
                }
            }
        }
        Ok(raw)
    }
}

/// Whether the library answers at the socket of process `pid` in `sockets`,
/// whatever it says.
pub fn hello(sockets: &Path, pid: u32) -> Result<(), Unread> {
    match ask(sockets, pid, b'h', HELLO)?.is_empty() {
        true => Err(Unread::Busy),
        false => Ok(()),
    }
}

/// What is on the screen of the app that runs as `pid`.
pub fn read(sockets: &Path, pid: u32) -> Result<Raw, Unread> {
    hello(sockets, pid)?;
    Raw::parse(&ask(sockets, pid, b's', SCREEN)?)
}

#[cfg(unix)]
fn ask(sockets: &Path, pid: u32, what: u8, limit: Duration) -> Result<String, Unread> {
    let end = Instant::now() + limit;
    let mut stream =
        UnixStream::connect(sockets.join(pid.to_string())).map_err(|_| Unread::Absent)?;
    let mut talk = || -> io::Result<Vec<u8>> {
        stream.set_write_timeout(Some(limit))?;
        stream.set_read_timeout(Some(limit))?;
        stream.write_all(&[what])?;
        let mut answer = Vec::new();
        let mut buffer = [0; 1 << 16];
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || answer.len() as u64 > MAX {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // macOS refuses this once the other end is closed, when nothing
            // is waited for anymore.
            let _ = stream.set_read_timeout(Some(left));
            match stream.read(&mut buffer) {
                Ok(0) => return Ok(answer),
                Ok(n) => answer.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    };
    let answer = talk().map_err(|_| Unread::Busy)?;
    Ok(String::from_utf8_lossy(&answer).into_owned())
}

#[cfg(not(unix))]
fn ask(_: &Path, _: u32, _: u8, _: Duration) -> Result<String, Unread> {
    let _ = (Instant::now(), MAX);
    Err(Unread::Absent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_read_before_a_reader_ended_counts() {
        let raw = Raw::parse(
            "{\"image\":0,\"path\":\"/a\",\"uuid\":\"U\"}\n\
             {\"view\":0,\"class\":\"UIWindow\",\"frame\":[0,0,10,10],\"from\":[[0,16],[],[0,32]]}\n\
             {\"host\":0,\"node\":0,\"type\":\"A.B\",\"apps\":[\"A.B\"]}\n\
             {\"host\":0,\"node\":1,\"type\":\"Swi\n\
             {\"unread\":3,\"why\":105}\n{\"end\":true,\"cut\":false}\n",
        )
        .unwrap();
        assert_eq!((raw.views.len(), raw.nodes.len()), (1, 1));
        assert_eq!(raw.views[0].from, [vec![0, 16], vec![], vec![0, 32]]);
        assert_eq!((raw.unread, raw.cut), (vec![3], false));
    }

    #[test]
    fn a_failure_is_told_unless_there_is_something_to_show() {
        let failed = |text| Raw::parse(text).err();
        assert_eq!(failed("{\"failed\":\"busy\"}"), Some(Unread::Busy));
        assert_eq!(
            failed("{\"failed\":\"read\",\"why\":111}"),
            Some(Unread::Failed(111))
        );
        assert_eq!(
            failed(
                "{\"view\":0,\"class\":\"A\",\"frame\":[0,0,1,1]}\n{\"failed\":\"read\",\"why\":111}"
            ),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_answer_ends_with_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let app = std::os::unix::net::UnixListener::bind(dir.path().join("7")).unwrap();
        let told = std::thread::spawn(move || {
            let (mut asker, _) = app.accept().unwrap();
            asker.read_exact(&mut [0]).unwrap();
            asker.write_all(b"\n").unwrap();
        });
        assert_eq!(hello(dir.path(), 7), Ok(()));
        told.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_app_that_never_answers_is_busy() {
        let dir = tempfile::tempdir().unwrap();
        let _app = std::os::unix::net::UnixListener::bind(dir.path().join("7")).unwrap();
        assert_eq!(hello(dir.path(), 7), Err(Unread::Busy));
        assert_eq!(hello(dir.path(), 8), Err(Unread::Absent));
    }
}
