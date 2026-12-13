//! When a banner is due, decided without GPUI.
//!
//! A banner starts from a fresh edge: chasmd raises one only for a cause
//! that arose live, never for what it finds at startup, in recovery or in
//! a snapshot. A session's edges coalesce for [`COALESCE`]; then its
//! current `Index` row decides. The row's effective cause must be one of
//! the burst's own, so a raised cause masked behind an older one never
//! posts the older one; the session must be neither snoozed nor archived,
//! and its agent not visible. Each cause is taken once per process.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chasm_config::{NotificationSound, NotificationSounds};
use chasm_model::SessionId;
use chasm_protocol::{AttentionRank, AttentionReason, Key, Row, SessionSummary};

use crate::sync::AttentionEdge;

/// How long a session's edges gather before its banner is decided.
pub const COALESCE: Duration = Duration::from_millis(350);

/// A banner to post.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Banner {
    pub session: SessionId,
    pub cause_id: String,
    /// The session's project's name, if the `Index` has it.
    pub title: Option<String>,
    pub body: &'static str,
    pub rank: AttentionRank,
}

impl Banner {
    pub fn sound<'a>(&self, sounds: &'a NotificationSounds) -> Option<&'a NotificationSound> {
        match self.rank {
            AttentionRank::NeedsYou => sounds.needs_you.as_ref(),
            AttentionRank::FinishedUnread => sounds.finished.as_ref(),
        }
    }
}

#[derive(Debug)]
struct Burst {
    due: Instant,
    causes: HashSet<String>,
}

#[derive(Debug, Default)]
pub struct Policy {
    pending: HashMap<SessionId, Burst>,
    /// Causes raised once already in this process.
    taken: HashSet<String>,
}

impl Policy {
    /// Follows one edge. A cause raised before is not news again: a
    /// reconnect can bring it back.
    pub fn edge(&mut self, edge: &AttentionEdge, now: Instant) {
        match edge {
            AttentionEdge::Raised { session, cause_id } => {
                if !self.taken.insert(cause_id.clone()) {
                    return;
                }
                let burst = self.pending.entry(*session).or_insert_with(|| Burst {
                    due: now,
                    causes: HashSet::new(),
                });
                burst.due = now + COALESCE;
                burst.causes.insert(cause_id.clone());
            }
            AttentionEdge::Cleared { session, cause_id } => {
                if let Some(burst) = self.pending.get_mut(session) {
                    burst.causes.remove(cause_id);
                    if burst.causes.is_empty() {
                        self.pending.remove(session);
                    }
                }
            }
            // Posted as they come, not in bursts.
            AttentionEdge::Notice { .. } | AttentionEdge::WorktreeRemoved { .. } => {}
        }
    }

    /// Drops every waiting burst, as when the `Index` stops being current
    /// or banners are turned off. Taken causes stay taken.
    pub fn reset(&mut self) {
        self.pending.clear();
    }

    /// When the next burst is due.
    pub fn next_due(&self) -> Option<Instant> {
        self.pending.values().map(|b| b.due).min()
    }

    /// Ends the bursts due by `now`, returning the banners they earn
    /// against the current `Index` rows and what is visible.
    pub fn due(
        &mut self,
        now: Instant,
        rows: &HashMap<Key, Row>,
        visible: impl Fn(SessionId) -> bool,
    ) -> Vec<Banner> {
        let mut due: Vec<(Instant, SessionId)> = self
            .pending
            .iter()
            .filter(|(_, b)| b.due <= now)
            .map(|(id, b)| (b.due, *id))
            .collect();
        due.sort();
        due.into_iter()
            .filter_map(|(_, session)| {
                let burst = self.pending.remove(&session)?;
                let Some(Row::Session(row)) = rows.get(&Key::Session { id: session }) else {
                    return None;
                };
                let cause = row.effective_attention.as_ref()?;
                if row.disposition.is_some()
                    || !burst.causes.contains(&cause.cause_id)
                    || visible(session)
                {
                    return None;
                }
                Some(Banner {
                    session,
                    cause_id: cause.cause_id.clone(),
                    title: project_name(row, rows),
                    body: body(&cause.reason),
                    rank: cause.rank,
                })
            })
            .collect()
    }
}

fn project_name(row: &SessionSummary, rows: &HashMap<Key, Row>) -> Option<String> {
    let id = row.project.clone()?;
    match rows.get(&Key::Project { id }) {
        Some(Row::Project(project)) => Some(project.name.clone()),
        _ => None,
    }
}

/// The banner's words for a cause. Fixed, so no prompt, command, tool or
/// error text leaves the app.
pub fn body(reason: &AttentionReason) -> &'static str {
    match reason {
        AttentionReason::Approval { .. } => "An agent is waiting for approval",
        AttentionReason::Secret {} => "Secret requested",
        AttentionReason::Question {} => "An agent has a question",
        AttentionReason::UnsupportedRequest { .. } => "An agent needs you",
        AttentionReason::RateLimited { .. } => "An agent hit a rate limit",
        AttentionReason::TurnFailed { .. } => "An agent's turn failed",
        AttentionReason::SignedOut {} => "agy is signed out",
        AttentionReason::SpawnFailed { .. } => "An agent failed to start",
        AttentionReason::RunLost { .. } => "An agent stopped unexpectedly",
        AttentionReason::TurnCompleted {} => "An agent finished",
    }
}

/// The Dock's count: sessions that need the user, neither snoozed nor
/// archived, and whose agent isn't visible, as for a banner. One the user
/// stops looking at counts again while it still needs them.
pub fn badge_count<'a>(
    rows: impl IntoIterator<Item = &'a Row>,
    visible: impl Fn(SessionId) -> bool,
) -> usize {
    rows.into_iter()
        .filter(|row| {
            matches!(row, Row::Session(s)
                if s.disposition.is_none()
                    && s.effective_attention.as_ref()
                        .is_some_and(|a| a.rank == AttentionRank::NeedsYou)
                    && !visible(s.id))
        })
        .count()
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{
        Disposition, EffectiveAttention, ProjectId, ProjectRow, SessionStatus, SnoozeUntil,
    };

    use super::*;

    fn id(n: u8) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T0V{}", (b'0' + n) as char)
            .parse()
            .unwrap()
    }

    fn row(session: SessionId, cause: Option<(&str, AttentionReason)>) -> Row {
        Row::Session(SessionSummary {
            parent: None,
            side_chat_of: None,
            profile: String::new(),
            harness: chasm_protocol::Harness::Claude,
            approvals: Default::default(),
            model: None,
            mode: None,
            effort: None,
            defaults: None,
            run_approvals: None,
            id: session,
            cwd: "/w".into(),
            project: Some(ProjectId("p".into())),
            worktree: None,
            title: Some("fix the thing".into()),
            status: SessionStatus::Blocked {},
            clock: None,
            effective_attention: cause.map(|(cause_id, reason)| EffectiveAttention {
                rank: reason.rank(),
                reason,
                cause_id: cause_id.into(),
                cause_ms: 1,
            }),
            unseen: false,
            completed: false,
            disposition: None,
            stop: None,
            draft_preview: None,
            queued: 0,
            background: None,
            subagents: Vec::new(),
            open_request: None,
            open_request_ids: Vec::new(),
            created_ms: 0,
            last_activity_ms: 0,
        })
    }

    fn approval() -> AttentionReason {
        AttentionReason::Approval {
            tool: "Bash".into(),
        }
    }

    fn rows(list: impl IntoIterator<Item = Row>) -> HashMap<Key, Row> {
        let mut rows: HashMap<Key, Row> = list.into_iter().map(|r| (r.key(), r)).collect();
        let project = Row::Project(ProjectRow {
            former: Vec::new(),
            profile: None,
            id: ProjectId("p".into()),
            name: "Chasm".into(),
            root: "/w".into(),
            common_git_dir: Some("/w/.git".into()),
            kind: Default::default(),
            last_harness: None,
        });
        rows.insert(project.key(), project);
        rows
    }

    fn raised(session: SessionId, cause: &str) -> AttentionEdge {
        AttentionEdge::Raised {
            session,
            cause_id: cause.into(),
        }
    }

    fn cleared(session: SessionId, cause: &str) -> AttentionEdge {
        AttentionEdge::Cleared {
            session,
            cause_id: cause.into(),
        }
    }

    const HIDDEN: fn(SessionId) -> bool = |_| false;

    #[test]
    fn secret_attention_is_generic() {
        let start = Instant::now();
        let rows = rows([row(id(1), Some(("secret", AttentionReason::Secret {})))]);
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "secret"), start);
        let banners = policy.due(start + COALESCE, &rows, HIDDEN);
        assert_eq!(banners[0].body, "Secret requested");
        assert_eq!(banners[0].rank, AttentionRank::NeedsYou);
    }

    #[test]
    fn a_raised_edge_posts_once_its_burst_is_due() {
        let t0 = Instant::now();
        let rows = rows([row(id(1), Some(("a", approval())))]);
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "a"), t0);
        assert_eq!(policy.next_due(), Some(t0 + COALESCE));
        assert!(policy.due(t0 + COALESCE / 2, &rows, HIDDEN).is_empty());
        assert_eq!(
            policy.due(t0 + COALESCE, &rows, HIDDEN),
            [Banner {
                session: id(1),
                cause_id: "a".into(),
                title: Some("Chasm".into()),
                body: "An agent is waiting for approval",
                rank: AttentionRank::NeedsYou,
            }]
        );
        assert_eq!(policy.next_due(), None);
    }

    #[test]
    fn sounds_follow_only_the_effective_unsuppressed_cause() {
        let sounds = chasm_config::parse(
            "notifications: { sound: { needs_you: Glass, finished: Ping, shell: Pop } }",
            "test",
            std::path::Path::new("/"),
        )
        .config
        .unwrap()
        .notification_sounds;
        let t = Instant::now();
        let rows = rows([
            row(id(1), Some(("ask", approval()))),
            row(id(2), Some(("done", AttentionReason::TurnCompleted {}))),
            row(id(3), Some(("visible", approval()))),
        ]);
        let mut policy = Policy::default();
        let edges = [
            raised(id(1), "masked"),
            raised(id(1), "ask"),
            raised(id(2), "done"),
            raised(id(3), "visible"),
        ];
        for edge in &edges {
            policy.edge(edge, t);
        }
        let banners = policy.due(t + COALESCE, &rows, |id_| id_ == id(3));
        assert_eq!(
            banners
                .iter()
                .map(|b| b.sound(&sounds).map(NotificationSound::name))
                .collect::<Vec<_>>(),
            [Some("Glass"), Some("Ping")]
        );
        for edge in &edges {
            policy.edge(edge, t);
        }
        assert!(policy.due(t + COALESCE, &rows, HIDDEN).is_empty());
    }

    #[test]
    fn a_baseline_without_an_edge_posts_nothing() {
        // A snapshot full of causes, as on launch or a reconnect.
        let rows = rows([
            row(id(1), Some(("a", approval()))),
            row(id(2), Some(("b", AttentionReason::TurnCompleted {}))),
        ]);
        let mut policy = Policy::default();
        assert_eq!(policy.next_due(), None);
        assert!(
            policy
                .due(Instant::now() + COALESCE * 10, &rows, HIDDEN)
                .is_empty()
        );
    }

    #[test]
    fn edges_of_a_session_coalesce_into_one_banner() {
        let t0 = Instant::now();
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "done"), t0);
        policy.edge(&raised(id(1), "ask"), t0 + COALESCE / 2);
        // A new cause moves the burst's end.
        assert_eq!(policy.next_due(), Some(t0 + COALESCE / 2 + COALESCE));
        let rows = rows([row(id(1), Some(("ask", AttentionReason::Question {})))]);
        assert!(policy.due(t0 + COALESCE, &rows, HIDDEN).is_empty());
        let banners = policy.due(t0 + COALESCE * 2, &rows, HIDDEN);
        assert_eq!(banners.len(), 1);
        assert_eq!(banners[0].cause_id, "ask");
        assert_eq!(banners[0].body, "An agent has a question");
    }

    #[test]
    fn a_cause_cleared_in_its_burst_posts_nothing() {
        let t0 = Instant::now();
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "a"), t0);
        policy.edge(&cleared(id(1), "a"), t0 + COALESCE / 4);
        assert_eq!(policy.next_due(), None);
        // Even if the row were late to show it gone.
        let rows = rows([row(id(1), Some(("a", approval())))]);
        assert!(policy.due(t0 + COALESCE, &rows, HIDDEN).is_empty());
    }

    #[test]
    fn a_masked_cause_never_posts_the_one_in_front() {
        // Request "b" opens behind the older "a": its edge alone posts
        // nothing.
        let t0 = Instant::now();
        let one = rows([row(id(1), Some(("a", approval())))]);
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "b"), t0);
        assert!(policy.due(t0 + COALESCE, &one, HIDDEN).is_empty());
        // Raised in one burst with the cause in front, that one posts.
        policy.edge(&raised(id(2), "x"), t0);
        policy.edge(&raised(id(2), "y"), t0);
        let two = rows([row(id(2), Some(("x", approval())))]);
        let banners = policy.due(t0 + COALESCE, &two, HIDDEN);
        assert_eq!(banners.len(), 1);
        assert_eq!(banners[0].cause_id, "x");
    }

    #[test]
    fn a_visible_agent_gets_no_banner_and_its_cause_is_spent() {
        let t0 = Instant::now();
        let one = rows([row(id(1), Some(("a", approval())))]);
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "a"), t0);
        assert!(policy.due(t0 + COALESCE, &one, |s| s == id(1)).is_empty());
        // Looking away later doesn't bring it back.
        policy.edge(&raised(id(1), "a"), t0 + COALESCE);
        assert!(policy.due(t0 + COALESCE * 3, &one, HIDDEN).is_empty());
        // Another agent's visibility doesn't matter.
        policy.edge(&raised(id(2), "b"), t0);
        let two = rows([row(id(2), Some(("b", approval())))]);
        assert_eq!(policy.due(t0 + COALESCE, &two, |s| s == id(1)).len(), 1);
    }

    #[test]
    fn snoozed_archived_and_vanished_sessions_get_no_banner() {
        let t0 = Instant::now();
        let snoozed = {
            let Row::Session(mut s) = row(id(1), Some(("a", approval()))) else {
                unreachable!()
            };
            s.disposition = Some(Disposition::Snoozed {
                until: SnoozeUntil::UntilNeeded {},
                since_ms: 0,
            });
            Row::Session(s)
        };
        let archived = {
            let Row::Session(mut s) = row(id(2), Some(("b", approval()))) else {
                unreachable!()
            };
            s.disposition = Some(Disposition::Archived { since_ms: 0 });
            Row::Session(s)
        };
        let rows = rows([snoozed, archived]);
        let mut policy = Policy::default();
        for (session, cause) in [(id(1), "a"), (id(2), "b"), (id(3), "c")] {
            policy.edge(&raised(session, cause), t0);
        }
        assert!(policy.due(t0 + COALESCE, &rows, HIDDEN).is_empty());
        assert_eq!(policy.next_due(), None);
    }

    #[test]
    fn a_cause_posts_once_however_often_it_is_raised() {
        let t0 = Instant::now();
        let rows = rows([row(id(1), Some(("a", approval())))]);
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "a"), t0);
        assert_eq!(policy.due(t0 + COALESCE, &rows, HIDDEN).len(), 1);
        // Raised again, as across a reconnect.
        policy.edge(&raised(id(1), "a"), t0 + COALESCE * 2);
        assert_eq!(policy.next_due(), None);
        // A duplicate inside a burst doesn't move its end.
        policy.edge(&raised(id(1), "b"), t0);
        policy.edge(&raised(id(1), "b"), t0 + COALESCE / 2);
        assert_eq!(policy.next_due(), Some(t0 + COALESCE));
    }

    #[test]
    fn a_reset_drops_waiting_bursts() {
        let t0 = Instant::now();
        let rows = rows([row(id(1), Some(("a", approval())))]);
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "a"), t0);
        policy.reset();
        assert!(policy.due(t0 + COALESCE, &rows, HIDDEN).is_empty());
    }

    #[test]
    fn the_badge_counts_unsnoozed_unarchived_sessions_that_need_you() {
        let snoozed = {
            let Row::Session(mut s) = row(id(3), Some(("c", approval()))) else {
                unreachable!()
            };
            s.disposition = Some(Disposition::Snoozed {
                until: SnoozeUntil::UntilNeeded {},
                since_ms: 0,
            });
            Row::Session(s)
        };
        let rows = rows([
            row(id(1), Some(("a", approval()))),
            row(id(2), Some(("b", AttentionReason::TurnCompleted {}))),
            snoozed,
            row(id(4), None),
            row(
                id(5),
                Some(("e", AttentionReason::RateLimited { resets_at_ms: None })),
            ),
        ]);
        assert_eq!(badge_count(rows.values(), HIDDEN), 2);
        assert_eq!(badge_count(std::iter::empty(), HIDDEN), 0);
    }

    #[test]
    fn the_badge_leaves_out_a_visible_agent_until_it_is_hidden_again() {
        let rows = rows([
            row(id(1), Some(("a", approval()))),
            row(id(2), Some(("b", AttentionReason::Question {}))),
        ]);
        assert_eq!(badge_count(rows.values(), |s| s == id(2)), 1);
        assert_eq!(badge_count(rows.values(), |_| true), 0);
        assert_eq!(badge_count(rows.values(), HIDDEN), 2);
    }
}
