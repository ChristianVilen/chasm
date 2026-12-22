//! What the global actor tracks of each session's attention causes: the
//! edges to publish when a cause comes or goes, when the next cause lapses,
//! and when a snooze is to end.
//!
//! The tracker holds no session facts or dispositions; the actor lends them
//! to each call, and the edges it queues are taken with
//! [`Attention::take_edges`] to go out after the row updates before them.

use std::collections::{BTreeMap, HashSet};

use chasm_model::SessionId;
use chasm_protocol::{AttentionRank, AttentionReason, EffectiveAttention, ServerMsg};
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
    /// Cause IDs already emitted via `AttentionRaised` in this daemon lifetime,
    /// keyed by session so `forget` releases them cleanly.
    raised: BTreeMap<SessionId, HashSet<String>>,
    /// Sessions whose startup open-request check has already run (both remote
    /// and non-remote once recovery completes, avoiding repeated DB queries).
    open_reconciled: HashSet<SessionId>,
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
        self.open_reconciled.remove(&id);
        self.raised.remove(&id);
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

    /// Whether `id`'s startup open-request check has already run.
    pub fn is_open_reconciled(&self, id: SessionId) -> bool {
        self.open_reconciled.contains(&id)
    }

    /// Reconciles outstanding `NeedsYou` causes for every pending session in
    /// `sessions` using a single batch `remote_session_ids(db)` query. When the
    /// query fails, no session is marked in `open_reconciled` so transient SQL
    /// errors remain retryable.
    pub fn reconcile_pending<'a>(
        &mut self,
        db: &Connection,
        sessions: impl IntoIterator<Item = (SessionId, &'a SessionFacts, bool)>,
        now: i64,
        recovered: impl FnOnce() -> Option<i64>,
    ) {
        if self.live_since(recovered).is_none() {
            return;
        }
        let pending: Vec<(SessionId, &'a SessionFacts, bool)> = sessions
            .into_iter()
            .filter(|(id, _, _)| !self.open_reconciled.contains(id))
            .collect();
        if pending.is_empty() {
            return;
        }
        let remote_ids = match crate::remote::remote_session_ids(db) {
            Ok(ids) => ids,
            // Do not mark sessions reconciled on transient SQL errors.
            Err(e) => {
                eprintln!("chasmd: cannot list remote sessions for attention: {e}");
                return;
            }
        };
        let live_since = self.live_since;
        for (id, facts, quiet) in pending {
            self.reconcile_open(id, facts, remote_ids.contains(&id), quiet, now, || {
                live_since
            });
        }
    }

    /// Reconciles outstanding `NeedsYou` causes already open at startup once
    /// recovery finishes and `id`'s facts are whole, deduplicating by cause ID
    /// against both live tracking and prior reconciliation calls. Non-remote
    /// sessions are simply marked reconciled so they are never queried again.
    pub fn reconcile_open(
        &mut self,
        id: SessionId,
        facts: &SessionFacts,
        is_remote: bool,
        quiet: bool,
        now: i64,
        recovered: impl FnOnce() -> Option<i64>,
    ) {
        if self.live(id, recovered).is_none() {
            return;
        }
        if !self.open_reconciled.insert(id) || !is_remote || quiet {
            return;
        }
        let raised = self.raised.entry(id).or_default();
        for a in facts
            .in_force_at(now)
            .filter(|a| a.rank == AttentionRank::NeedsYou)
        {
            if raised.insert(a.cause_id.clone()) {
                self.edges.push(ServerMsg::AttentionRaised {
                    cause_id: a.cause_id.clone(),
                    session: id,
                    at_ms: a.cause_ms,
                    reason: Some(a.reason.clone()),
                });
            }
        }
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
        let deadline = snooze.and_then(|s| tracked.retry_ms.or(s.deadline_ms()));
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
    /// and are known, so none is raised when it wakes or is restored. A
    /// finish the user marked unread is no news either.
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
            let raised = self.raised.entry(id).or_default();
            for a in &next {
                let marked = facts.marked_unread && a.reason == AttentionReason::TurnCompleted {};
                if a.cause_ms > since
                    && !marked
                    && !tracked.known.contains(&a.cause_id)
                    && raised.insert(a.cause_id.clone())
                {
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
    /// once its facts are whole, on an urgent cause in force that wakes
    /// it. A checkpoint short of its run's end may be stale, so what it
    /// shows wakes nothing until the session actor reports.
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
        let due = snooze.deadline_ms().is_some_and(|at| at <= now);
        let needed = live
            && tracked.fresh
            && facts
                .in_force_at(now)
                .any(|a| a.rank == AttentionRank::NeedsYou && snooze.woken_by(&a.cause_id));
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
    use super::*;
    use chasm_model::{LiveState, OpenRequest, Request, RequestId, RunSeq};

    fn session(n: u8) -> SessionId {
        format!("01ARZ3NDEKTSV4RRFFQ69G5FB{}", (b'0' + n) as char)
            .parse()
            .unwrap()
    }

    fn facts_with_request(session: &SessionId, provider: &str, cause_ms: i64) -> SessionFacts {
        let mut live = LiveState::default();
        live.open_requests.push(OpenRequest {
            id: RequestId {
                run: RunSeq(1),
                provider: provider.to_owned(),
            },
            req: Request::Approval {
                tool: "Bash".into(),
                input: serde_json::json!({}),
                item: None,
                always: None,
                options: None,
                subagent: None,
                flagged: None,
            },
            opened_ms: cause_ms,
        });
        SessionFacts::from_live(session, &live, cause_ms)
    }

    #[test]
    fn reconcile_open_surfaces_startup_requests_once_and_dedups_against_live_track() {
        let mut attn = Attention::default();
        let s1 = session(1);
        let quiet_s = session(2);
        let facts = facts_with_request(&s1, "p1", 100);
        let expected_cause = facts.in_force_at(600).next().unwrap().cause_id.clone();
        let recovered = || Some(500);

        // Silent seeding during startup misses the pre-existing request.
        attn.track(s1, &facts, false, 600, recovered);
        assert!(attn.take_edges().is_empty());

        // Startup open-request reconciliation raises it once.
        attn.reconcile_open(s1, &facts, true, false, 600, recovered);
        let edges = attn.take_edges();
        assert_eq!(edges.len(), 1);
        assert!(matches!(
            &edges[0],
            ServerMsg::AttentionRaised { cause_id, session, .. }
            if cause_id == &expected_cause && *session == s1
        ));

        // Repeated reconciliation and live track do not duplicate the cause.
        attn.reconcile_open(s1, &facts, true, false, 650, recovered);
        attn.track(s1, &facts, false, 650, recovered);
        assert!(attn.take_edges().is_empty());

        // Quiet sessions stay silent.
        let quiet_facts = facts_with_request(&quiet_s, "p2", 100);
        attn.reconcile_open(quiet_s, &quiet_facts, true, true, 650, recovered);
        assert!(attn.take_edges().is_empty());
    }

    #[test]
    fn reconcile_pending_leaves_sessions_retryable_on_sql_error() {
        let mut attn = Attention::default();
        let s_remote = session(1);
        let s_local = session(2);
        let f_remote = facts_with_request(&s_remote, "p1", 100);
        let f_local = facts_with_request(&s_local, "p2", 100);
        let recovered = || Some(500);

        // Missing schema triggers a SQL error: neither session may be marked reconciled.
        let empty_db = Connection::open_in_memory().unwrap();
        attn.reconcile_pending(
            &empty_db,
            [(s_remote, &f_remote, false), (s_local, &f_local, false)],
            600,
            recovered,
        );
        assert!(!attn.is_open_reconciled(s_remote));
        assert!(!attn.is_open_reconciled(s_local));
        assert!(attn.take_edges().is_empty());

        // Once the DB is readable, retrying reconciles both sessions in one batch.
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        crate::command::insert_session(
            &db,
            s_remote,
            "default",
            "/tmp",
            chasm_model::Harness::Claude,
            false,
            1,
        )
        .unwrap();
        db.execute(
            "INSERT INTO launch_requests \
             (request_id, digest, state, project_id, worktree_path, \
              session_id, prompt_action_id, created_at, updated_at) \
             VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FA1', 'd', 'accepted', 'p1', '/wt/r', \
                     ?1, '01ARZ3NDEKTSV4RRFFQ69G5FA2', 1, 1)",
            [s_remote.to_string()],
        )
        .unwrap();

        attn.reconcile_pending(
            &db,
            [(s_remote, &f_remote, false), (s_local, &f_local, false)],
            600,
            recovered,
        );
        assert!(attn.is_open_reconciled(s_remote));
        assert!(attn.is_open_reconciled(s_local));
        let edges = attn.take_edges();
        assert_eq!(edges.len(), 1);
        assert!(matches!(
            &edges[0],
            ServerMsg::AttentionRaised { session, .. } if *session == s_remote
        ));
    }
}
