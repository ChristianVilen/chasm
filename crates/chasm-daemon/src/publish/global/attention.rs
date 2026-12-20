//! What the global actor tracks of each session's attention causes: the
//! edges to publish when a cause comes or goes, when the next cause lapses,
//! and when a snooze is to end.
//!
//! The tracker holds no session facts or dispositions; the actor lends them
//! to each call, and the edges it queues are taken with
//! [`Attention::take_edges`] to go out after the row updates before them.

use std::collections::{BTreeMap, HashSet};

use chasm_model::SessionId;
use chasm_protocol::{AttentionRank, EffectiveAttention, ServerMsg};
use rusqlite::Connection;

use crate::disposition;
use crate::publish::SessionFacts;

/// How long after failing to store a wake it is tried again.
const WAKE_RETRY_MS: i64 = 1_000;

/// One session's attention bookkeeping.
#[derive(Default)]
struct Tracked {
    /// When the next cause in force lapses, if one is known to.
    lapses_ms: Option<i64>,
    /// The IDs of the causes in force as last published, most pressing
    /// first.
    active: Vec<String>,
    /// The IDs of every cause in force since chasmd started, so that none
    /// is raised twice. Causes in force while snoozed are known too.
    known: HashSet<String>,
    /// Its facts are whole and not yet checked for a cause that wakes
    /// the snooze.
    fresh: bool,
    /// Writing a wake failed: it is tried again from then.
    retry_ms: Option<i64>,
}

#[derive(Default)]
pub(super) struct Attention {
    sessions: BTreeMap<SessionId, Tracked>,
    /// No session's cause in force lapses before this.
    next_lapse: Option<i64>,
    /// When the startup scan finished; `None` until it has. Only a cause
    /// that arose after it, in evidence time, is raised: what recovery,
    /// catching up or a rebuilt cache replays arose before.
    live_since: Option<i64>,
    /// Sessions being caught up: the causes their facts show were there
    /// before chasmd started, so they come and go without attention edges.
    seeding: HashSet<SessionId>,
    /// Attention edges waiting for the row updates before them to go out.
    edges: Vec<ServerMsg>,
    /// The snoozes recovery's facts may wake were checked once it finished.
    rechecked: bool,
}

impl Attention {
    /// When the startup scan finished, if it has. `recovered` reads it from
    /// chasmd until it is known.
    pub fn live_since(&mut self, recovered: impl FnOnce() -> Option<i64>) -> Option<i64> {
        if self.live_since.is_none() {
            self.live_since = recovered();
        }
        self.live_since
    }

    /// When the startup scan finished, if it has and session `id` isn't
    /// being caught up: its facts are then whole, and its causes since
    /// then are raised.
    fn live(&mut self, id: SessionId, recovered: impl FnOnce() -> Option<i64>) -> Option<i64> {
        self.live_since(recovered)
            .filter(|_| !self.seeding.contains(&id))
    }

    /// No cause in force lapses, and no snooze is due, before this.
    pub fn next_lapse(&self) -> Option<i64> {
        self.next_lapse
    }

    /// Takes the attention edges waiting to go out.
    pub fn take_edges(&mut self) -> Vec<ServerMsg> {
        std::mem::take(&mut self.edges)
    }

    /// Session `id`'s facts were loaded: `whole` when its run is over and
    /// was read to its end.
    pub fn loaded(&mut self, id: SessionId, whole: bool) {
        self.sessions.entry(id).or_default().fresh = whole;
    }

    /// Session `id`'s actor reported its facts, whole, so they may wake its
    /// snooze.
    pub fn reported(&mut self, id: SessionId) {
        self.sessions.entry(id).or_default().fresh = true;
    }

    /// Session `id`'s disposition was read again. A wake that failed to
    /// store is no longer pending, and a snooze it holds is checked against
    /// the facts at hand.
    pub fn disposition_read(&mut self, id: SessionId, snoozed: bool) {
        let tracked = self.sessions.entry(id).or_default();
        tracked.retry_ms = None;
        tracked.fresh |= snoozed;
    }

    /// Sessions whose facts come from a checkpoint short of their run's end
    /// are being caught up.
    pub fn seed(&mut self, ids: impl IntoIterator<Item = SessionId>) {
        self.seeding.extend(ids);
    }

    /// Session `id` is caught up.
    pub fn caught_up(&mut self, id: SessionId) {
        self.seeding.remove(&id);
    }

    /// Session `id` is gone.
    pub fn forget(&mut self, id: SessionId) {
        self.sessions.remove(&id);
        self.seeding.remove(&id);
    }

    /// The sessions with a cause that lapsed or a snooze that came due at
    /// `now`, for their rows to be rebuilt; each then says when it lapses
    /// next, if it does. Empty before the earliest of them.
    pub fn lapsed(&mut self, now: i64) -> Vec<SessionId> {
        if self.next_lapse.is_none_or(|at| now < at) {
            return Vec::new();
        }
        self.next_lapse = self
            .sessions
            .values()
            .filter_map(|t| t.lapses_ms.filter(|at| now < *at))
            .min();
        self.sessions
            .iter()
            .filter(|(_, t)| t.lapses_ms.is_some_and(|at| at <= now))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Once the startup scan has finished, once: the sessions whose
    /// snooze recovery's whole facts may wake, `snoozed` telling which
    /// are snoozed.
    pub fn recheck(
        &mut self,
        recovered: impl FnOnce() -> Option<i64>,
        snoozed: impl Fn(SessionId) -> bool,
    ) -> Vec<SessionId> {
        if self.rechecked || self.live_since(recovered).is_none() {
            return Vec::new();
        }
        self.rechecked = true;
        self.sessions
            .iter()
            .filter(|(id, t)| t.fresh && snoozed(**id))
            .map(|(id, _)| *id)
            .collect()
    }

    /// Records when session `id` next needs its row rebuilt: when a cause
    /// of `facts` lapses, or its snooze `snooze` is due or its wake is
    /// tried again.
    pub fn schedule(
        &mut self,
        id: SessionId,
        facts: &SessionFacts,
        snooze: Option<&disposition::Snooze>,
        now: i64,
    ) {
        let tracked = self.sessions.entry(id).or_default();
        let deadline = snooze.and_then(|s| tracked.retry_ms.or(s.until_ms));
        tracked.lapses_ms = facts.next_lapse(now).into_iter().chain(deadline).min();
        if let Some(at) = tracked.lapses_ms {
            self.next_lapse = Some(self.next_lapse.map_or(at, |next| next.min(at)));
        }
    }

    /// Queues the attention edges of session `id`'s causes in force at
    /// `now`, against those last published: a cleared edge for each that
    /// went, and a raised edge for each that is new and arose after the
    /// startup scan. Before that scan finished, and while the session is
    /// caught up, causes come and go silently. A `quiet` session, set
    /// aside or a side chat, shows none: they clear when it is set aside,
    /// and are known, so none is raised when it wakes or is restored.
    pub fn track(
        &mut self,
        id: SessionId,
        facts: &SessionFacts,
        quiet: bool,
        now: i64,
        recovered: impl FnOnce() -> Option<i64>,
    ) {
        let live = self.live(id, recovered);
        let tracked = self.sessions.entry(id).or_default();
        let in_force: Vec<&EffectiveAttention> = facts.in_force_at(now).collect();
        let next = if quiet { Vec::new() } else { in_force.clone() };
        if let Some(since) = live {
            for cause_id in &tracked.active {
                if !next.iter().any(|a| &a.cause_id == cause_id) {
                    self.edges.push(ServerMsg::AttentionCleared {
                        cause_id: cause_id.clone(),
                        session: id,
                        at_ms: now,
                    });
                }
            }
            for a in &next {
                if a.cause_ms > since && !tracked.known.contains(&a.cause_id) {
                    self.edges.push(ServerMsg::AttentionRaised {
                        cause_id: a.cause_id.clone(),
                        session: id,
                        at_ms: a.cause_ms,
                        reason: Some(a.reason.clone()),
                    });
                }
            }
        }
        tracked.active = next.iter().map(|a| a.cause_id.clone()).collect();
        tracked
            .known
            .extend(in_force.iter().map(|a| a.cause_id.clone()));
    }

    /// Ends session `id`'s snooze, held in `stored`, at its deadline, or,
    /// once its facts are whole, on an urgent cause in force that wasn't
    /// open when it began. A checkpoint short of its run's end may be
    /// stale, so what it shows wakes nothing until the session actor
    /// reports.
    pub fn reconcile(
        &mut self,
        id: SessionId,
        now: i64,
        facts: &SessionFacts,
        stored: &mut disposition::Stored,
        db: &Connection,
        recovered: impl FnOnce() -> Option<i64>,
    ) {
        let live = self.live(id, recovered).is_some();
        let tracked = self.sessions.entry(id).or_default();
        let Some(snooze) = stored.snooze.as_ref() else {
            if live {
                tracked.fresh = false;
            }
            return;
        };
        if tracked.retry_ms.is_some_and(|at| now < at) {
            return;
        }
        let due = snooze.until_ms.is_some_and(|at| at <= now);
        let needed = live
            && tracked.fresh
            && facts.in_force_at(now).any(|a| {
                a.rank == AttentionRank::NeedsYou && !snooze.baseline.contains(&a.cause_id)
            });
        if live {
            tracked.fresh = false;
        }
        if !(due || needed) {
            return;
        }
        let session = id.to_string();
        let woke =
            disposition::wake_at(db, &session, stored.generation).and_then(|woke| match woke {
                Some(generation) => Ok(disposition::Stored {
                    generation,
                    ..disposition::Stored::default()
                }),
                // An action changed it first; its Ack reads it again.
                None => disposition::read(db, &session),
            });
        match woke {
            Ok(d) => {
                *stored = d;
                tracked.retry_ms = None;
            }
            Err(e) => {
                // Still snoozed, as stored: tried again in a moment.
                eprintln!("chasmd: cannot wake session {id}: {e}");
                tracked.retry_ms = Some(now + WAKE_RETRY_MS);
                tracked.fresh |= needed;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{LiveState, RunSeq, RunState};
    use chasm_protocol::{AttentionReason, FindingId, WatchId};

    use super::*;
    use crate::command::{Control, UnreadFinding};

    fn session() -> SessionId {
        "01M91M5TCT9HJRT52DHQ2HS1QE".parse().unwrap()
    }

    /// Facts whose only cause is finding `id`, found at `at_ms`.
    fn found(id: i64, at_ms: i64) -> SessionFacts {
        let live = LiveState {
            run: RunState::Running { run: RunSeq(1) },
            ..LiveState::default()
        };
        let control = Control {
            unread_finding: Some(UnreadFinding {
                id: FindingId(id),
                watch: WatchId("w1".into()),
                at_ms,
                title: "Pikler triangles".into(),
                preview: "€70 · Vantaa".into(),
                items: 1,
            }),
            ..Control::default()
        };
        SessionFacts::from_live(&session(), &live, 0).with_control(&session(), &live, &control)
    }

    fn raised(edges: &[ServerMsg]) -> Vec<(String, bool)> {
        edges
            .iter()
            .filter_map(|e| match e {
                ServerMsg::AttentionRaised {
                    cause_id, reason, ..
                } => Some((
                    cause_id.clone(),
                    matches!(reason, Some(AttentionReason::WatchFound { .. })),
                )),
                _ => None,
            })
            .collect()
    }

    /// A finding committed before the startup scan finished raises
    /// nothing; one after it is raised once, and a later batch on its own.
    #[test]
    fn findings_before_startup_stay_silent() {
        let s = session();
        let mut a = Attention::default();
        a.track(s, &found(1, 50), false, 60, || None);
        assert!(a.take_edges().is_empty());
        a.track(s, &found(1, 50), false, 200, || Some(100));
        assert!(raised(&a.take_edges()).is_empty());
        a.track(s, &found(2, 150), false, 200, || Some(100));
        let edges = a.take_edges();
        assert_eq!(raised(&edges), [(format!("watch-finding:{s}:2"), true)]);
        assert!(edges.iter().any(|e| matches!(
            e,
            ServerMsg::AttentionCleared { cause_id, .. } if *cause_id == format!("watch-finding:{s}:1")
        )));
        a.track(s, &found(2, 150), false, 300, || Some(100));
        assert!(raised(&a.take_edges()).is_empty());
    }

    /// A snoozed or set-aside session raises no edge for a finding, and
    /// the finding, an unread completion, doesn't wake its snooze.
    #[test]
    fn a_finding_doesnt_reach_a_snoozed_session() {
        let s = session();
        let mut a = Attention::default();
        a.track(s, &found(1, 150), true, 200, || Some(100));
        assert!(a.take_edges().is_empty());
        // Woken later, it isn't raised then either.
        a.track(s, &found(1, 150), false, 300, || Some(100));
        assert!(raised(&a.take_edges()).is_empty());

        let db = Connection::open_in_memory().unwrap();
        let mut stored = disposition::Stored {
            generation: 1,
            snooze: Some(disposition::Snooze {
                since_ms: 0,
                until_ms: None,
                baseline: Vec::new(),
            }),
            archived_ms: None,
        };
        a.reported(s);
        a.reconcile(s, 400, &found(3, 350), &mut stored, &db, || Some(100));
        assert!(stored.snooze.is_some());
    }
}
