//! Reconnect catch-up and "While away" summary derivation for remote hosts.
//!
//! On reconnect to a remote daemon, the app combines:
//! 1. Current unresolved attention requests from the fresh `Index` snapshot.
//! 2. Durable activity events fetched via `FetchReq::ActivitySince`.
//!
//! Activity cursors advance strictly to the last processed event sequence
//! (`rows.last().seq`), or to the server's high-water watermark `seq` only
//! when `rows` is empty and `truncated` is true. Summaries never infer
//! activity from elapsed wall time, never trigger desktop notification
//! replays, and never mark chats read.

use std::collections::{BTreeMap, BTreeSet};

use chasm_model::SessionId;
use chasm_protocol::{AttentionRank, AttentionReason, RemoteActivity, RemoteActivityKind};

use crate::hosts::ServerId;
use crate::sidebar::hosts::{
    WhileAwayKind, WhileAwayLink, WhileAwaySummary, build_while_away_headline,
};
use crate::sidebar::model::{AgentRow, SidebarModel};
use crate::workspace::Selection;

/// Maximum number of pages fetched in one reconnect catch-up pass so a
/// misbehaving or rapidly growing log cannot spin forever.
pub const MAX_ACTIVITY_PAGES: u8 = 8;

/// Page size requested from `FetchReq::ActivitySince`.
pub const ACTIVITY_PAGE_LIMIT: u32 = 200;

/// Computes the next persisted activity cursor for one `ActivitySince` page.
///
/// Per `chasm_protocol::FetchBody::ActivitySince`, `high_water_seq` may exceed
/// the last returned row when the page is capped by `limit`, so advancing to
/// `high_water_seq` after a non-empty page would silently skip events.
pub fn next_activity_cursor(
    prev_cursor: u64,
    rows: &[RemoteActivity],
    high_water_seq: u64,
    truncated: bool,
) -> u64 {
    match rows.last() {
        Some(last) => last.seq.max(prev_cursor),
        None if truncated => high_water_seq.max(prev_cursor),
        None => prev_cursor,
    }
}

/// Returns whether a request with an optional unix-millisecond deadline has
/// already expired at `now_ms`.
pub fn is_request_expired(deadline_ms: Option<i64>, now_ms: i64) -> bool {
    deadline_ms.is_some_and(|d| d <= now_ms)
}

/// Accumulates paginated `ActivitySince` results for one `(ServerId, connection)`.
#[derive(Clone, Debug)]
pub struct PendingRecovery {
    pub connection: u64,
    pub generation: u64,
    pub cursor: u64,
    pub pages_fetched: u8,
    pub rows: Vec<RemoteActivity>,
    pub seen_seqs: BTreeSet<u64>,
    pub truncated: bool,
}

impl PendingRecovery {
    pub fn new(connection: u64, generation: u64, initial_cursor: u64) -> Self {
        Self {
            connection,
            generation,
            cursor: initial_cursor,
            pages_fetched: 0,
            rows: Vec::new(),
            seen_seqs: BTreeSet::new(),
            truncated: false,
        }
    }

    /// Merges one page and returns `(next_cursor, should_fetch_more)`.
    pub fn absorb_page(
        &mut self,
        page: &[RemoteActivity],
        high_water_seq: u64,
        truncated: bool,
        page_limit: u32,
    ) -> (u64, bool) {
        self.pages_fetched = self.pages_fetched.saturating_add(1);
        self.truncated |= truncated;
        let prev = self.cursor;
        for row in page {
            if row.seq > prev && self.seen_seqs.insert(row.seq) {
                self.rows.push(row.clone());
            }
        }
        let next = next_activity_cursor(prev, page, high_water_seq, truncated);
        self.cursor = next;
        let more = !page.is_empty()
            && page.len() >= page_limit as usize
            && next > prev
            && next < high_water_seq
            && self.pages_fetched < MAX_ACTIVITY_PAGES;
        (next, more)
    }
}

/// Tracks active reconnect catch-up operations per remote server.
#[derive(Default)]
pub struct RecoveryTracker {
    next_gen: u64,
    pending: BTreeMap<ServerId, PendingRecovery>,
}

impl RecoveryTracker {
    pub fn begin(
        &mut self,
        server_id: ServerId,
        connection: u64,
        initial_cursor: u64,
    ) -> (u64, u64) {
        self.next_gen = self.next_gen.wrapping_add(1).max(1);
        let generation = self.next_gen;
        self.pending.insert(
            server_id,
            PendingRecovery::new(connection, generation, initial_cursor),
        );
        (generation, initial_cursor)
    }

    pub fn is_current(&self, server_id: &ServerId, connection: u64, generation: u64) -> bool {
        self.pending
            .get(server_id)
            .is_some_and(|p| p.connection == connection && p.generation == generation)
    }

    pub fn pending_mut(
        &mut self,
        server_id: &ServerId,
        connection: u64,
        generation: u64,
    ) -> Option<&mut PendingRecovery> {
        let p = self.pending.get_mut(server_id)?;
        (p.connection == connection && p.generation == generation).then_some(p)
    }

    pub fn finish(&mut self, server_id: &ServerId, generation: u64) -> Option<PendingRecovery> {
        if self
            .pending
            .get(server_id)
            .is_some_and(|p| p.generation == generation)
        {
            self.pending.remove(server_id)
        } else {
            None
        }
    }

    pub fn cancel(&mut self, server_id: &ServerId) {
        self.pending.remove(server_id);
    }
}

/// The causes for attention of a server's agents.
pub type Causes = BTreeSet<(SessionId, String)>;

pub fn causes(model: &SidebarModel) -> Causes {
    (model.agents())
        .filter_map(|a| Some((a.id, a.effective.as_ref()?.cause_id.clone())))
        .collect()
}

/// Whether the user is still waited for, rather than told of something that
/// happened.
fn is_request(reason: &AttentionReason) -> bool {
    matches!(
        reason,
        AttentionReason::Secret {}
            | AttentionReason::Approval { .. }
            | AttentionReason::Question {}
            | AttentionReason::UnsupportedRequest { .. }
    )
}

/// Why `agent` waits when that is a finished turn nobody has read.
fn finished(agent: &AgentRow) -> Option<&chasm_protocol::EffectiveAttention> {
    agent.effective.as_ref().filter(|e| {
        agent.needs_attention()
            && matches!(e.reason, AttentionReason::TurnCompleted {})
            && e.rank == AttentionRank::FinishedUnread
    })
}

/// Builds a compact, deduplicated [`WhileAwaySummary`] combining current
/// attention requests (always ordered first), newly fetched durable
/// activity rows, and the agents that failed or finished since. `known` is
/// what the app knew when it was last connected; before it ever was, only
/// requests are listed.
/// Returns `None` when nothing warrants a summary banner.
#[allow(clippy::too_many_arguments)]
pub fn build_while_away_summary(
    server_id: ServerId,
    model: &SidebarModel,
    existing: Option<&WhileAwaySummary>,
    new_activity: &[RemoteActivity],
    known: Option<&Causes>,
    truncated: bool,
    request_deadlines: &BTreeMap<SessionId, i64>,
    now_ms: i64,
) -> Option<WhileAwaySummary> {
    let (new_activity, truncated) = match known {
        Some(_) => (new_activity, truncated),
        None => (&[][..], false),
    };
    let is_new = |cause: &(SessionId, String)| known.is_some_and(|known| !known.contains(cause));
    let listed_before = |(id, cause): &(SessionId, String)| {
        (existing.iter().flat_map(|s| &s.links))
            .any(|l| l.target.agent() == Some(*id) && l.cause.as_ref() == Some(cause))
    };
    let mut seen_seqs: BTreeSet<u64> = existing
        .map(|s| s.seen_activity_seqs.iter().copied().collect())
        .unwrap_or_default();
    // Always regenerate current request links from the fresh Index snapshot so
    // resolved requests disappear and replaced causes are never double-counted.
    let mut seen_causes: BTreeSet<(SessionId, String)> = BTreeSet::new();
    let mut links: Vec<WhileAwayLink> = existing
        .into_iter()
        .flat_map(|s| s.links.iter())
        .filter(|l| l.kind != WhileAwayKind::Request)
        .cloned()
        .collect();
    let partial_history = existing.is_some_and(|s| s.partial_history) || truncated;

    // 1. Derive current outstanding attention requests from fresh state.
    for agent in model.agents() {
        if !agent.needs_attention() {
            continue;
        }
        let Some(eff) = &agent.effective else {
            continue;
        };
        if eff.rank != AttentionRank::NeedsYou {
            continue;
        }
        let key = (agent.id, eff.cause_id.clone());
        if !is_request(&eff.reason) && !is_new(&key) && !listed_before(&key) {
            continue;
        }
        let expired = is_request_expired(request_deadlines.get(&agent.id).copied(), now_ms);
        if seen_causes.insert(key) {
            links.push(WhileAwayLink {
                label: request_label(agent, &eff.reason),
                target: Selection::Agent(agent.id),
                kind: WhileAwayKind::Request,
                cause: Some(eff.cause_id.clone()),
                at_ms: Some(eff.cause_ms),
                expired,
            });
        }
    }

    // 2. Append deduplicated activity rows and coordinators.
    let mut coordinator_added: BTreeSet<SessionId> = links
        .iter()
        .filter(|l| l.kind == WhileAwayKind::Coordinator)
        .filter_map(|l| l.target.agent())
        .collect();
    for row in new_activity {
        if !seen_seqs.insert(row.seq) {
            continue;
        }
        // A finish that was read, or that is for the agent it was reported
        // to to act on, is no news.
        let finish = match &row.kind {
            RemoteActivityKind::WorkerCompleted {} => {
                match model.agent(row.session).and_then(finished) {
                    Some(finish) => Some(finish.cause_id.clone()),
                    None => continue,
                }
            }
            _ => None,
        };
        if let Some(parent) = row.parent
            && coordinator_added.insert(parent)
        {
            let name = model
                .agent(parent)
                .map(|a| a.title.clone())
                .unwrap_or_else(|| "Coordinator".to_owned());
            links.push(WhileAwayLink {
                label: name,
                target: Selection::Agent(parent),
                kind: WhileAwayKind::Coordinator,
                cause: None,
                at_ms: Some(row.at_ms),
                expired: false,
            });
        }
        let kind = WhileAwayKind::from_activity(&row.kind);
        let label = match (&row.kind, row.summary.as_deref()) {
            (_, Some(s)) if !s.trim().is_empty() => s.trim().to_owned(),
            (RemoteActivityKind::WorkerMerged {}, _) => {
                format!("Merged {}", activity_name(model, row))
            }
            (RemoteActivityKind::WorkerCompleted {}, _) => {
                format!("Finished {}", activity_name(model, row))
            }
            (RemoteActivityKind::WorkerStarted {}, _) => {
                format!("Started {}", activity_name(model, row))
            }
        };
        links.push(WhileAwayLink {
            label,
            target: Selection::Agent(row.session),
            kind,
            cause: finish,
            at_ms: Some(row.at_ms),
            expired: false,
        });
    }

    // 3. Turns that ended with nobody having read them, each agent once: one
    // whose work is listed already isn't listed again, and one read since
    // the last summary goes.
    let earlier: BTreeSet<SessionId> = (links.iter())
        .filter(|l| l.kind == WhileAwayKind::Finished)
        .filter_map(|l| l.target.agent())
        .collect();
    links.retain(|l| l.kind != WhileAwayKind::Finished);
    let listed: BTreeSet<SessionId> = (links.iter())
        .filter(|l| l.kind != WhileAwayKind::Started)
        .filter_map(|l| l.target.agent())
        .collect();
    for agent in model.agents() {
        let Some(cause) = finished(agent) else {
            continue;
        };
        if listed.contains(&agent.id)
            || !(earlier.contains(&agent.id) || is_new(&(agent.id, cause.cause_id.clone())))
        {
            continue;
        }
        links.push(WhileAwayLink {
            label: format!("Finished: {}", agent.title),
            target: Selection::Agent(agent.id),
            kind: WhileAwayKind::Finished,
            cause: Some(cause.cause_id.clone()),
            at_ms: Some(cause.cause_ms),
            expired: false,
        });
    }

    // Current requests first, then coordinator, merged, completed, started.
    links.sort_by_key(|l| (l.kind.sort_rank(), std::cmp::Reverse(l.at_ms.unwrap_or(0))));

    if links.is_empty() && !partial_history {
        return None;
    }

    Some(WhileAwaySummary {
        server_id,
        headline: headline(&links, model),
        partial_history,
        links,
        seen_activity_seqs: seen_seqs.into_iter().collect(),
    })
}

/// Takes out of `summary` what `model` says was answered or read since, and
/// returns whether that was anything.
pub fn settle(summary: &mut WhileAwaySummary, model: &SidebarModel) -> bool {
    let before = summary.links.len();
    summary.links.retain(|link| {
        link.cause.is_none()
            || (link.target.agent())
                .and_then(|id| model.agent(id))
                .filter(|agent| agent.needs_attention())
                .and_then(|agent| agent.effective.as_ref())
                .is_some_and(|e| Some(&e.cause_id) == link.cause.as_ref())
    });
    if summary.links.len() == before {
        return false;
    }
    // A coordinator is there for its workers' news.
    if (summary.links.iter()).all(|l| l.kind == WhileAwayKind::Coordinator) {
        summary.links.clear();
    }
    summary.headline = headline(&summary.links, model);
    true
}

fn headline(links: &[WhileAwayLink], model: &SidebarModel) -> String {
    let (mut merged, mut completed, mut started) = (0usize, 0usize, 0usize);
    let mut agents_finished = 0usize;
    let (mut approvals, mut questions, mut other_requests) = (0usize, 0usize, 0usize);
    let mut failed = 0usize;
    for link in links {
        match link.kind {
            WhileAwayKind::Merged => merged += 1,
            WhileAwayKind::Completed => completed += 1,
            WhileAwayKind::Started => started += 1,
            WhileAwayKind::Finished => agents_finished += 1,
            WhileAwayKind::Coordinator => {}
            WhileAwayKind::Request => {
                if let Some(id) = link.target.agent()
                    && let Some(eff) = model.agent(id).and_then(|a| a.effective.as_ref())
                {
                    match eff.reason {
                        AttentionReason::Approval { .. } => approvals += 1,
                        AttentionReason::Question {} => questions += 1,
                        AttentionReason::TurnFailed { .. }
                        | AttentionReason::SpawnFailed { .. }
                        | AttentionReason::RunLost { .. } => failed += 1,
                        _ => other_requests += 1,
                    }
                } else {
                    other_requests += 1;
                }
            }
        }
    }
    build_while_away_headline(
        merged,
        completed,
        agents_finished,
        started,
        questions,
        approvals,
        failed,
        other_requests,
    )
}

fn activity_name(model: &SidebarModel, row: &RemoteActivity) -> String {
    model
        .agent(row.session)
        .map(|a| a.title.clone())
        .or_else(|| {
            row.worktree.as_deref().and_then(|p| {
                std::path::Path::new(p)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
            })
        })
        .unwrap_or_else(|| "worker".to_owned())
}

fn request_label(agent: &AgentRow, reason: &AttentionReason) -> String {
    match reason {
        AttentionReason::Approval { tool } => format!("Approve {tool}: {}", agent.title),
        AttentionReason::Question {} => format!("Question: {}", agent.title),
        AttentionReason::Secret {} => format!("Secret: {}", agent.title),
        AttentionReason::TurnFailed { .. } => format!("Failed: {}", agent.title),
        AttentionReason::SignedOut {} => format!("Signed out: {}", agent.title),
        AttentionReason::SpawnFailed { .. } => format!("Start failed: {}", agent.title),
        AttentionReason::SetupStopped { .. } => format!("Setup stopped: {}", agent.title),
        _ => agent.title.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::model::AgentRow;
    use chasm_protocol::{EffectiveAttention, SessionStatus};

    fn sid(n: u16) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn srv() -> ServerId {
        ServerId::parse("srv-build").unwrap()
    }

    fn activity(
        seq: u64,
        kind: RemoteActivityKind,
        session: u16,
        parent: Option<u16>,
    ) -> RemoteActivity {
        RemoteActivity {
            seq,
            kind,
            session: sid(session),
            parent: parent.map(sid),
            worktree: Some("/w/worker".into()),
            project: None,
            summary: None,
            at_ms: 1_700_000_000_000 + seq as i64 * 1000,
        }
    }

    fn agent_with_request(n: u16, cause: &str, reason: AttentionReason) -> AgentRow {
        AgentRow {
            id: sid(n),
            harness: chasm_model::Harness::Claude,
            approvals: Default::default(),
            title: format!("agent-{n}"),
            titled: true,
            cwd: "/w".into(),
            profile: String::new(),
            elsewhere: None,
            status: SessionStatus::Blocked {},
            clock: None,
            open_request: None,
            open_request_ids: Vec::new(),
            unseen: false,
            completed: false,
            unprompted: false,
            last_turn_failed: false,
            needs_you: true,
            effective: Some(EffectiveAttention {
                rank: AttentionRank::NeedsYou,
                reason,
                cause_id: cause.into(),
                cause_ms: 1_700_000_005_000,
            }),
            disposition: None,
            armed: None,
            stop: None,
            draft: false,
            queued: 0,
            underway: false,
            setup: None,
            background: None,
            project: None,
            worktree: None,
            created_ms: 0,
            changed_ms: None,
            last_activity_ms: 0,
            role: Default::default(),
            parent: None,
            model: None,
            subagents: Vec::new(),
            usage_limit: None,
        }
    }

    fn model_with(agents: Vec<AgentRow>) -> SidebarModel {
        SidebarModel {
            other: agents,
            ..SidebarModel::default()
        }
    }

    #[test]
    fn activity_cursor_advances_to_last_row_not_high_water_watermark() {
        let page = vec![
            activity(11, RemoteActivityKind::WorkerMerged {}, 2, Some(1)),
            activity(12, RemoteActivityKind::WorkerMerged {}, 3, Some(1)),
        ];
        // Non-empty page capped below high-water watermark 50 must advance to 12.
        assert_eq!(next_activity_cursor(10, &page, 50, true), 12);
        // Empty truncated page advances to high-water retention watermark.
        assert_eq!(next_activity_cursor(10, &[], 50, true), 50);
        // Empty non-truncated page keeps previous cursor.
        assert_eq!(next_activity_cursor(10, &[], 50, false), 10);
    }

    #[test]
    fn repeated_reconnects_suppress_duplicate_activity_and_requests() {
        let model = model_with(vec![agent_with_request(
            1,
            "cause-q1",
            AttentionReason::Question {},
        )]);
        let rows = vec![
            activity(1, RemoteActivityKind::WorkerMerged {}, 2, Some(1)),
            activity(2, RemoteActivityKind::WorkerMerged {}, 3, Some(1)),
        ];
        let first = build_while_away_summary(
            srv(),
            &model,
            None,
            &rows,
            Some(&Causes::new()),
            false,
            &BTreeMap::new(),
            1_700_000_010_000,
        )
        .unwrap();
        assert_eq!(first.headline, "1 question · 2 workers merged");
        assert_eq!(first.links[0].kind, WhileAwayKind::Request);
        assert!(!first.partial_history);

        // Replaying the exact same activity and request produces identical counts.
        let second = build_while_away_summary(
            srv(),
            &model,
            Some(&first),
            &rows,
            Some(&Causes::new()),
            false,
            &BTreeMap::new(),
            1_700_000_020_000,
        )
        .unwrap();
        assert_eq!(second.headline, "1 question · 2 workers merged");
        assert_eq!(second.links.len(), first.links.len());
    }

    #[test]
    fn agents_that_finished_while_away_are_summed_up_once() {
        let finished = |n: u16, cause: &str, at: i64| {
            let mut a = agent_with_request(n, cause, AttentionReason::TurnCompleted {});
            let e = a.effective.as_mut().unwrap();
            (e.rank, e.cause_ms) = (AttentionRank::FinishedUnread, at);
            (a.status, a.needs_you) = (SessionStatus::Idle {}, false);
            a
        };
        let failed = AttentionReason::TurnFailed {
            message: "overloaded".into(),
        };
        let mut read = finished(4, "read", 900);
        read.effective = None;
        let model = model_with(vec![
            finished(1, "before", 100),
            finished(2, "since", 800),
            agent_with_request(3, "failed", failed),
            read,
            finished(5, "worker", 900),
        ]);
        let rows = [activity(
            1,
            RemoteActivityKind::WorkerCompleted {},
            5,
            Some(6),
        )];
        let sum =
            |model: &SidebarModel, before: Option<&WhileAwaySummary>, known: Option<&Causes>| {
                build_while_away_summary(
                    srv(),
                    model,
                    before,
                    &rows,
                    known,
                    false,
                    &BTreeMap::new(),
                    1_000,
                )
                .unwrap()
            };
        let labels = |s: &WhileAwaySummary| -> Vec<String> {
            s.links.iter().map(|l| l.label.clone()).collect()
        };
        let knew: Causes = [(sid(1), "before".to_owned())].into();
        let first = sum(&model, None, Some(&knew));
        assert_eq!(
            labels(&first),
            [
                "Failed: agent-3",
                "Coordinator",
                "Finished: agent-2",
                "Finished agent-5",
            ]
        );
        assert_eq!(
            first.headline,
            "1 agent failed · 1 agent finished · 1 worker finished"
        );
        // The next drop leaves it there once, until it is read.
        let known = causes(&model);
        assert_eq!(
            labels(&sum(&model, Some(&first), Some(&known))),
            labels(&first)
        );
        let model = model_with(vec![finished(1, "before", 100)]);
        let later = sum(&model, Some(&first), Some(&known));
        assert!(!labels(&later).iter().any(|l| l.starts_with("Finished: ")));
    }

    #[test]
    fn a_worker_whose_finish_is_not_unread_is_not_summed_up() {
        let mut worker = agent_with_request(5, "done", AttentionReason::TurnCompleted {});
        worker.effective.as_mut().unwrap().rank = AttentionRank::FinishedUnread;
        (worker.status, worker.needs_you) = (SessionStatus::Idle {}, false);
        let rows = [activity(
            1,
            RemoteActivityKind::WorkerCompleted {},
            5,
            Some(6),
        )];
        let sum = |model: &SidebarModel, before: Option<&WhileAwaySummary>| {
            let known = Some(&Causes::new());
            build_while_away_summary(
                srv(),
                model,
                before,
                &rows,
                known,
                false,
                &BTreeMap::new(),
                1_000,
            )
        };
        // Its report was lost, so it is the user's to read.
        let unread = model_with(vec![worker.clone()]);
        let mut summary = sum(&unread, None).unwrap();
        assert_eq!(summary.headline, "1 worker finished");
        // Reported to its lead, or read.
        worker.effective = None;
        let quiet = model_with(vec![worker]);
        assert!(sum(&quiet, None).is_none());
        assert!(settle(&mut summary, &quiet));
        assert_eq!(summary.links, []);
    }

    #[test]
    fn truncated_activity_sets_partial_history_notice_even_without_rows() {
        let model = SidebarModel::default();
        let summary = build_while_away_summary(
            srv(),
            &model,
            None,
            &[],
            Some(&Causes::new()),
            true,
            &BTreeMap::new(),
            1_700_000_010_000,
        )
        .unwrap();
        assert!(summary.partial_history);
    }

    #[test]
    fn a_failed_turn_isnt_counted_as_a_request() {
        let failed = AttentionReason::TurnFailed {
            message: "overloaded".into(),
        };
        let model = model_with(vec![
            agent_with_request(1, "a", failed),
            agent_with_request(2, "b", AttentionReason::Question {}),
            agent_with_request(3, "c", AttentionReason::SignedOut {}),
        ]);
        let summary = build_while_away_summary(
            srv(),
            &model,
            None,
            &[],
            Some(&Causes::new()),
            false,
            &BTreeMap::new(),
            1_700_000_010_000,
        );
        assert_eq!(
            summary.unwrap().headline,
            "1 question · 1 agent failed · 1 request"
        );
    }

    #[test]
    fn replaced_request_across_reconnects_drops_resolved_cause() {
        let approval = model_with(vec![agent_with_request(
            1,
            "cause-a",
            AttentionReason::Approval {
                tool: "Bash".into(),
            },
        )]);
        let first = build_while_away_summary(
            srv(),
            &approval,
            None,
            &[],
            Some(&Causes::new()),
            false,
            &BTreeMap::new(),
            1_700_000_010_000,
        )
        .unwrap();
        assert_eq!(first.headline, "1 approval");
        assert_eq!(first.links.len(), 1);

        // Approval resolved and replaced by a question on the same session.
        let question = model_with(vec![agent_with_request(
            1,
            "cause-b",
            AttentionReason::Question {},
        )]);
        let second = build_while_away_summary(
            srv(),
            &question,
            Some(&first),
            &[],
            Some(&Causes::new()),
            false,
            &BTreeMap::new(),
            1_700_000_020_000,
        )
        .unwrap();
        assert_eq!(second.headline, "1 question");
        assert_eq!(second.links.len(), 1);
    }

    #[test]
    fn expired_approval_marks_link_expired() {
        let model = model_with(vec![agent_with_request(
            7,
            "cause-ap",
            AttentionReason::Approval {
                tool: "Bash".into(),
            },
        )]);
        let mut deadlines = BTreeMap::new();
        deadlines.insert(sid(7), 1_000);
        let summary = build_while_away_summary(
            srv(),
            &model,
            None,
            &[],
            Some(&Causes::new()),
            false,
            &deadlines,
            2_000,
        )
        .unwrap();
        assert!(summary.links[0].expired);
        assert!(is_request_expired(Some(1_000), 2_000));
        assert!(!is_request_expired(Some(3_000), 2_000));
        assert!(!is_request_expired(None, 2_000));
    }

    #[test]
    fn recovery_tracker_rejects_stale_or_cancelled_generations() {
        let mut tracker = RecoveryTracker::default();
        let s = srv();
        let (g1, _) = tracker.begin(s.clone(), 1, 0);
        let (g2, _) = tracker.begin(s.clone(), 2, 5);
        assert!(!tracker.is_current(&s, 1, g1));
        assert!(tracker.is_current(&s, 2, g2));
        tracker.cancel(&s);
        assert!(!tracker.is_current(&s, 2, g2));
    }
}
