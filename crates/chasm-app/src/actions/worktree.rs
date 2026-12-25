//! A worktree's first prompt can be queued after the source chat is gone.

use std::time::Instant;

use chasm_client::View;
use chasm_model::{ActionId, SessionId};
use chasm_protocol::{
    ActResult, Action, Created, Key, Rejection, Row, Topic, WorktreeOpRow, WorktreeStage,
};
use gpui::{Context, EventEmitter, Subscription};

use super::{Actions, draft};
use crate::sync::{Lease, SyncHub};

pub(super) struct Launch {
    source: SessionId,
    sent: draft::Body,
    index: Lease,
    _observe: Subscription,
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
        let Some(launch) = self.launches.get(&id) else {
            return;
        };
        let Some(outcome) = launch.outcome(self.hub.read(cx), id, reply) else {
            return;
        };
        let Launch { source, sent, .. } = self.launches.remove(&id).unwrap();
        if matches!(outcome, Outcome::Started(_)) {
            self.retire(source, &sent, cx);
        }
        cx.emit(Finished { id, outcome });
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
            self.archive_when_saved.insert(source);
            self.poll(cx);
            cx.notify();
        }
    }

    /// Archive discards the blank session only once chasmd has the empty
    /// draft. Any new edits while the save is in flight cancel the archive.
    pub(super) fn archive_saved(&mut self, cx: &mut Context<Self>) {
        self.archive_when_saved.retain(|session| {
            let draft = &self.drafts[session];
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
            self.hub.update(cx, |hub, _| {
                hub.act(Action::Archive {
                    session: *session,
                    force: false,
                })
            });
            false
        });
    }
}
