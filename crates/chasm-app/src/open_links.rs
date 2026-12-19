//! What the app is asked to open from outside: Chasm links from a second
//! launch, the command line or the system, and folders dropped on the
//! Dock icon. All of them wait in one queue, in the order they came, and
//! the window opens them one at a time (`shell::open_links`), each once
//! the last is done. The queue is the running app's alone: quitting drops
//! what still waits.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use chasm_core::app_instance::Admission;
use gpui::{App, AppContext as _, Context, Entity, Global};

/// The most requests that may wait at once.
pub const MAX_WAITING: usize = 256;

/// Requests admitted, waiting or on their way to the queue.
static WAITING: AtomicUsize = AtomicUsize::new(0);
/// Requests turned away for want of room, not yet told.
static TURNED_AWAY: AtomicUsize = AtomicUsize::new(0);

/// Holds room for `n` more requests; [`Admission::Full`], holding none and
/// noting them turned away, if there is no room for them all.
pub fn admit(n: usize) -> Admission {
    let taken = WAITING.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |waiting| {
        (waiting + n <= MAX_WAITING).then_some(waiting + n)
    });
    match taken {
        Ok(_) => Admission::Taken,
        Err(_) => {
            TURNED_AWAY.fetch_add(n, Ordering::SeqCst);
            Admission::Full
        }
    }
}

/// How many requests were turned away since this was last asked.
pub fn take_turned_away() -> usize {
    TURNED_AWAY.swap(0, Ordering::SeqCst)
}

/// What a request asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A link's text, as it came, which may not be a link at all.
    Link(String),
    /// A local folder the user chose to open: dropped on the Dock icon,
    /// or opened with the app.
    Folder(PathBuf),
}

/// One thing to open, and the requests that came with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub target: Target,
    /// The requests that came together share one.
    pub batch: u64,
    /// The last of its batch.
    pub last: bool,
}

/// The queue.
#[derive(Default)]
pub struct Queue {
    waiting: VecDeque<Request>,
    batches: u64,
}

struct GlobalQueue(Entity<Queue>);

impl Global for GlobalQueue {}

impl Queue {
    /// The app's, made on first use.
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(g) = cx.try_global::<GlobalQueue>() {
            return g.0.clone();
        }
        let queue = cx.new(|_| Self::default());
        cx.set_global(GlobalQueue(queue.clone()));
        queue
    }

    /// Queues `targets`, which [`admit`] has room for, as one batch.
    pub fn push(&mut self, targets: Vec<Target>, cx: &mut Context<Self>) {
        let Some(last) = targets.len().checked_sub(1) else {
            return;
        };
        self.batches += 1;
        let batch = self.batches;
        self.waiting
            .extend(targets.into_iter().enumerate().map(|(i, target)| Request {
                target,
                batch,
                last: i == last,
            }));
        cx.notify();
    }

    /// The next request, which leaves the queue and its room.
    pub fn take(&mut self) -> Option<Request> {
        let next = self.waiting.pop_front()?;
        WAITING.fetch_sub(1, Ordering::SeqCst);
        Some(next)
    }
}

/// What the system asked the app to open, as `application:openURLs:`
/// gives it: a `file:` URL is a folder the user chose, anything else a
/// link to read.
pub fn native_target(url: &str) -> Target {
    match folder_of_file_url(url) {
        Some(path) => Target::Folder(path),
        None => Target::Link(url.to_owned()),
    }
}

/// The local path of a `file:` URL, `file:///path` or
/// `file://localhost/path`, its escapes decoded; `None` for anything else.
fn folder_of_file_url(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::with_capacity(path.len());
    let mut raw = path.bytes();
    while let Some(b) = raw.next() {
        if b == b'%' {
            let hex = |b: Option<u8>| b.and_then(|b| (b as char).to_digit(16));
            let (high, low) = (hex(raw.next())?, hex(raw.next())?);
            bytes.push((high * 16 + low) as u8);
        } else {
            bytes.push(b);
        }
    }
    if bytes.contains(&0) {
        return None;
    }
    let path = String::from_utf8(bytes).ok()?;
    // A folder's URL ends in a slash; its path needn't.
    let trimmed = match path.trim_end_matches('/') {
        "" => "/",
        p => p,
    };
    Some(PathBuf::from(trimmed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_url_is_a_folder_and_anything_else_a_link() {
        assert_eq!(
            native_target("file:///Users/me/My%20Code/caf%C3%A9/"),
            Target::Folder("/Users/me/My Code/café".into())
        );
        assert_eq!(
            native_target("file://localhost/tmp/"),
            Target::Folder("/tmp".into())
        );
        assert_eq!(native_target("file:///"), Target::Folder("/".into()));
        for link in [
            "chasm://open?path=%2Ftmp",
            "file://server/share/",
            "file:///bad%zz",
            "file:///nul%00",
            "file:relative",
        ] {
            assert_eq!(native_target(link), Target::Link(link.into()), "{link}");
        }
    }

    #[gpui::test]
    fn the_queue_keeps_order_and_bounds_what_waits(cx: &mut gpui::TestAppContext) {
        // The count is the process's; this test is alone in its process.
        assert_eq!(admit(MAX_WAITING + 1), Admission::Full);
        assert_eq!(take_turned_away(), MAX_WAITING + 1);
        assert_eq!(take_turned_away(), 0);
        assert_eq!(admit(2), Admission::Taken);
        let queue = cx.new(|_| Queue::default());
        queue.update(cx, |q, cx| {
            q.push(
                vec![Target::Link("a".into()), Target::Folder("/b".into())],
                cx,
            )
        });
        let taken = queue.update(cx, |q, _| {
            std::iter::from_fn(|| q.take()).collect::<Vec<_>>()
        });
        assert_eq!(
            taken,
            [
                Request {
                    target: Target::Link("a".into()),
                    batch: 1,
                    last: false
                },
                Request {
                    target: Target::Folder("/b".into()),
                    batch: 1,
                    last: true
                },
            ]
        );
        assert_eq!(WAITING.load(Ordering::SeqCst), 0);
        assert!(queue.update(cx, |q, _| q.take()).is_none());
    }
}
