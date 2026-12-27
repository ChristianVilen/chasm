//! A store of cookies and site data and the one helper process that has it
//! open, which shows every page that uses it. A thread per store starts and
//! stops the helper, hands it pages and clears the data, one at a time, so
//! two helpers never have the same files open and a page asked for while the
//! data is being cleared opens after it.
use std::collections::{HashMap, HashSet};
use std::io::{self, IoSlice};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::{Duration, Instant};

use super::protocol::{self, Message};
use super::{Runtime, helper_command, helper_path, reap, startup_failure};

/// How long a helper whose page ended gets to be seen to have exited.
const NOTICE: Duration = Duration::from_secs(1);

enum Ask {
    /// Show page `id` on the other end of `socket`.
    Open {
        id: u64,
        socket: UnixStream,
    },
    /// Page `id` is gone: closed, or ended on its own, when `why` gets the
    /// reason the helper gave for not starting, if it did.
    Closed {
        id: u64,
        why: Option<mpsc::Sender<Option<String>>>,
    },
    Clear(async_channel::Sender<io::Result<()>>),
}

#[derive(Clone)]
pub(super) struct Store {
    asks: mpsc::Sender<Ask>,
    /// The running helper and its private directory.
    #[cfg(test)]
    pub helper: std::sync::Arc<Mutex<Option<(u32, PathBuf)>>>,
}

/// The stores kept in a directory, for as long as the app runs.
static KEPT: LazyLock<Mutex<HashMap<PathBuf, Store>>> = LazyLock::new(Mutex::default);

impl Store {
    /// The store kept in `dir`.
    pub fn kept(dir: &Path) -> io::Result<Self> {
        let mut kept = KEPT.lock().unwrap();
        if let Some(store) = kept.get(dir) {
            return Ok(store.clone());
        }
        let store = Self::start(Some(dir.to_owned()))?;
        kept.insert(dir.to_owned(), store.clone());
        Ok(store)
    }

    /// A store of its own that nothing keeps.
    pub fn in_memory() -> io::Result<Self> {
        Self::start(None)
    }

    fn start(dir: Option<PathBuf>) -> io::Result<Self> {
        let (asks, queue) = mpsc::channel();
        let store = Self {
            asks,
            #[cfg(test)]
            helper: Default::default(),
        };
        let keeper = Keeper {
            dir,
            running: None,
            failure: None,
            #[cfg(test)]
            helper: store.helper.clone(),
        };
        std::thread::Builder::new()
            .name("browser-engine-store".into())
            .spawn(move || keeper.run(queue))?;
        Ok(store)
    }

    /// Has a page shown on the other end of `socket`, and names it.
    pub fn open(&self, socket: UnixStream) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let _ = self.asks.send(Ask::Open { id, socket });
        id
    }

    pub fn close(&self, id: u64) {
        let _ = self.asks.send(Ask::Closed { id, why: None });
    }

    /// Why the helper of page `id`, which ended on its own, didn't start.
    pub fn failure(&self, id: u64) -> Option<String> {
        let (tx, why) = mpsc::channel();
        let _ = self.asks.send(Ask::Closed { id, why: Some(tx) });
        why.recv().ok().flatten()
    }

    /// Ends the store's pages and deletes its data.
    pub fn clear(&self) -> async_channel::Receiver<io::Result<()>> {
        let (tx, done) = async_channel::bounded(1);
        let _ = self.asks.send(Ask::Clear(tx));
        done
    }
}

struct Running {
    child: Child,
    control: UnixStream,
    dir: Runtime,
    stderr: std::fs::File,
    pages: HashSet<u64>,
}

struct Keeper {
    dir: Option<PathBuf>,
    running: Option<Running>,
    /// Why the last helper ended before it showed a page.
    failure: Option<String>,
    #[cfg(test)]
    helper: std::sync::Arc<Mutex<Option<(u32, PathBuf)>>>,
}

impl Keeper {
    fn run(mut self, queue: mpsc::Receiver<Ask>) {
        for ask in queue {
            match ask {
                Ask::Open { id, socket } => {
                    // Without a helper the socket closes, and the page asks
                    // for the failure.
                    if let Err(e) = self.open(id, &socket) {
                        self.failure = Some(format!("{e}"));
                    }
                }
                Ask::Closed { id, why } => {
                    self.closed(id, why.is_some());
                    if let Some(why) = why {
                        let _ = why.send(self.failure.clone());
                    }
                }
                Ask::Clear(done) => {
                    self.stop();
                    let _ = done.try_send(self.dir.as_deref().map_or(Ok(()), delete));
                }
            }
        }
        self.stop();
    }

    fn open(&mut self, id: u64, socket: &UnixStream) -> io::Result<()> {
        if (self.running.as_mut()).is_some_and(|r| !matches!(r.child.try_wait(), Ok(None))) {
            self.stop();
        }
        if self.running.is_none() {
            self.failure = None;
            let running = self.spawn()?;
            #[cfg(test)]
            {
                *self.helper.lock().unwrap() = Some((running.child.id(), running.dir.0.clone()));
            }
            self.running = Some(running);
        }
        let running = self.running.as_mut().expect("just started");
        running.pages.insert(id);
        send_socket(&running.control, socket)
    }

    fn spawn(&self) -> io::Result<Running> {
        let helper = helper_path()?;
        if let Some(dir) = &self.dir {
            chasm_core::os::private_dir().recursive(true).create(dir)?;
        }
        let dir = Runtime::create()?;
        // What the helper writes before it is ready, as the dynamic loader
        // does when a library is missing. This handle stays, as the helper
        // removes the directory when it exits.
        let stderr = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(dir.0.join("stderr"))?;
        let (control, theirs) = UnixStream::pair()?;
        let mut command = helper_command(&helper, &dir.0, theirs, stderr.try_clone()?)?;
        if let Some(store) = &self.dir {
            command.env("CHASM_WEBKIT_STORE", store);
        }
        let child = command.spawn().map_err(|e| {
            io::Error::new(e.kind(), format!("cannot run {}: {e}", helper.display()))
        })?;
        Ok(Running {
            child,
            control,
            dir,
            stderr,
            pages: HashSet::new(),
        })
    }

    fn closed(&mut self, id: u64, on_its_own: bool) {
        let Some(running) = &mut self.running else {
            return;
        };
        if !running.pages.remove(&id) {
            return;
        }
        if on_its_own {
            let start = Instant::now();
            while matches!(running.child.try_wait(), Ok(None)) && start.elapsed() < NOTICE {
                std::thread::sleep(Duration::from_millis(5));
            }
            if !matches!(running.child.try_wait(), Ok(None)) {
                return self.stop();
            }
        }
        if running.pages.is_empty() {
            self.stop()
        }
    }

    /// Ends the helper, and with it every page it shows, and waits until it
    /// is gone. One that ended by itself leaves the reason.
    fn stop(&mut self) {
        let Some(mut running) = self.running.take() else {
            return;
        };
        let ended = !matches!(running.child.try_wait(), Ok(None));
        let _ = running.control.shutdown(std::net::Shutdown::Write);
        let exit = reap(&mut running.child);
        if ended {
            // Its last words, sent before it exited.
            let _ = running.control.set_nonblocking(true);
            self.failure = Some(match protocol::read(&mut running.control) {
                Err(e) if e.kind() == io::ErrorKind::Other => e.to_string(),
                Ok(Some(Message::Ready)) | Ok(_) | Err(_) => {
                    startup_failure(&mut running.stderr, exit)
                }
            });
        }
        drop(running.dir);
        #[cfg(test)]
        self.helper.lock().unwrap().take();
    }
}

/// Hands `socket` to the helper listening on `control`.
fn send_socket(control: &UnixStream, socket: &UnixStream) -> io::Result<()> {
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
    let fds = [socket.as_fd()];
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    ancillary.push(SendAncillaryMessage::ScmRights(&fds));
    let page = [IoSlice::new(b"P")];
    sendmsg(control, &page, &mut ancillary, SendFlags::NOSIGNAL)?;
    Ok(())
}

/// Deletes the store in `dir`. WebKit's network process can outlast the
/// helper for a moment and write to it still, so it is moved aside first.
fn delete(dir: &Path) -> io::Result<()> {
    let aside = dir.with_extension("cleared");
    let gone = |result: io::Result<()>| match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    gone(std::fs::remove_dir_all(&aside))?;
    gone(std::fs::rename(dir, &aside))?;
    let start = Instant::now();
    loop {
        match gone(std::fs::remove_dir_all(&aside)) {
            Err(_) if start.elapsed() < NOTICE => std::thread::sleep(Duration::from_millis(20)),
            result => return result,
        }
    }
}
