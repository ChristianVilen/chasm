//! Prompts the user sent that the transcript doesn't show yet, without
//! GPUI.
//!
//! A prompt is known by its `Send`'s action ID from the moment it is sent:
//! chasmd queues it under that ID, its outbox row carries it, and the user
//! message it becomes has [`ItemId::for_action`] of it. Until `Live` shows
//! it queued, it is a pending bubble; while it waits in the queue `Live`'s
//! own list shows it; while its write is pending it is a pending bubble
//! again. Once written `Live` leaves it out and the transcript shows it. A
//! write whose delivery is uncertain shows from `Live`'s outbox, with
//! Resend and Discard, instead.
//!
//! chasmd publishes an action's effect before its `Ack`, so once the `Send`
//! is acknowledged the prompt's absence from `Live` means it was written or
//! discarded, even if this client never saw it queued.
//!
//! [`ItemId::for_action`]: chasm_model::ItemId::for_action

use std::collections::HashMap;

use chasm_model::{ActionId, Attachment, SessionId};
use chasm_protocol::{LiveSnapshot, OutboxRow, OutboxStatus, SendMode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub id: ActionId,
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub mode: SendMode,
    /// `Live` showed it, or chasmd acknowledged taking it.
    seen: bool,
}

#[derive(Debug, Default)]
pub struct Prompts {
    sessions: HashMap<SessionId, Vec<Pending>>,
}

/// A write of a prompt that may not have reached the agent: offer Resend
/// and Discard.
pub fn needs_recovery(row: &OutboxRow) -> bool {
    row.kind == "user"
        && matches!(
            row.status,
            OutboxStatus::Uncertain | OutboxStatus::Failed | OutboxStatus::Unsent
        )
}

impl Prompts {
    pub fn add(
        &mut self,
        session: SessionId,
        id: ActionId,
        text: String,
        attachments: Vec<Attachment>,
        mode: SendMode,
    ) {
        self.sessions.entry(session).or_default().push(Pending {
            id,
            text,
            attachments,
            mode,
            seen: false,
        });
    }

    /// Notes that chasmd took the prompt `id`: from now on `Live` shows it
    /// until it is written.
    pub fn taken(&mut self, id: ActionId) {
        for p in self.sessions.values_mut().flatten() {
            if p.id == id {
                p.seen = true;
            }
        }
    }

    /// Forgets a prompt chasmd didn't take.
    pub fn remove(&mut self, session: SessionId, id: ActionId) {
        if let Some(list) = self.sessions.get_mut(&session) {
            list.retain(|p| p.id != id);
        }
    }

    /// Brings the session's prompts up to date with its `Live` and
    /// transcript, dropping those the transcript shows (`echoed`) and those
    /// `Live` showed and no longer does, which were written or discarded.
    pub fn reconcile(
        &mut self,
        session: SessionId,
        live: &LiveSnapshot,
        echoed: impl Fn(ActionId) -> bool,
    ) {
        let Some(list) = self.sessions.get_mut(&session) else {
            return;
        };
        list.retain_mut(|p| {
            if echoed(p.id) {
                return false;
            }
            let known = live.queued.iter().any(|q| q.action == p.id)
                || live.outbox.iter().any(|r| r.action == Some(p.id));
            if known {
                p.seen = true;
            }
            known || !p.seen
        });
        if list.is_empty() {
            self.sessions.remove(&session);
        }
    }

    /// The session's prompts to show as pending bubbles: those neither in
    /// `Live`'s queue nor shown for recovery.
    pub fn shown<'a>(
        &'a self,
        session: SessionId,
        live: Option<&'a LiveSnapshot>,
    ) -> impl Iterator<Item = &'a Pending> {
        self.sessions
            .get(&session)
            .into_iter()
            .flatten()
            .filter(move |p| {
                let Some(live) = live else {
                    return true;
                };
                !live.queued.iter().any(|q| q.action == p.id)
                    && !live
                        .outbox
                        .iter()
                        .any(|r| r.action == Some(p.id) && needs_recovery(r))
            })
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::LiveState;
    use chasm_protocol::{Draft, DraftRev, QueuedPrompt};

    use super::*;

    fn session() -> SessionId {
        "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap()
    }

    fn live() -> LiveSnapshot {
        LiveSnapshot {
            state: LiveState::default(),
            draft: Draft {
                attachments: Vec::new(),
                rev: DraftRev(0),
                text: String::new(),
            },
            queued: Vec::new(),
            outbox: Vec::new(),
            resume_blocked: None,
        }
    }

    fn queued(id: ActionId) -> QueuedPrompt {
        QueuedPrompt {
            attachments: Vec::new(),
            action: id,
            text: "t".into(),
            mode: SendMode::Queue,
            queued_ms: 0,
        }
    }

    fn row(id: ActionId, status: OutboxStatus) -> OutboxRow {
        OutboxRow {
            attachments: Vec::new(),
            intent_id: format!("dispatch:{id}"),
            kind: "user".into(),
            status,
            created_ms: 0,
            text: Some("t".into()),
            action: Some(id),
        }
    }

    fn shown(p: &Prompts, live: &LiveSnapshot) -> Vec<ActionId> {
        p.shown(session(), Some(live)).map(|p| p.id).collect()
    }

    #[test]
    fn a_prompt_shows_until_it_is_written() {
        let mut p = Prompts::default();
        let id = chasm_client::new_action_id();
        p.add(session(), id, "t".into(), Vec::new(), SendMode::Queue);
        let mut l = live();
        p.reconcile(session(), &l, |_| false);
        assert_eq!(shown(&p, &l), [id], "sent, not yet in Live");

        l.queued.push(queued(id));
        p.reconcile(session(), &l, |_| false);
        assert!(shown(&p, &l).is_empty(), "Live's queue shows it");

        l.queued.clear();
        l.outbox.push(row(id, OutboxStatus::Pending));
        p.reconcile(session(), &l, |_| false);
        assert_eq!(shown(&p, &l), [id], "being written");

        // Written: Live leaves it out, and the transcript has it whether or
        // not its page is loaded.
        l.outbox.clear();
        p.reconcile(session(), &l, |_| false);
        assert!(shown(&p, &l).is_empty());
        assert!(p.sessions.is_empty());
    }

    #[test]
    fn an_echoed_prompt_is_dropped() {
        let mut p = Prompts::default();
        let id = chasm_client::new_action_id();
        p.add(session(), id, "t".into(), Vec::new(), SendMode::Queue);
        let l = live();
        p.reconcile(session(), &l, |a| a == id);
        assert!(p.sessions.is_empty());
    }

    /// Taken, then written before this client saw it in `Live`: it isn't
    /// left showing for an echo outside the loaded transcript.
    #[test]
    fn an_acknowledged_prompt_absent_from_live_is_dropped() {
        let mut p = Prompts::default();
        let id = chasm_client::new_action_id();
        p.add(session(), id, "t".into(), Vec::new(), SendMode::Queue);
        p.taken(id);
        p.reconcile(session(), &live(), |_| false);
        assert!(p.sessions.is_empty());
    }

    #[test]
    fn an_uncertain_write_shows_for_recovery_instead() {
        let mut p = Prompts::default();
        let id = chasm_client::new_action_id();
        p.add(session(), id, "t".into(), Vec::new(), SendMode::Queue);
        let mut l = live();
        l.outbox.push(row(id, OutboxStatus::Uncertain));
        p.reconcile(session(), &l, |_| false);
        assert!(shown(&p, &l).is_empty());
        assert!(needs_recovery(&l.outbox[0]));

        // Discarded: the row is retired and the prompt forgotten.
        l.outbox.clear();
        p.reconcile(session(), &l, |_| false);
        assert!(shown(&p, &l).is_empty());
        assert!(p.sessions.is_empty());
    }

    #[test]
    fn identical_texts_are_separate_prompts() {
        let mut p = Prompts::default();
        let (a, b) = (chasm_client::new_action_id(), chasm_client::new_action_id());
        p.add(session(), a, "same".into(), Vec::new(), SendMode::Queue);
        p.add(session(), b, "same".into(), Vec::new(), SendMode::Queue);
        let mut l = live();
        l.queued.push(queued(a));
        p.reconcile(session(), &l, |_| false);
        assert_eq!(shown(&p, &l), [b]);
        p.remove(session(), b);
        assert!(shown(&p, &l).is_empty());
    }

    #[test]
    fn control_writes_are_not_recovered() {
        let id = chasm_client::new_action_id();
        let mut r = row(id, OutboxStatus::Uncertain);
        r.kind = "control".into();
        assert!(!needs_recovery(&r));
        assert!(!needs_recovery(&row(id, OutboxStatus::Pending)));
    }
}
