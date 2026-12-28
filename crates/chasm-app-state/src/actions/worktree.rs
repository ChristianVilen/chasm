//! A worktree's first prompt can be queued after the source chat is gone.

use std::time::Instant;

use chasm_client::View;
use chasm_model::{ActionId, Attachment, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, Key, Rejection, Row, Topic, WorktreeOpRow, WorktreeStage,
};
use gpui::{Context, EventEmitter, Subscription};

use super::{Actions, draft};
use crate::sync::{Lease, SyncHub};

pub(super) struct Launch {
    source: SessionId,
    sent: draft::Body,
    /// What the new session's agent is asked first.
    prompt: (String, Vec<Attachment>),
    /// The chat it was sent from still shows it, and says when the new
    /// session's has taken its place ([`Actions::let_go_used`]).
    in_chat: bool,
    index: Lease,
    _observe: Subscription,
}

/// How far a blank session another was started from is on its way out.
pub(super) enum Retiring {
    /// Its chat still shows the draft the other was started with.
    Shown(draft::Body),
    /// Its emptied draft is being saved.
    Saving,
    /// The `Archive` is sent.
    Archiving(ActionId),
}

pub struct Finished {
    pub id: ActionId,
    pub outcome: Outcome,
}

impl EventEmitter<Finished> for Actions {}

pub enum Outcome {
    Started(SessionId),
    Existing(String),
    Failed { message: String, stopped: bool },
}

pub fn operation<'a>(hub: &'a SyncHub, index: &Lease, id: ActionId) -> Option<&'a WorktreeOpRow> {
    let (View::Index(rows), _) = hub.view(index)? else {
        return None;
    };
    match rows.get(&Key::WorktreeOp { id })? {
        Row::WorktreeOp(row) => Some(row),
        _ => None,
    }
}

impl Launch {
    /// A session in the operation row means the prompt is queued, even
    /// while setup continues. A fast create may only be seen in its reply.
    fn outcome(&self, hub: &SyncHub, id: ActionId, reply: Option<&ActResult>) -> Option<Outcome> {
        if let Some(session) = operation(hub, &self.index, id).and_then(|row| row.session) {
            return Some(Outcome::Started(session));
        }
        Some(match reply? {
            ActResult::Done {
                created: Some(Created::Worktree { path, session, .. }),
                ..
            } => match session {
                Some(session) => Outcome::Started(*session),
                None => Outcome::Existing(path.clone()),
            },
            ActResult::Done { .. } => Outcome::Failed {
                message: "Nothing was started.".into(),
                stopped: false,
            },
            ActResult::Rejected {
                reason: Rejection::WorktreeFailed(failure),
            } => Outcome::Failed {
                message: failure.message.clone(),
                stopped: failure.stage == WorktreeStage::Stopped,
            },
            ActResult::Rejected { reason } => Outcome::Failed {
                message: draft::describe(reason),
                stopped: false,
            },
        })
    }
}

impl Actions {
    pub fn launch_worktree(
        &mut self,
        source: SessionId,
        action: Action,
        cx: &mut Context<Self>,
    ) -> ActionId {
        // Keep the exact draft, including whitespace trimmed from the prompt.
        let sent = self.machine(source).body().clone();
        let prompt = match &action {
            Action::CreateWorktree {
                prompt,
                attachments,
                ..
            } => (prompt.clone().unwrap_or_default(), attachments.clone()),
            _ => Default::default(),
        };
        let (id, index) = self.hub.update(cx, |hub, cx| {
            (hub.act(action), hub.acquire(Topic::Index {}, cx))
        });
        let observe = cx.observe(index.cell(), move |this, _, cx| {
            this.finish_launch(id, None, cx)
        });
        self.launches.insert(
            id,
            Launch {
                source,
                sent,
                prompt,
                in_chat: true,
                index,
                _observe: observe,
            },
        );
        id
    }

    pub(super) fn finish_launch(
        &mut self,
        id: ActionId,
        reply: Option<&ActResult>,
        cx: &mut Context<Self>,
    ) {
        let hub = self.hub.read(cx);
        let outcome = (self.launches.get(&id)).and_then(|launch| launch.outcome(hub, id, reply));
        let Some(outcome) = outcome else {
            return;
        };
        let Some(launch) = self.launches.remove(&id) else {
            return;
        };
        if let Outcome::Started(session) = outcome {
            let (text, attachments) = launch.prompt;
            if !text.is_empty() || !attachments.is_empty() {
                self.prompts.opened(session, id, text, attachments);
            }
            match launch.in_chat {
                true => self.keep_used(launch.source, launch.sent, cx),
                false => self.retire(launch.source, &launch.sent, cx),
            }
        }
        cx.emit(Finished { id, outcome });
    }

    /// Notes the prompt a launch from another machine made `session` with.
    pub fn launched_here(
        &mut self,
        session: SessionId,
        prompt: ActionId,
        (text, attachments): (String, Vec<Attachment>),
        cx: &mut Context<Self>,
    ) {
        self.prompts.opened(session, prompt, text, attachments);
        cx.notify();
    }

    /// Empties and archives the blank session `source`, whose draft a server
    /// took to start another session with. The composer is locked from the
    /// launch until then, so the draft is still what was sent.
    pub fn launched_remotely(&mut self, source: SessionId, cx: &mut Context<Self>) {
        let sent = self.machine(source).body().clone();
        self.retire(source, &sent, cx);
    }

    fn retire(&mut self, source: SessionId, sent: &draft::Body, cx: &mut Context<Self>) {
        if !self.importing(source)
            && self
                .machine(source)
                .clear_if_unchanged(sent, Instant::now())
        {
            self.retiring.insert(source, Retiring::Saving);
            self.poll(cx);
            cx.notify();
        }
    }

    /// Leaves the draft of the blank session `source` as it was sent, for
    /// its chat to show until the new session's is there.
    fn keep_used(&mut self, source: SessionId, sent: draft::Body, cx: &mut Context<Self>) {
        if !self.importing(source) && *self.machine(source).body() == sent {
            self.retiring.insert(source, Retiring::Shown(sent));
            cx.notify();
        }
    }

    /// Whether `session`'s draft is what another session was started with,
    /// kept for its chat to show.
    pub fn shows_used(&self, session: SessionId) -> bool {
        matches!(self.retiring.get(&session), Some(Retiring::Shown(_)))
    }

    /// The chat of `source` no longer shows what a launch took from it:
    /// empties and archives the session now, or once the launch is through.
    pub fn let_go_used(&mut self, source: SessionId, cx: &mut Context<Self>) {
        for launch in self.launches.values_mut() {
            launch.in_chat &= launch.source != source;
        }
        if self.shows_used(source)
            && let Some(Retiring::Shown(sent)) = self.retiring.remove(&source)
        {
            self.retire(source, &sent, cx);
            cx.notify();
        }
    }

    /// Lets go of every draft kept to show, as the window closes.
    pub(super) fn let_go_all_used(&mut self, cx: &mut Context<Self>) {
        let used: Vec<_> = self.retiring().filter(|s| self.shows_used(*s)).collect();
        for source in used {
            self.let_go_used(source, cx);
        }
    }

    /// The blank sessions another was started from, until chasmd has
    /// archived them, or refused to, or they are typed in again.
    pub fn retiring(&self) -> impl Iterator<Item = SessionId> + '_ {
        self.retiring.keys().copied()
    }

    /// Archive discards the blank session only once chasmd has the empty
    /// draft. Any new edits while the save is in flight cancel the archive.
    pub(super) fn archive_saved(&mut self, cx: &mut Context<Self>) {
        let before = self.retiring.len();
        self.retiring.retain(|session, retiring| {
            let draft = &self.drafts[session];
            match retiring {
                Retiring::Archiving(_) => return true,
                Retiring::Shown(sent) => return draft.body() == sent,
                Retiring::Saving => {}
            }
            if !draft.body().is_empty()
                || draft.conflict().is_some()
                || draft.sending()
                || self.imports.contains_key(&(*session, None))
            {
                return false;
            }
            if draft.unsaved() {
                return true;
            }
            *retiring = Retiring::Archiving(self.hub.update(cx, |hub, _| {
                hub.act(Action::Archive {
                    session: *session,
                    force: false,
                })
            }));
            true
        });
        if self.retiring.len() != before {
            cx.notify();
        }
    }
}
