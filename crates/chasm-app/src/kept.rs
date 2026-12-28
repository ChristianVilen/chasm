//! What is typed in the app and not with chasmd, kept on disk while the
//! app starts itself again ([`crate::relaunch`]), and the answers of a
//! chat that closes until its session's next one: the composers' unsaved
//! drafts, changes to automations, actions chasmd hasn't acknowledged, answers being written to an
//! agent's questions, and comments on a worktree's changes.
//!
//! [`FILE`] in the channel's data directory holds it, private to the user
//! as the rest there. The next process takes it up: [`Actions`] the drafts
//! and actions, each chat and the changes panel their own once they open.
//! What was taken up leaves the file once chasmd or its view has it, and
//! the file goes with the last of it. A draft keeps the revision it was
//! edited from, so one changed elsewhere meanwhile shows as a conflict
//! rather than being overwritten.
//!
//! What isn't kept holds the restart instead ([`crate::shell::Shell`]'s
//! `restart_blocker`). Answers to an agent's private forms are neither: a
//! chat drops them whenever the connection goes, and they are never
//! written to disk.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use chasm_model::{ActionId, SessionId};
use chasm_protocol::{Action, Key};
use gpui::{App, AppContext as _, Context, Entity, Global};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::actions::Actions;
use crate::actions::draft::DraftMachine;
use crate::changes::KeptComments;
use crate::chat::KeptAnswers;
use crate::hosts::HostId;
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
    pub comments: Option<KeptComments>,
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
            && self.automations.is_empty()
    }
}

/// What the last process left that nothing here has taken over yet.
pub struct Kept {
    dir: PathBuf,
    left: Unsaved,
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
    let left = read(data_dir);
    let acts: Vec<(ActionId, Action)> = (left.acts.iter())
        .filter_map(|(id, action)| Some((*id, serde_json::from_value(action.clone()).ok()?)))
        .collect();
    let actions = Actions::global(cx);
    let hub = SyncHub::global(cx);
    let drafts = left.drafts.clone();
    let kept = cx.new(|cx| Kept {
        dir: data_dir.to_owned(),
        left,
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

fn write(dir: &Path, unsaved: &Unsaved) -> io::Result<()> {
    if unsaved.is_empty() {
        return match std::fs::remove_file(dir.join(FILE)) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    }
    let bytes = serde_json::to_vec(unsaved).map_err(io::Error::other)?;
    chasm_run::session_dir::write_atomic(dir, FILE, &bytes)
}

fn global(cx: &App) -> Option<Entity<Kept>> {
    cx.try_global::<GlobalKept>().map(|g| g.0.clone())
}

/// The answers left for a chat of `session`, which has them from now on.
pub fn take_answers(session: SessionId, cx: &mut App) -> Option<KeptAnswers> {
    global(cx)?.update(cx, |this, _| {
        let at = this.left.answers.iter().position(|(s, _)| *s == session)?;
        let (_, answers) = this.left.answers.remove(at);
        this.rewrite();
        Some(answers)
    })
}

/// Leaves `answers` for the next chat of `session`, in this process or
/// another.
pub fn leave_answers(session: SessionId, answers: KeptAnswers, cx: &mut App) {
    let Some(kept) = global(cx) else {
        return;
    };
    kept.update(cx, |this, _| {
        this.left.answers.retain(|(s, _)| *s != session);
        this.left.answers.push((session, answers));
        this.rewrite();
    });
}

/// The comments left for the changes panel, which has them from now on.
pub fn take_comments(cx: &mut App) -> Option<KeptComments> {
    global(cx)?.update(cx, |this, _| {
        let comments = this.left.comments.take()?;
        this.rewrite();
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

/// Whether the changes panel was open, with comments to take up.
pub fn comments_were_open(cx: &App) -> bool {
    global(cx)
        .is_some_and(|k| (k.read(cx).left.comments.as_ref()).is_some_and(|comments| comments.open))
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
    write(&kept.read(cx).dir, &all)?;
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
    write(&kept.read(cx).dir, &all)?;
    kept.update(cx, |this, _| this.left = all);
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
    fn rewrite(&self) {
        if self.handed_on {
            return;
        }
        if let Err(err) = write(&self.dir, &self.left) {
            eprintln!("chasm-app: save {}: {err}", self.dir.join(FILE).display());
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
