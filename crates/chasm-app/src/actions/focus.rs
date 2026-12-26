//! Snoozing, waking, archiving and restoring sessions, marking them read
//! or unread, and undoing a snooze or archive, without GPUI.
//!
//! A session has at most one of these on its way. A snooze or archive waits
//! until chasmd has the session's draft as the composer shows it, so what
//! chasmd keeps is what was last typed; a draft that won't save without the
//! user (a conflict, a failed save) cancels it instead. A snooze or archive
//! chasmd did offers its undo for [`UNDO_WINDOW`], the latest replacing the
//! one before. The undo names the action it undoes, so chasmd refuses it
//! once something later ended that snooze or archive.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chasm_model::{ActionId, RunSeq, SessionId};
use chasm_protocol::{ActResult, Action, Created, Rejection, SnoozeUntil, Stopped};

use super::draft::{Readiness, describe};

/// How long a snooze or archive can be undone from its toast.
pub const UNDO_WINDOW: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusOp {
    Snooze(SnoozeUntil),
    Wake,
    Archive,
    Restore,
    /// Marks its latest, completed turn unseen.
    MarkUnread,
    /// Marks it seen up to its latest turn.
    MarkRead,
    /// Stops its idle agent's process to free its memory: that of the
    /// run given, if one is, as the user saw it idle.
    StopAgent(Option<RunSeq>),
    Undo(Undo),
}

/// The snooze or archive an undo undoes: the action that did it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undo {
    Snooze(ActionId),
    Archive(ActionId),
}

impl FocusOp {
    fn action(self, session: SessionId) -> Action {
        match self {
            Self::Snooze(until) => Action::Snooze { session, until },
            Self::Wake => Action::Wake { session },
            Self::Archive => Action::Archive {
                session,
                force: false,
            },
            Self::Restore => Action::Restore { session },
            Self::MarkUnread => Action::MarkUnread { session },
            Self::MarkRead => Action::MarkSeen {
                session,
                turn: None,
            },
            Self::StopAgent(expected_run) => Action::StopAgent {
                session,
                expected_run,
            },
            Self::Undo(Undo::Snooze(snooze)) => Action::UndoSnooze { session, snooze },
            Self::Undo(Undo::Archive(archive)) => Action::UndoArchive { session, archive },
        }
    }

    /// Whether it waits for the draft to be saved.
    fn keeps_draft(self) -> bool {
        matches!(self, Self::Snooze(_) | Self::Archive)
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Snooze(_) => "snooze",
            Self::Wake => "wake",
            Self::Archive => "archive",
            Self::Restore => "restore",
            Self::MarkUnread => "mark unread",
            Self::MarkRead => "mark read",
            Self::StopAgent(_) => "stop the agent of",
            Self::Undo(_) => "undo",
        }
    }
}

/// The toast that undoes the last snooze or archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoOffer {
    entries: Vec<UndoEntry>,
    pub expires: Instant,
    /// Its undo is on its way.
    pub undoing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UndoEntry {
    session: SessionId,
    title: String,
    undo: Undo,
    /// What the archive stopped, which the undo brings back.
    stopped: Stopped,
}

impl UndoOffer {
    pub fn session(&self) -> SessionId {
        self.entries[0].session
    }
    pub fn token(&self) -> Undo {
        self.entries[0].undo
    }
    fn contains(&self, token: Undo) -> bool {
        self.entries.iter().any(|e| e.undo == token)
    }
    pub fn text(&self) -> String {
        let done = match self.token() {
            Undo::Snooze(_) => "Snoozed",
            Undo::Archive(_) => "Archived",
        };
        match self.entries.as_slice() {
            [one] => format!("{done} “{}”", one.title),
            all => format!("{done} {} sessions", all.len()),
        }
    }
    /// What the archive stopped, all its sessions' added up: "1 watch
    /// stopped".
    pub fn stopped(&self) -> Option<String> {
        let mut stopped = Stopped::default();
        for entry in &self.entries {
            stopped += entry.stopped;
        }
        (!stopped.is_empty()).then(|| format!("{} stopped", stopped.words()))
    }
}

#[derive(Debug)]
struct Pending {
    batch: Option<ActionId>,
    op: FocusOp,
    title: String,
    /// The action sent, once it is.
    sent: Option<ActionId>,
}

#[derive(Debug, Default)]
pub struct FocusActions {
    pending: HashMap<SessionId, Pending>,
    undo: Option<UndoOffer>,
    /// Completed archives still waiting for the rest of their group.
    collecting: HashMap<ActionId, Vec<UndoEntry>>,
    /// Why the last one failed, until the next starts or it is dismissed.
    notice: Option<String>,
}

impl FocusActions {
    /// Whether one is on its way for the session, or waits for its draft.
    pub fn is_pending(&self, session: SessionId) -> bool {
        self.pending.contains_key(&session)
    }

    /// The sessions one is on its way for, or waits for the draft of.
    pub fn pending(&self) -> impl Iterator<Item = SessionId> + '_ {
        self.pending.keys().copied()
    }

    /// The sessions an archive is on its way for, or waits for the draft
    /// of, each with the group it is part of.
    pub fn archiving(&self) -> impl Iterator<Item = (SessionId, Option<ActionId>)> + '_ {
        (self.pending.iter())
            .filter(|(_, p)| p.op == FocusOp::Archive)
            .map(|(s, p)| (*s, p.batch))
    }

    pub fn undo_offer(&self) -> Option<&UndoOffer> {
        self.undo.as_ref()
    }

    fn forget_undo(&mut self, session: SessionId, token: Option<Undo>) {
        let keep = |e: &UndoEntry| e.session != session || token.is_some_and(|t| t != e.undo);
        for entries in self.collecting.values_mut() {
            entries.retain(keep);
        }
        if let Some(o) = &mut self.undo {
            o.entries.retain(keep);
            if o.entries.is_empty() {
                self.undo = None;
            }
        }
    }

    fn update_offer(&mut self, batch: Option<ActionId>, now: Instant) {
        if let Some(batch) = batch
            && !self.pending.values().any(|p| p.batch == Some(batch))
            && let Some(entries) = self.collecting.remove(&batch)
            && !entries.is_empty()
        {
            self.undo = Some(UndoOffer {
                entries,
                expires: now + UNDO_WINDOW,
                undoing: false,
            });
        }
        let Some(o) = &mut self.undo else { return };
        o.undoing = self
            .pending
            .values()
            .any(|p| matches!(p.op, FocusOp::Undo(t) if o.contains(t)));
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    /// Hides the toast offering `undo`. An undo on its way still reports
    /// its failure.
    pub fn dismiss_undo(&mut self, undo: Undo) {
        self.undo.take_if(|o| o.token() == undo);
    }

    /// The sessions whose draft a snooze or archive waits for.
    pub fn waiting(&self) -> impl Iterator<Item = SessionId> + '_ {
        self.pending
            .iter()
            .filter(|(_, p)| p.sent.is_none() && p.op.keeps_draft())
            .map(|(s, _)| *s)
    }

    /// Asks for `op` on the session, `title` naming it to the user; sent
    /// by [`Self::advance`]. Returns false if one is already pending.
    pub fn start(&mut self, session: SessionId, title: String, op: FocusOp) -> bool {
        if self.is_pending(session) {
            return false;
        }
        self.notice = None;
        self.pending.insert(
            session,
            Pending {
                batch: None,
                op,
                title,
                sent: None,
            },
        );
        true
    }

    /// Asks for `op` on each session as one batch. Each waits for its own
    /// draft and keeps its own undo token; a snooze or archive offers one
    /// undo for every session it went through for, once all are answered.
    pub fn group(&mut self, sessions: Vec<(SessionId, String)>, op: FocusOp) {
        let batch = chasm_client::new_action_id();
        for (session, title) in sessions {
            if self.start(session, title, op) {
                self.pending.get_mut(&session).expect("started").batch = Some(batch);
            }
        }
    }

    /// Undoes what the toast offers, while it still offers `undo`.
    pub fn undo(&mut self, undo: Undo, now: Instant) -> bool {
        self.expire(now);
        let Some(offer) = self
            .undo_offer()
            .filter(|o| !o.undoing && o.token() == undo)
        else {
            return false;
        };
        if offer.entries.iter().any(|e| self.is_pending(e.session)) {
            return false;
        }
        for entry in offer.entries.clone() {
            self.start(entry.session, entry.title, FocusOp::Undo(entry.undo));
        }
        if let Some(o) = &mut self.undo {
            o.undoing = true;
        }
        true
    }

    /// Sends what is ready through `submit` while chasmd takes actions
    /// (`can_act`); `readiness` tells a session's draft. Without chasmd
    /// (`connected`), what isn't sent yet is cancelled, so it doesn't
    /// happen later by surprise. Returns whether anything was sent or
    /// cancelled.
    pub fn advance(
        &mut self,
        connected: bool,
        can_act: bool,
        readiness: impl Fn(SessionId) -> Readiness,
        submit: &mut dyn FnMut(Action) -> ActionId,
    ) -> bool {
        let mut cancelled = Vec::new();
        let mut changed = false;
        for (session, p) in &mut self.pending {
            if p.sent.is_some() {
                continue;
            }
            let ready = if p.op.keeps_draft() {
                readiness(*session)
            } else {
                Readiness::Ready
            };
            match ready {
                _ if !connected => cancelled.push((*session, "chasmd isn't available")),
                Readiness::Ready if can_act => {
                    p.sent = Some(submit(p.op.action(*session)));
                    changed = true;
                }
                Readiness::Ready | Readiness::Waiting => {}
                Readiness::Blocked(why) => cancelled.push((*session, why)),
            }
        }
        for (session, why) in cancelled {
            let p = self.pending.remove(&session).expect("pending");
            self.update_offer(p.batch, Instant::now());
            self.notice = Some(format!("Couldn't {} “{}”: {why}.", p.op.verb(), p.title));
            changed = true;
        }
        changed
    }

    /// An action's result. Returns whether it was one of these.
    pub fn acked(&mut self, id: ActionId, result: &ActResult, now: Instant) -> bool {
        let Some(session) = self
            .pending
            .iter()
            .find(|(_, p)| p.sent == Some(id))
            .map(|(s, _)| *s)
        else {
            return false;
        };
        let Pending {
            op, title, batch, ..
        } = self.pending.remove(&session).expect("pending");
        let offer = |undo| UndoOffer {
            entries: vec![UndoEntry {
                session,
                title: title.clone(),
                undo,
                stopped: match result {
                    ActResult::Done {
                        created: Some(Created::Archived { stopped }),
                        ..
                    } => *stopped,
                    _ => Stopped::default(),
                },
            }],
            expires: now + UNDO_WINDOW,
            undoing: false,
        };
        let offered = |this: &mut Self, next: UndoOffer| match batch {
            Some(batch) => (this.collecting.entry(batch).or_default()).extend(next.entries),
            None => this.undo = Some(next),
        };
        match (op, result) {
            (FocusOp::Snooze(_), ActResult::Done { .. }) => {
                offered(self, offer(Undo::Snooze(id)));
            }
            // A blank tab's untouched session went instead: nothing to undo.
            (
                FocusOp::Archive,
                ActResult::Done {
                    created: Some(Created::Discarded {}),
                    ..
                },
            ) => {
                self.forget_undo(session, None);
            }
            (FocusOp::Archive, ActResult::Done { .. }) => {
                offered(self, offer(Undo::Archive(id)));
            }
            (FocusOp::Undo(undo), ActResult::Done { .. }) => {
                self.forget_undo(session, Some(undo));
            }
            // Whatever the toast offers for it is moot.
            (FocusOp::Wake | FocusOp::Restore, ActResult::Done { .. }) => {
                self.forget_undo(session, None);
            }
            (
                FocusOp::MarkUnread | FocusOp::MarkRead | FocusOp::StopAgent(_),
                ActResult::Done { .. },
            ) => {}
            (FocusOp::Undo(undo), ActResult::Rejected { reason }) => {
                let gone = matches!(
                    reason,
                    Rejection::AlreadyResolved {} | Rejection::NotFound {}
                );
                if gone {
                    self.forget_undo(session, Some(undo));
                    let what = match undo {
                        Undo::Snooze(_) => "it was woken or snoozed again since",
                        Undo::Archive(_) => "it was restored or archived again since",
                    };
                    self.notice = Some(format!("Couldn't undo for “{title}”: {what}."));
                } else {
                    // Such as its run still stopping: it can be tried again.
                    self.notice = Some(format!(
                        "Couldn't undo for “{title}”: {}.",
                        describe(reason)
                    ));
                }
            }
            // A blank tab's untouched session that closing its pane
            // discarded meanwhile.
            (
                FocusOp::Archive,
                ActResult::Rejected {
                    reason: Rejection::NotFound {},
                },
            ) => {}
            (op, ActResult::Rejected { reason }) => {
                let why = match (op, reason) {
                    (FocusOp::Restore, Rejection::AlreadyResolved {}) => {
                        "it isn't archived".to_owned()
                    }
                    (FocusOp::Snooze(_), Rejection::Expired {}) => {
                        "that time has passed".to_owned()
                    }
                    (FocusOp::MarkUnread, Rejection::AlreadyResolved {}) => {
                        "its last turn didn't finish".to_owned()
                    }
                    (FocusOp::StopAgent(_), Rejection::AlreadyResolved {}) => {
                        "the process it ran has ended".to_owned()
                    }
                    _ => describe(reason),
                };
                self.notice = Some(format!("Couldn't {} “{title}”: {why}.", op.verb()));
            }
        }
        self.update_offer(batch, now);
        self.expire(now);
        true
    }

    /// Ends the toast's offer once its time is up, unless its undo is on
    /// its way.
    pub fn expire(&mut self, now: Instant) {
        self.undo.take_if(|o| !o.undoing && now >= o.expires);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(n: u16) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    /// Records what is submitted under fresh IDs.
    #[derive(Default)]
    struct Sent(Vec<(ActionId, Action)>);

    impl Sent {
        fn submit(&mut self) -> impl FnMut(Action) -> ActionId + '_ {
            |action| {
                let id = chasm_client::new_action_id();
                self.0.push((id, action));
                id
            }
        }

        fn last(&self) -> ActionId {
            self.0.last().unwrap().0
        }
    }

    fn done() -> ActResult {
        ActResult::Done {
            created: None,
            draft_rev: None,
        }
    }

    fn rejected(reason: Rejection) -> ActResult {
        ActResult::Rejected { reason }
    }

    fn advance(f: &mut FocusActions, sent: &mut Sent, ready: Readiness) {
        f.advance(true, true, |_| ready, &mut sent.submit());
    }

    #[test]
    fn one_undo_restores_the_successful_archives_in_a_group() {
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        let now = Instant::now();
        f.group(
            vec![
                (sid(1), "a".into()),
                (sid(2), "b".into()),
                (sid(3), "c".into()),
            ],
            FocusOp::Archive,
        );
        advance(&mut f, &mut sent, Readiness::Ready);
        for (id, _) in &sent.0[..2] {
            f.acked(*id, &done(), now);
        }
        f.acked(sent.last(), &rejected(Rejection::NotFound {}), now);
        let offer = f.undo_offer().unwrap();
        assert_eq!(offer.text(), "Archived 2 sessions");
        assert!(f.undo(offer.token(), now));
        advance(&mut f, &mut sent, Readiness::Ready);
        assert_eq!(sent.0.len(), 5);
        for (id, action) in &sent.0[..2] {
            let Action::Archive { session, .. } = action else {
                panic!()
            };
            assert!(sent.0[3..].iter().any(|(_,a)| matches!(a,Action::UndoArchive {session:s,archive} if s==session && archive==id)));
        }
    }

    #[test]
    fn group_undo_waits_for_the_batch_and_retries_only_the_failed_session() {
        for failure_first in [false, true] {
            let mut f = FocusActions::default();
            let mut sent = Sent::default();
            let now = Instant::now();
            f.group(
                vec![(sid(1), "a".into()), (sid(2), "b".into())],
                FocusOp::Archive,
            );
            advance(&mut f, &mut sent, Readiness::Ready);
            f.acked(sent.0[0].0, &done(), now);
            assert!(f.undo_offer().is_none());
            let later = now + UNDO_WINDOW;
            f.expire(later);
            f.acked(sent.0[1].0, &done(), later);
            let offer = f.undo_offer().unwrap();
            assert_eq!(offer.text(), "Archived 2 sessions");
            assert!(f.undo(offer.token(), later));
            advance(&mut f, &mut sent, Readiness::Ready);
            let retry = sent.0[2].1.clone();
            let success = (sent.0[3].0, done());
            let failure = (sent.0[2].0, rejected(Rejection::StopPending {}));
            let (first, last) = if failure_first {
                (failure, success)
            } else {
                (success, failure)
            };
            f.acked(first.0, &first.1, later);
            assert!(f.undo_offer().unwrap().undoing);
            f.acked(last.0, &last.1, later);
            let offer = f.undo_offer().unwrap();
            assert!(!offer.undoing);
            assert_eq!(offer.entries.len(), 1);
            assert!(f.undo(offer.token(), later));
            advance(&mut f, &mut sent, Readiness::Ready);
            assert_eq!(sent.0.len(), 5);
            assert_eq!(sent.0[4].1, retry);
            f.acked(sent.last(), &done(), later);
            assert!(f.undo_offer().is_none());
        }
    }

    #[test]
    fn a_snooze_or_archive_waits_for_the_draft() {
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        assert!(f.start(sid(1), "a".into(), FocusOp::Archive));
        // One at a time per session.
        assert!(!f.start(sid(1), "a".into(), FocusOp::Wake));
        assert_eq!(f.waiting().collect::<Vec<_>>(), [sid(1)]);
        advance(&mut f, &mut sent, Readiness::Waiting);
        assert!(sent.0.is_empty());
        advance(&mut f, &mut sent, Readiness::Ready);
        assert_eq!(
            sent.0[0].1,
            Action::Archive {
                session: sid(1),
                force: false
            }
        );
        // Sent once.
        advance(&mut f, &mut sent, Readiness::Ready);
        assert_eq!(sent.0.len(), 1);
        assert!(f.is_pending(sid(1)));
        assert_eq!(f.waiting().count(), 0);

        // Wake doesn't wait on the draft.
        f.start(sid(2), "b".into(), FocusOp::Wake);
        advance(&mut f, &mut sent, Readiness::Waiting);
        assert_eq!(sent.0[1].1, Action::Wake { session: sid(2) });
    }

    #[test]
    fn an_archive_that_discarded_offers_no_undo() {
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        f.start(sid(1), "a".into(), FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        let discarded = ActResult::Done {
            created: Some(Created::Discarded {}),
            draft_rev: None,
        };
        assert!(f.acked(sent.last(), &discarded, Instant::now()));
        assert_eq!(f.undo_offer(), None);
        assert!(!f.is_pending(sid(1)));
        // Gone already, its pane closed: nothing to tell.
        f.start(sid(1), "a".into(), FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        let gone = rejected(Rejection::NotFound {});
        assert!(f.acked(sent.last(), &gone, Instant::now()));
        assert_eq!(f.notice(), None);
    }

    #[test]
    fn an_archive_says_what_it_stopped() {
        let t0 = Instant::now();
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        let archived = |stopped| ActResult::Done {
            created: Some(Created::Archived { stopped }),
            draft_rev: None,
        };
        let watch = Stopped {
            watches: 1,
            ..Stopped::default()
        };
        f.start(sid(1), "a".into(), FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        f.acked(sent.last(), &archived(watch), t0);
        let offer = f.undo_offer().unwrap();
        assert_eq!(offer.text(), "Archived “a”");
        assert_eq!(offer.stopped().as_deref(), Some("1 watch stopped"));

        // A group's are added up, whether or not each had something.
        let titled = |n: u16| (sid(n), n.to_string());
        f.group(vec![titled(1), titled(2), titled(3)], FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        let ids: Vec<_> = sent.0[1..].iter().map(|(id, _)| *id).collect();
        let more = Stopped {
            wake_ups: 1,
            heartbeats: 2,
            ci_watches: 1,
            watches: 1,
        };
        f.acked(ids[0], &archived(watch), t0);
        f.acked(ids[1], &done(), t0);
        f.acked(ids[2], &archived(more), t0);
        let offer = f.undo_offer().unwrap();
        assert_eq!(offer.text(), "Archived 3 sessions");
        assert_eq!(
            offer.stopped().as_deref(),
            Some("1 wake-up, 2 heartbeats, 1 CI watch and 2 watches stopped")
        );
    }

    #[test]
    fn a_draft_that_wont_save_or_no_chasmd_cancels_it() {
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        let until = SnoozeUntil::UntilNeeded {};
        f.start(sid(1), "a".into(), FocusOp::Snooze(until));
        advance(
            &mut f,
            &mut sent,
            Readiness::Blocked("its draft couldn't be saved"),
        );
        assert!(sent.0.is_empty());
        assert!(!f.is_pending(sid(1)));
        assert_eq!(
            f.notice(),
            Some("Couldn't snooze “a”: its draft couldn't be saved.")
        );

        f.start(sid(1), "a".into(), FocusOp::Snooze(until));
        // Starting again clears the notice.
        assert_eq!(f.notice(), None);
        // Topics catching up wait; no connection cancels.
        assert!(!f.advance(true, false, |_| Readiness::Ready, &mut sent.submit()));
        assert!(f.is_pending(sid(1)));
        assert!(f.advance(false, false, |_| Readiness::Ready, &mut sent.submit()));
        assert!(sent.0.is_empty());
        assert!(!f.is_pending(sid(1)));
        assert!(f.notice().unwrap().contains("chasmd isn't available"));
    }

    #[test]
    fn a_done_snooze_or_archive_offers_its_undo_for_eight_seconds() {
        let t0 = Instant::now();
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        f.start(sid(1), "a".into(), FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        let archive = sent.last();
        assert!(f.acked(archive, &done(), t0));
        let offer = f.undo_offer().unwrap();
        assert_eq!(offer.token(), Undo::Archive(archive));
        assert_eq!(offer.text(), "Archived “a”");
        assert_eq!(offer.stopped(), None);
        assert_eq!(offer.expires, t0 + UNDO_WINDOW);
        f.expire(t0 + UNDO_WINDOW - Duration::from_millis(1));
        assert!(f.undo_offer().is_some());
        f.expire(t0 + UNDO_WINDOW);
        assert!(f.undo_offer().is_none());
        // Too late.
        assert!(!f.undo(Undo::Archive(archive), t0 + UNDO_WINDOW));
    }

    #[test]
    fn the_latest_offer_replaces_the_one_before() {
        let t0 = Instant::now();
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        f.start(
            sid(1),
            "a".into(),
            FocusOp::Snooze(SnoozeUntil::UntilNeeded {}),
        );
        advance(&mut f, &mut sent, Readiness::Ready);
        f.acked(sent.last(), &done(), t0);
        f.start(sid(2), "b".into(), FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        let archive = sent.last();
        let t1 = t0 + Duration::from_secs(2);
        f.acked(archive, &done(), t1);
        // The first one's time passing leaves the second.
        f.expire(t0 + UNDO_WINDOW);
        assert_eq!(f.undo_offer().unwrap().token(), Undo::Archive(archive));
        // A rejected action leaves it too.
        f.start(sid(3), "c".into(), FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        let busy = rejected(Rejection::Busy {
            reason: chasm_protocol::BusyReason::Turn {},
            agent: None,
        });
        f.acked(sent.last(), &busy, t1);
        assert_eq!(f.undo_offer().unwrap().session(), sid(2));
        assert_eq!(f.notice(), Some("Couldn't archive “c”: a turn is running."));
        // Waking its session ends it.
        f.start(sid(2), "b".into(), FocusOp::Restore);
        advance(&mut f, &mut sent, Readiness::Ready);
        f.acked(sent.last(), &done(), t1);
        assert!(f.undo_offer().is_none());
    }

    #[test]
    fn dismissing_names_the_offer_it_ends() {
        let t0 = Instant::now();
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        f.start(sid(1), "a".into(), FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        let a = sent.last();
        f.acked(a, &done(), t0);
        f.start(sid(2), "b".into(), FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        let b = sent.last();
        f.acked(b, &done(), t0);
        // A toast drawn for the first offer acts on nothing.
        f.dismiss_undo(Undo::Archive(a));
        assert!(!f.undo(Undo::Archive(a), t0));
        assert_eq!(f.undo_offer().unwrap().token(), Undo::Archive(b));
        // An undo on its way can still be dismissed, and reports.
        assert!(f.undo(Undo::Archive(b), t0));
        advance(&mut f, &mut sent, Readiness::Ready);
        f.dismiss_undo(Undo::Archive(b));
        assert!(f.undo_offer().is_none());
        f.acked(sent.last(), &rejected(Rejection::AlreadyResolved {}), t0);
        assert!(f.notice().unwrap().starts_with("Couldn't undo for “b”"));
    }

    #[test]
    fn undo_names_the_action_it_undoes() {
        let t0 = Instant::now();
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        f.start(
            sid(1),
            "a".into(),
            FocusOp::Snooze(SnoozeUntil::UntilNeeded {}),
        );
        advance(&mut f, &mut sent, Readiness::Ready);
        let snooze = sent.last();
        f.acked(snooze, &done(), t0);
        // Not one it no longer offers.
        assert!(!f.undo(Undo::Snooze(chasm_client::new_action_id()), t0));
        assert!(f.undo(Undo::Snooze(snooze), t0 + Duration::from_secs(1)));
        // Once.
        assert!(!f.undo(Undo::Snooze(snooze), t0 + Duration::from_secs(1)));
        advance(&mut f, &mut sent, Readiness::Waiting);
        assert_eq!(
            sent.0.last().unwrap().1,
            Action::UndoSnooze {
                session: sid(1),
                snooze
            }
        );
        // Its time passing while it is on its way keeps the toast.
        let late = t0 + UNDO_WINDOW + Duration::from_secs(1);
        f.expire(late);
        assert!(f.undo_offer().is_some());
        f.acked(sent.last(), &done(), late);
        assert!(f.undo_offer().is_none());
        assert_eq!(f.notice(), None);
    }

    #[test]
    fn a_stale_undo_is_reported_and_a_stopping_one_can_be_tried_again() {
        let t0 = Instant::now();
        let mut f = FocusActions::default();
        let mut sent = Sent::default();
        f.start(sid(1), "a".into(), FocusOp::Archive);
        advance(&mut f, &mut sent, Readiness::Ready);
        let archive = sent.last();
        f.acked(archive, &done(), t0);

        f.undo(Undo::Archive(archive), t0);
        advance(&mut f, &mut sent, Readiness::Ready);
        assert_eq!(
            sent.0.last().unwrap().1,
            Action::UndoArchive {
                session: sid(1),
                archive
            }
        );
        f.acked(sent.last(), &rejected(Rejection::StopPending {}), t0);
        let offer = f.undo_offer().unwrap();
        assert!(!offer.undoing);
        assert_eq!(
            f.notice(),
            Some("Couldn't undo for “a”: its run is still stopping.")
        );

        assert!(f.undo(Undo::Archive(archive), t0));
        advance(&mut f, &mut sent, Readiness::Ready);
        f.acked(sent.last(), &rejected(Rejection::AlreadyResolved {}), t0);
        assert!(f.undo_offer().is_none());
        assert_eq!(
            f.notice(),
            Some("Couldn't undo for “a”: it was restored or archived again since.")
        );
    }
}
