//! Commit hashes in a reply, short or full, as links that open the commit
//! in the changes panel.
//!
//! A hash links once git has found the one commit it names in the
//! repository of the chat's worktree, on any branch or none, asked of the
//! server where the chat is on one; until then,
//! and for whatever else looks like a hash, it is plain text. Every chat
//! shares one [`CommitProbe`], which looks up off the main thread what
//! chats ask about, all of a frame's at once, and notifies its observers
//! when an answer changes what links.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use chasm_catalog::Tools;
use chasm_protocol::{FetchBody, FetchReq, HistoryCommit, MAX_NAMED_COMMITS, WorktreeRef};
use chasm_ui::inline_text::{Link, LinkAction};
use chasm_worktree::history::{self, Commit};
use gpui::{
    App, AppContext as _, Context, Entity, Global, Pixels, Point, SharedString, Task, WeakEntity,
};
use markup::file_links::{SHORT_HASH, is_commit_hash};

use super::ChatView;
use crate::changes::CommitMenu;
use crate::hosts::{HostId, HostRegistry};

/// How long a commit found stands before asking looks again: only pruning
/// the repository, or another commit with a like hash, changes it.
const FOUND_FRESH: Duration = Duration::from_secs(300);
/// How long none found stands. A fetch may bring the commit.
const MISSING_FRESH: Duration = Duration::from_secs(30);
/// The most hashes looked up at once.
const BATCH: usize = MAX_NAMED_COMMITS;
/// Answers kept of a repository before stale ones are dropped.
const KEPT: usize = 4096;
/// How long git may take over a batch.
const DEADLINE: Duration = Duration::from_secs(10);
/// So many digits begin one object's hash at most, in practice.
const UNAMBIGUOUS: usize = 16;

/// The chat asks its host to show `commit` in the changes panel.
pub struct OpenCommit {
    pub worktree: WorktreeRef,
    pub commit: HistoryCommit,
}

impl gpui::EventEmitter<OpenCommit> for ChatView {}

/// The chat asks its host for the menu of a commit it names, at a point in
/// window coordinates.
pub struct CommitMenuRequested {
    pub menu: CommitMenu,
    pub at: Point<Pixels>,
}

impl gpui::EventEmitter<CommitMenuRequested> for ChatView {}

/// The shared probe; it notifies when a hash is found to name a commit, or
/// one it found is gone.
pub(crate) struct CommitProbe {
    commits: Commits,
}

/// A handle to the probe's answers that link resolvers keep.
#[derive(Clone)]
pub(crate) struct Commits(Rc<RefCell<Answers>>);

struct Answers {
    /// By the worktree asked about, then by hash as written.
    known: HashMap<Place, HashMap<String, Answer>>,
    asking: HashSet<Ask>,
    ask: async_channel::Sender<Ask>,
}

/// A worktree and the machine it is on.
type Place = (HostId, WorktreeRef);
type Ask = (Place, String);

struct Answer {
    commit: Option<Rc<HistoryCommit>>,
    at: Instant,
}

impl Answer {
    fn stale(&self) -> bool {
        let fresh = match self.commit {
            Some(_) => FOUND_FRESH,
            None => MISSING_FRESH,
        };
        self.at.elapsed() >= fresh
    }
}

struct GlobalProbe(Entity<CommitProbe>);

impl Global for GlobalProbe {}

impl CommitProbe {
    pub(crate) fn global(cx: &mut App) -> Entity<Self> {
        if let Some(g) = cx.try_global::<GlobalProbe>() {
            return g.0.clone();
        }
        let probe = cx.new(Self::new);
        cx.set_global(GlobalProbe(probe.clone()));
        probe
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let (ask, asked) = async_channel::unbounded::<Ask>();
        cx.spawn(async move |this, cx| {
            while let Ok(first) = asked.recv().await {
                let mut batch = vec![first];
                while batch.len() < BATCH
                    && let Ok(ask) = asked.try_recv()
                {
                    batch.push(ask);
                }
                let mut places: HashMap<Place, Vec<String>> = HashMap::new();
                for (place, hash) in batch {
                    places.entry(place).or_default().push(hash);
                }
                let (here, there): (Vec<_>, Vec<_>) =
                    (places.into_iter()).partition(|((host, _), _)| host.is_local());
                let asked = this.update(cx, |_, cx| {
                    for (place, hashes) in there {
                        Self::ask_server(place, hashes, cx);
                    }
                });
                if asked.is_err() {
                    break;
                }
                if here.is_empty() {
                    continue;
                }
                let read = cx.background_spawn(async move { read(here) }).await;
                let kept = this.update(cx, |this, cx| {
                    if this.commits.learn(read) {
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
            commits: Commits(Rc::new(RefCell::new(Answers {
                known: HashMap::new(),
                asking: HashSet::new(),
                ask,
            }))),
        }
    }

    /// Asks a server about the hashes in its worktree, on its own so that a
    /// slow server doesn't hold up other answers.
    fn ask_server(place: Place, hashes: Vec<String>, cx: &mut Context<Self>) {
        let found = lookup_on(&place.0, place.1.clone(), hashes.clone(), cx);
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                if this.commits.learn(vec![(place, hashes, found)]) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn commits(&self) -> Commits {
        self.commits.clone()
    }
}

/// What git answers about hashes in the worktree; none where it couldn't be
/// asked.
type Read = (Place, Vec<String>, Option<Vec<Option<HistoryCommit>>>);

/// Looks up hashes in worktrees of this machine, in one go for each.
fn read(places: Vec<(Place, Vec<String>)>) -> Vec<Read> {
    (places.into_iter())
        .map(|(place, hashes)| {
            let found = lookup(Path::new(&place.1.path), &hashes);
            (place, hashes, found)
        })
        .collect()
}

/// The commits `hashes`, at most [`MAX_NAMED_COMMITS`], name in the
/// repository of `worktree` on `host`; none if it can't tell.
pub(crate) fn lookup_on(
    host: &HostId,
    worktree: WorktreeRef,
    hashes: Vec<String>,
    cx: &mut App,
) -> Task<Option<Vec<Option<HistoryCommit>>>> {
    if host.is_local() {
        return cx.background_spawn(async move { lookup(Path::new(&worktree.path), &hashes) });
    }
    let hub = HostRegistry::try_global(cx)
        .and_then(|registry| Some(registry.read(cx).entry(host)?.hub().clone()));
    let Some(hub) = hub else {
        return Task::ready(None);
    };
    let asked = hashes.len();
    let (done, answer) = async_channel::bounded(1);
    hub.update(cx, |hub, cx| {
        let me = cx.weak_entity();
        let what = FetchReq::NamedCommits { worktree, hashes };
        hub.fetch_then(what, me, move |_, _, body, _| {
            let _ = done.try_send(body);
        })
    });
    cx.background_spawn(async move {
        match answer.recv().await {
            Ok(Ok(FetchBody::NamedCommits { commits })) if commits.len() == asked => Some(commits),
            _ => None,
        }
    })
}

/// The commits `hashes` name in the repository of the worktree at `root`;
/// none if git can't tell. Runs git, so never on the main thread.
pub(crate) fn lookup(root: &Path, hashes: &[String]) -> Option<Vec<Option<HistoryCommit>>> {
    let by = Instant::now() + DEADLINE;
    let found = history::lookup(&Tools::inherit(), root, hashes, by).ok()?;
    Some(found.into_iter().map(|c| c.map(commit)).collect())
}

fn commit(c: Commit) -> HistoryCommit {
    HistoryCommit {
        oid: c.oid,
        parents: c.parents,
        subject: c.subject,
        body: c.body,
        body_cut: c.body_cut,
        author: c.author,
        authored_ms: c.authored_ms,
        committed_ms: c.committed_ms,
        turn: None,
        pushed: false,
        cut_off: false,
    }
}

impl Commits {
    /// The commit `hash` names in the repository of the worktree at
    /// `place`, if known; asks for it when it isn't, or the answer is stale.
    fn find(&self, place: &Place, hash: &str) -> Option<Rc<HistoryCommit>> {
        let mut answers = self.0.borrow_mut();
        let known = answers.known.get(place);
        let answer = known.and_then(|known| known.get(hash));
        let commit = answer.and_then(|a| a.commit.clone());
        if answer.is_some_and(|a| !a.stale()) {
            return commit;
        }
        // While a reply streams in, its hashes grow: what their start was
        // found to name tells, without asking about each length.
        if let (None, Some(known)) = (answer, known) {
            let starts = (SHORT_HASH..hash.len()).rev();
            for (len, start) in starts.filter_map(|len| Some((len, known.get(&hash[..len])?))) {
                match &start.commit {
                    _ if start.stale() => {}
                    Some(commit) => {
                        return (commit.oid.starts_with(hash)).then(|| commit.clone());
                    }
                    None if len >= UNAMBIGUOUS => return None,
                    // It may be what several hashes start with.
                    None => {}
                }
            }
        }
        let ask = (place.clone(), hash.to_owned());
        if answers.asking.insert(ask.clone()) {
            answers.ask.try_send(ask).ok();
        }
        commit
    }

    /// Takes the answers `read`; whether one changed what links.
    fn learn(&self, read: Vec<Read>) -> bool {
        let mut answers = self.0.borrow_mut();
        let mut changed = false;
        for (place, hashes, found) in read {
            for hash in &hashes {
                answers.asking.remove(&(place.clone(), hash.clone()));
            }
            let known = answers.known.entry(place).or_default();
            if known.len() + hashes.len() > KEPT {
                known.retain(|_, answer| !answer.stale());
            }
            // Where git couldn't tell, what was known stands.
            let found = found.map(|found| found.into_iter().map(|c| c.map(Rc::new)).collect());
            let found: Vec<_> = found.unwrap_or_else(|| {
                let was = |hash| known.get(hash).and_then(|a: &Answer| a.commit.clone());
                hashes.iter().map(was).collect()
            });
            let at = Instant::now();
            for (hash, commit) in hashes.into_iter().zip(found) {
                let now = commit.is_some();
                let was = known.insert(hash, Answer { commit, at });
                changed |= was.is_some_and(|a| a.commit.is_some()) != now;
            }
        }
        changed
    }

    /// Links `text`, inline code or, if `plain`, a word of plain text, if
    /// it is the hash of a commit in the repository of the worktree at
    /// `place`.
    pub(super) fn link(
        &self,
        text: &str,
        plain: bool,
        place: &Place,
        chat: &WeakEntity<ChatView>,
    ) -> Option<Link> {
        if !is_commit_hash(text, plain) {
            return None;
        }
        let commit = self.find(place, text)?;
        Some(commit_link(commit, place.1.clone(), chat.clone()))
    }

    /// Makes every answer stale, as time passing does.
    #[cfg(test)]
    fn age(&self) {
        for answer in self
            .0
            .borrow_mut()
            .known
            .values_mut()
            .flat_map(HashMap::values_mut)
        {
            answer.at -= FOUND_FRESH;
        }
    }
}

/// Opens `commit` in the changes panel, with its menu on a right-click.
fn commit_link(
    commit: Rc<HistoryCommit>,
    worktree: WorktreeRef,
    chat: WeakEntity<ChatView>,
) -> Link {
    let tip: SharedString = match commit.subject.as_str() {
        "" => "No message".into(),
        subject => subject.to_owned().into(),
    };
    let menu = {
        let (commit, worktree, chat) = (commit.clone(), worktree.clone(), chat.clone());
        Box::new(move |at, _: &mut gpui::Window, cx: &mut App| {
            let menu = CommitMenu::named(worktree.clone(), &commit);
            chat.update(cx, |_, cx| cx.emit(CommitMenuRequested { menu, at }))
                .ok();
        })
    };
    Link::Action(Rc::new(LinkAction {
        shift: false,
        target: commit.oid.clone().into(),
        open: Box::new(move |_, cx| {
            let open = OpenCommit {
                worktree: worktree.clone(),
                commit: (*commit).clone(),
            };
            chat.update(cx, |_, cx| cx.emit(open)).ok();
        }),
        tooltip: Box::new(move |_, cx| crate::tooltip::text(tip.clone(), cx)),
        menu: Some(menu),
    }))
}

#[cfg(test)]
#[path = "tests/commit_links.rs"]
mod tests;
