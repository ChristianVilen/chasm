//! Whether paths that chats name are regular files, as last read.
//!
//! Every chat shares one [`PathProbe`]. Asking about a path never touches
//! the disk on the main thread: an unknown path reads as unknown while a
//! background task reads it, batched with others asked meanwhile, and the
//! probe notifies its observers when an answer changes what is known. An
//! answer older than [`FRESH`] is read again the next time the path is
//! asked about, keeping the old answer until then, so files written after
//! a chat named them, or removed since, show up as such.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, Global};

/// How long an answer stands before asking reads the path again.
const FRESH: Duration = Duration::from_secs(5);
/// The most paths read in one batch.
const BATCH: usize = 256;
/// Answers kept before stale ones are dropped.
const KEPT: usize = 4096;

/// The shared probe; it notifies when a path is found to be a file, or a
/// file it found is gone.
pub(crate) struct PathProbe {
    probe: Probe,
}

/// A handle to the probe's answers that link resolvers keep.
#[derive(Clone)]
pub(crate) struct Probe(Rc<RefCell<Answers>>);

struct Answers {
    known: HashMap<Check, (bool, Instant)>,
    asking: HashSet<Check>,
    ask: async_channel::Sender<Check>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Check {
    File(PathBuf),
    /// Would the file finder list this path in a plain folder?
    Listed {
        root: PathBuf,
        relative: String,
    },
}

impl Check {
    fn read(&self) -> bool {
        match self {
            Self::File(path) => path.is_file(),
            Self::Listed { root, relative } => {
                // Like files::walk, don't descend through directory symlinks.
                let mut path = root.clone();
                let mut parts = Path::new(relative).components().peekable();
                while let Some(part) = parts.next() {
                    let std::path::Component::Normal(name) = part else {
                        return false;
                    };
                    if name.as_encoded_bytes().starts_with(b".") {
                        return false;
                    }
                    path.push(name);
                    let Ok(meta) = path.symlink_metadata() else {
                        return false;
                    };
                    if parts.peek().is_none() {
                        return !meta.is_dir();
                    }
                    if !meta.is_dir() {
                        return false;
                    }
                }
                false
            }
        }
    }
}

struct GlobalProbe(Entity<PathProbe>);

impl Global for GlobalProbe {}

impl PathProbe {
    pub(crate) fn global(cx: &mut App) -> Entity<Self> {
        if let Some(g) = cx.try_global::<GlobalProbe>() {
            return g.0.clone();
        }
        let probe = cx.new(Self::new);
        cx.set_global(GlobalProbe(probe.clone()));
        probe
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let (ask, asked) = async_channel::unbounded::<Check>();
        cx.spawn(async move |this, cx| {
            while let Ok(first) = asked.recv().await {
                let mut batch = vec![first];
                while batch.len() < BATCH
                    && let Ok(path) = asked.try_recv()
                {
                    batch.push(path);
                }
                let read = cx
                    .background_spawn(async move {
                        (batch.into_iter())
                            .map(|path| {
                                let file = path.read();
                                (path, file)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                let kept = this.update(cx, |this, cx| {
                    if this.probe.learn(read) {
                        cx.notify();
                    }
                });
                if kept.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            probe: Probe(Rc::new(RefCell::new(Answers {
                known: HashMap::new(),
                asking: HashSet::new(),
                ask,
            }))),
        }
    }

    pub(crate) fn probe(&self) -> Probe {
        self.probe.clone()
    }
}

impl Probe {
    /// Whether `path` is a regular file, if known; asks for it when it
    /// isn't, or the answer is stale.
    pub(crate) fn is_file(&self, path: &Path) -> Option<bool> {
        self.answer(Check::File(path.to_owned()))
    }

    /// Check just a cited path in a folder without listing the whole tree.
    pub(super) fn listed(&self, root: &Path, relative: &str) -> bool {
        if relative.len() > 4096 {
            return false;
        }
        self.answer(Check::Listed {
            root: root.to_owned(),
            relative: relative.to_owned(),
        }) == Some(true)
    }

    fn answer(&self, path: Check) -> Option<bool> {
        let mut answers = self.0.borrow_mut();
        let known = answers.known.get(&path).copied();
        let stale = known.is_none_or(|(_, at)| at.elapsed() >= FRESH);
        if stale && answers.asking.insert(path.clone()) {
            answers.ask.try_send(path).ok();
        }
        known.map(|(file, _)| file)
    }

    /// Takes the answers `read`; whether one changed what links.
    fn learn(&self, read: Vec<(Check, bool)>) -> bool {
        let mut answers = self.0.borrow_mut();
        let now = Instant::now();
        if answers.known.len() + read.len() > KEPT {
            answers.known.retain(|_, (_, at)| now - *at < FRESH);
        }
        let mut changed = false;
        for (path, file) in read {
            answers.asking.remove(&path);
            let was = answers.known.insert(path, (file, now)).map(|(f, _)| f);
            // A path not yet known links nothing, as a missing one does.
            changed |= was.unwrap_or(false) != file;
        }
        changed
    }
}

#[cfg(test)]
impl Probe {
    /// Makes every answer stale, as time passing does.
    pub(crate) fn age(&self) {
        for (_, at) in self.0.borrow_mut().known.values_mut() {
            *at -= FRESH;
        }
    }
}
