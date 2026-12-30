//! What is typed in the app and not with chasmd, kept on disk while the
//! app starts itself again ([`crate::relaunch`]), the answers of a chat
//! that closes until its session's next one, and the comments of a window
//! that closes until the next: the composers' unsaved drafts, changes to
//! automations, actions chasmd hasn't acknowledged, answers being written to
//! an agent's questions, and comments on a worktree's changes.
//!
//! [`FILE`] in the channel's data directory holds it, private to the user
//! as the rest there. The next process takes it up: [`Actions`] the drafts
//! and actions, each chat and the changes panel their own once they open.
//! What was taken up leaves the file once chasmd or its view has it, and
//! the file goes with the last of it. A draft keeps the revision it was
//! edited from, so one changed elsewhere meanwhile shows as a conflict
//! rather than being overwritten.
//!
//! The comments of an open changes panel are in the file too, soon after
//! each change ([`keep_comments`]), so a crash loses none. It is replaced
//! whole, so one in the middle of that leaves the file before.
//!
//! What isn't kept holds the restart instead ([`crate::shell::Shell`]'s
//! `restart_blocker`). Answers to an agent's private forms are neither: a
//! chat drops them whenever the connection goes, and they are never
//! written to disk.
//!
//! Comments are kept for each machine apart, a server's under its
//! registration, and go with it. Drafts, actions and answers are only this
//! machine's.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use chasm_model::{ActionId, SessionId};
use chasm_protocol::{Action, Key};
use gpui::{App, AppContext as _, Context, Entity, Global};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actions::Actions;
use crate::actions::draft::DraftMachine;
use crate::changes::KeptComments;
use crate::chat::KeptAnswers;
use crate::hosts::{HostId, ServerId};
use crate::shell::AutomationDraft;
use crate::sync::SyncHub;

/// The file, in the channel's data directory.
pub const FILE: &str = "unsaved.json";

/// Where a [`FILE`] that couldn't be read is put aside.
const UNREADABLE: &str = "unsaved.unreadable.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Unsaved {
    pub drafts: Vec<DraftMachine>,
    /// Actions submitted and not acknowledged, oldest first, sent again
    /// under their IDs. Each is read on its own, as another build may not
    /// know one of them.
    pub acts: Vec<(ActionId, Value)>,
    pub answers: Vec<(SessionId, KeptAnswers)>,
    /// This machine's.
    pub comments: Option<KeptComments>,
    /// Each server's, by its [`ServerId`].
    pub server_comments: BTreeMap<String, KeptComments>,
    /// Unsaved changes to automations, with the host of each. One that
    /// another build wrote and this one can't read is left out.
    #[serde(deserialize_with = "readable")]
    pub automations: Vec<(String, AutomationDraft)>,
}

fn readable<'de, D: serde::Deserializer<'de>>(
    from: D,
) -> Result<Vec<(String, AutomationDraft)>, D::Error> {
    let all = Vec::<(String, Value)>::deserialize(from)?;
    let read = |(host, draft)| match serde_json::from_value(draft) {
        Ok(draft) => Some((host, draft)),
        Err(e) => {
            eprintln!("chasm-app: unsaved changes to an automation can't be read: {e}");
            None
        }
    };
    Ok(all.into_iter().filter_map(read).collect())
}

impl Unsaved {
    pub fn is_empty(&self) -> bool {
        self.drafts.is_empty()
            && self.acts.is_empty()
            && self.answers.is_empty()
            && self.comments.is_none()
            && self.server_comments.is_empty()
            && self.automations.is_empty()
    }

    fn comments(&self, host: &HostId) -> Option<&KeptComments> {
        match host {
            HostId::Local => self.comments.as_ref(),
            HostId::Remote(id) => self.server_comments.get(id.as_str()),
        }
    }

    pub fn take_comments(&mut self, host: &HostId) -> Option<KeptComments> {
        match host {
            HostId::Local => self.comments.take(),
            HostId::Remote(id) => self.server_comments.remove(id.as_str()),
        }
    }

    pub fn put_comments(&mut self, host: &HostId, comments: KeptComments) {
        match host {
            HostId::Local => self.comments = Some(comments),
            HostId::Remote(id) => {
                self.server_comments
                    .insert(id.as_str().to_owned(), comments);
            }
        }
    }
}

/// What the last process left that nothing here has taken over yet.
pub struct Kept {
    file: Arc<File>,
    left: Unsaved,
    /// The comments of the changes panels that are there, as last kept.
    shown: HashMap<HostId, KeptComments>,
    /// The file holds what [`save`] wrote for the next process, over what
    /// is left here.
    handed_on: bool,
    _subscriptions: Vec<gpui::Subscription>,
}

struct GlobalKept(Entity<Kept>);

impl Global for GlobalKept {}

/// Takes up what the last process kept in `data_dir`: after
/// [`Actions::init`], and before a window opens.
pub fn init(data_dir: &Path, cx: &mut App) {
    cx.set_global(crate::closing::WindowHooks {
        save_closing: |window, cx| save_closing(crate::shell::typed_in(window, cx), cx),
        leave_typed: crate::shell::leave_typed,
        held: crate::app_window::held,
    });
    cx.set_global(crate::chat::AnswerStore {
        take: take_answers,
        leave: leave_answers,
    });
    cx.set_global(crate::changes::CommentStore {
        keep_now: keep_comments_now,
    });
    let left = read(data_dir);
    let acts: Vec<(ActionId, Action)> = (left.acts.iter())
        .filter_map(|(id, action)| {
            let bytes = serde_json::to_vec(action).ok()?;
            Some((*id, chasm_protocol::wire::from_json_slice(&bytes).ok()?))
        })
        .collect();
    let actions = Actions::global(cx);
    let hub = SyncHub::global(cx);
    let drafts = left.drafts.clone();
    let kept = cx.new(|cx| Kept {
        file: Arc::new(File {
            dir: data_dir.to_owned(),
            latest: AtomicU64::new(0),
            holds: Mutex::new(None),
        }),
        left,
        shown: HashMap::new(),
        handed_on: false,
        _subscriptions: vec![
            cx.observe(&actions, |this: &mut Kept, _, cx| this.settle(cx)),
            cx.observe(&hub, |this: &mut Kept, _, cx| this.settle(cx)),
        ],
    });
    cx.set_global(GlobalKept(kept));
    if !drafts.is_empty() || !acts.is_empty() {
        actions.update(cx, |a, cx| a.restore(drafts, acts, cx));
    }
}

fn read(dir: &Path) -> Unsaved {
    let path = dir.join(FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) => {
            if err.kind() != io::ErrorKind::NotFound {
                eprintln!("chasm-app: read {}: {err}", path.display());
            }
            return Unsaved::default();
        }
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        eprintln!("chasm-app: {} can't be read: {err}", path.display());
        let _ = std::fs::rename(&path, dir.join(UNREADABLE));
        Unsaved::default()
    })
}

/// [`FILE`] as this process writes it, some of it off the main thread.
struct File {
    dir: PathBuf,
    /// The last version asked for.
    latest: AtomicU64,
    /// What it holds, once written here: nothing if there is none.
    holds: Mutex<Option<Vec<u8>>>,
}

impl File {
    /// The number of a version that replaces those before it.
    fn version(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Has the file hold `unsaved`, unless it does or a later version was
    /// asked for.
    fn write(&self, version: u64, unsaved: &Unsaved) -> io::Result<()> {
        let bytes = match unsaved.is_empty() {
            true => Vec::new(),
            false => serde_json::to_vec(unsaved).map_err(io::Error::other)?,
        };
        let mut holds = self.holds.lock().unwrap_or_else(PoisonError::into_inner);
        if version < self.latest.load(Ordering::SeqCst) || holds.as_ref() == Some(&bytes) {
            return Ok(());
        }
        *holds = None;
        if !bytes.is_empty() {
            chasm_run::session_dir::write_atomic(&self.dir, FILE, &bytes)?;
        } else if let Err(err) = std::fs::remove_file(self.dir.join(FILE))
            && err.kind() != io::ErrorKind::NotFound
        {
            return Err(err);
        }
        *holds = Some(bytes);
        Ok(())
    }

    /// [`Self::write`], with a failure in the log.
    fn keep(&self, version: u64, unsaved: &Unsaved) {
        if let Err(err) = self.write(version, unsaved) {
            eprintln!("chasm-app: save {}: {err}", self.dir.join(FILE).display());
        }
    }
}

fn global(cx: &App) -> Option<Entity<Kept>> {
    cx.try_global::<GlobalKept>().map(|g| g.0.clone())
}

/// The answers left for a chat of `session`, which has them from now on.
fn take_answers(session: SessionId, cx: &mut App) -> Option<KeptAnswers> {
    global(cx)?.update(cx, |this, _| {
        let at = this.left.answers.iter().position(|(s, _)| *s == session)?;
        let (_, answers) = this.left.answers.remove(at);
        this.rewrite();
        Some(answers)
    })
}

/// Leaves `answers` for the next chat of `session`, in this process or
/// another.
fn leave_answers(session: SessionId, answers: KeptAnswers, cx: &mut App) {
    let Some(kept) = global(cx) else {
        return;
    };
    kept.update(cx, |this, _| {
        this.left.answers.retain(|(s, _)| *s != session);
        this.left.answers.push((session, answers));
        this.rewrite();
    });
}

/// The comments left for the changes panel of `host`, which has them from
/// now on.
pub fn take_comments(host: &HostId, cx: &mut App) -> Option<KeptComments> {
    global(cx)?.update(cx, |this, _| {
        let comments = this.left.take_comments(host)?;
        // They stay in the file, though nothing has changed yet.
        this.shown.insert(host.clone(), comments.clone());
        Some(comments)
    })
}

/// The changes to the automations of `host` left for the window, which has
/// them from now on.
pub fn take_automations(host: &HostId, cx: &mut App) -> Vec<AutomationDraft> {
    let Some(kept) = global(cx) else {
        return Vec::new();
    };
    kept.update(cx, |this, _| {
        let host = host.to_string();
        let (drafts, others) = std::mem::take(&mut this.left.automations)
            .into_iter()
            .partition::<Vec<_>, _>(|(of, _)| *of == host);
        this.left.automations = others;
        if !drafts.is_empty() {
            this.rewrite();
        }
        drafts.into_iter().map(|(_, draft)| draft).collect()
    })
}

/// Leaves `drafts`, unsaved changes to automations with the host of each, for
/// the next window, in this process or another.
pub fn leave_automations(drafts: Vec<(String, AutomationDraft)>, cx: &mut App) {
    if let Some(kept) = global(cx).filter(|_| !drafts.is_empty()) {
        kept.update(cx, |this, _| {
            let left = &mut this.left.automations;
            left.retain(|(_, d)| !drafts.iter().any(|(_, new)| new.id == d.id));
            left.extend(drafts);
            this.rewrite();
        });
    }
}

/// Has the file hold what the changes panel of `host` has of comments now,
/// should the app end before it closes.
pub fn keep_comments(host: &HostId, comments: Option<KeptComments>, cx: &mut App) {
    if let Some((file, version, all)) = show_comments(host, comments, cx) {
        cx.background_spawn(async move { file.keep(version, &all) })
            .detach();
    }
}

/// [`keep_comments`], done once this returns.
pub fn keep_comments_now(host: &HostId, comments: Option<KeptComments>, cx: &mut App) {
    show_comments(host, comments, cx);
    if let Some(kept) = global(cx) {
        kept.read(cx).rewrite();
    }
}

/// Takes what the changes panel of `host` has of comments now, and gives
/// what the file is to hold then, if that is another.
fn show_comments(
    host: &HostId,
    comments: Option<KeptComments>,
    cx: &mut App,
) -> Option<(Arc<File>, u64, Unsaved)> {
    global(cx)?.update(cx, |this, _| {
        // Older than the panel's.
        let left = this.left.take_comments(host);
        if left.is_none() && this.shown.get(host) == comments.as_ref() {
            return None;
        }
        match comments {
            Some(comments) => this.shown.insert(host.clone(), comments),
            None => this.shown.remove(host),
        };
        if this.handed_on {
            return None;
        }
        Some((this.file.clone(), this.file.version(), this.all()))
    })
}

/// Leaves what the changes panel of `host` has of comments, as its window
/// closes, for the next one, in this process or another.
pub fn leave_comments(host: &HostId, comments: Option<KeptComments>, cx: &mut App) {
    if let Some(kept) = global(cx) {
        kept.update(cx, |this, _| {
            this.shown.remove(host);
            this.left.take_comments(host);
            if let Some(comments) = comments {
                this.left.put_comments(host, comments);
            }
            this.rewrite();
        });
    }
}

/// Drops the comments left for `server`, which isn't registered any more,
/// or is another machine now.
pub fn forget_server(server: &ServerId, cx: &mut App) {
    leave_comments(&HostId::Remote(server.clone()), None, cx);
}

/// Whether the changes panel of `host` was open, with comments to take up.
pub fn comments_were_open(host: &HostId, cx: &App) -> bool {
    global(cx).is_some_and(|k| (k.read(cx).left.comments(host)).is_some_and(|c| c.open))
}

/// Writes all that is typed now and not with chasmd, for the next process:
/// `views` is what the window's chats and changes panel hold. Without
/// `drafts`, the composers' unsaved edits are left out.
pub fn save(views: Unsaved, drafts: bool, cx: &mut App) -> io::Result<()> {
    let Some(kept) = global(cx) else {
        return Ok(());
    };
    let mut all = with_the_rest(views, kept.read(cx), cx);
    if !drafts {
        all.drafts.clear();
    }
    kept.read(cx).write(&all)?;
    kept.update(cx, |this, _| this.handed_on = true);
    Ok(())
}

/// Keeps what is typed as [`save`] does when the window holding `views`
/// closes: the next window takes it up, in this process or another.
pub fn save_closing(views: Unsaved, cx: &mut App) -> io::Result<()> {
    let Some(kept) = global(cx) else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    let all = with_the_rest(views, kept.read(cx), cx);
    kept.read(cx).write(&all)?;
    kept.update(cx, |this, _| {
        this.left = all;
        this.shown.clear();
    });
    Ok(())
}

/// `views` with the drafts and actions, and what no view took up yet.
fn with_the_rest(mut views: Unsaved, kept: &Kept, cx: &App) -> Unsaved {
    if let Some(actions) = Actions::try_global(cx) {
        (views.drafts, views.acts) = actions.read(cx).to_keep(cx);
    }
    let open: Vec<SessionId> = views.answers.iter().map(|(s, _)| *s).collect();
    let untaken = (kept.left.answers.iter()).filter(|(s, _)| !open.contains(s));
    views.answers.extend(untaken.cloned());
    let open: Vec<_> = views
        .automations
        .iter()
        .map(|(_, d)| d.id.clone())
        .collect();
    let untaken = (kept.left.automations.iter()).filter(|(_, d)| !open.contains(&d.id));
    views.automations.extend(untaken.cloned());
    if views.comments.is_none() {
        views.comments = kept.left.comments.clone();
    }
    for (server, comments) in &kept.left.server_comments {
        (views.server_comments.entry(server.clone())).or_insert_with(|| comments.clone());
    }
    let none = KeptComments::default();
    views.comments.take_if(|comments| *comments == none);
    (views.server_comments).retain(|_, comments| *comments != none);
    views
}

/// Puts the file back to what is left to take up, as when the restart it
/// was written for doesn't happen and this process keeps the rest.
pub fn unsave(cx: &mut App) {
    if let Some(kept) = global(cx) {
        kept.update(cx, |this, _| {
            this.handed_on = false;
            this.rewrite();
        });
    }
}

impl Kept {
    /// What the file is to hold: what is left and what the panels show.
    fn all(&self) -> Unsaved {
        let mut all = self.left.clone();
        for (host, comments) in &self.shown {
            all.put_comments(host, comments.clone());
        }
        all
    }

    fn write(&self, unsaved: &Unsaved) -> io::Result<()> {
        self.file.write(self.file.version(), unsaved)
    }

    fn rewrite(&self) {
        if !self.handed_on {
            self.file.keep(self.file.version(), &self.all());
        }
    }

    /// Drops what chasmd has by now, and what belonged to a session that
    /// is gone.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.left.is_empty() || self.handed_on {
            return;
        }
        let actions = Actions::global(cx);
        let hub = SyncHub::global(cx);
        let gone: HashMap<SessionId, bool> = {
            let hub = hub.read(cx);
            let index = (hub.index()).filter(|_| hub.state().can_act());
            let sessions = (self.left.drafts.iter().map(DraftMachine::session))
                .chain(self.left.answers.iter().map(|(s, _)| *s));
            sessions
                .map(|id| {
                    let gone = index.is_some_and(|i| !i.contains_key(&Key::Session { id }));
                    (id, gone)
                })
                .collect()
        };
        let before = (
            self.left.drafts.len(),
            self.left.acts.len(),
            self.left.answers.len(),
        );
        {
            let actions = actions.read(cx);
            (self.left.drafts).retain(|d| !gone[&d.session()] && actions.still_unsaved(d));
            let pending = hub.read(cx).pending();
            self.left
                .acts
                .retain(|(id, _)| pending.iter().any(|(p, _)| p == id));
        }
        self.left.answers.retain(|(session, _)| !gone[session]);
        let after = (
            self.left.drafts.len(),
            self.left.acts.len(),
            self.left.answers.len(),
        );
        if before == after {
            return;
        }
        self.rewrite();
        let gone: Vec<_> = gone.into_iter().filter(|(_, g)| *g).collect();
        if !gone.is_empty() {
            actions.update(cx, |a, _| {
                for (session, _) in gone {
                    a.forget(session);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests;
