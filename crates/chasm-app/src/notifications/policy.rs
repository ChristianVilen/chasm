//! When a banner or sound is due, decided without GPUI.
//!
//! An alert starts from a fresh edge: chasmd raises one only for a cause
//! that arose live, never for what it finds at startup, in recovery or in
//! a snapshot. A session's edges coalesce for [`COALESCE`]; then its
//! current `Index` row decides. The row's effective cause must be one of
//! the burst's own, so a raised cause masked behind an older one never
//! posts the older one, and the session must be neither snoozed nor
//! archived. Each cause is taken once per process.
//!
//! A banner also needs its agent not visible in the window. A sound needs
//! only that the user isn't looking at it: the agent not visible, or the
//! window not active. The bursts due together play one sound, the most
//! urgent one configured, and a sound never follows another within
//! [`SOUND_GAP`].

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chasm_config::{NotificationSound, NotificationSounds};
use chasm_model::SessionId;
use chasm_protocol::{AttentionRank, AttentionReason, Key, Row};

use crate::sync::AttentionEdge;
use crate::workspace::Selection;

/// How long a session's edges gather before its banner is decided.
pub const COALESCE: Duration = Duration::from_millis(350);

/// How long after one sound the next stays silent.
pub const SOUND_GAP: Duration = Duration::from_secs(1);

/// An alert that is due: a banner unless [`Banner::visible`], and maybe a
/// sound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Banner {
    pub session: SessionId,
    pub cause_id: String,
    pub reason: AttentionReason,
    pub rank: AttentionRank,
    /// The window shows the session's agent.
    pub visible: bool,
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

    /// Ends the bursts due by `now`, returning the alerts they earn
    /// against the current `Index` rows, each marked with whether its
    /// agent is visible.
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
                if row.disposition.is_some() || !burst.causes.contains(&cause.cause_id) {
                    return None;
                }
                Some(Banner {
                    session,
                    cause_id: cause.cause_id.clone(),
                    reason: cause.reason.clone(),
                    rank: cause.rank,
                    visible: visible(session),
                })
            })
            .collect()
    }
}

/// The one sound for alerts due together: the most urgent one configured
/// among those the user isn't looking at. While the window isn't active
/// the user looks at none of them.
pub fn burst_sound<'a>(
    banners: &[Banner],
    sounds: &'a NotificationSounds,
    window_active: bool,
) -> Option<&'a NotificationSound> {
    banners
        .iter()
        .filter(|b| !(b.visible && window_active))
        .filter_map(|b| Some((b.rank, b.sound(sounds)?)))
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, sound)| sound)
}

/// Keeps sounds at least [`SOUND_GAP`] apart.
#[derive(Debug, Default)]
pub struct SoundGate {
    last: Option<Instant>,
}

impl SoundGate {
    /// Whether a sound may play at `now`, counting it as played if so.
    pub fn allow(&mut self, now: Instant) -> bool {
        if self.last.is_some_and(|last| now < last + SOUND_GAP) {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// The Dock's count: sessions that need the user, neither snoozed nor
/// archived, whose cause the user hasn't seen. A cause is seen once its
/// agent shows in the window while it is the effective one, and stays
/// seen when the user looks away; a new cause counts again.
#[derive(Debug, Default)]
pub struct Badge {
    /// Causes seen in this process.
    seen: HashSet<String>,
}

impl Badge {
    /// Counts `rows`, first taking the causes of the `visible` agents as
    /// seen.
    pub fn count<'a>(
        &mut self,
        rows: impl IntoIterator<Item = &'a Row>,
        visible: impl Fn(SessionId) -> bool,
    ) -> usize {
        let needing = rows.into_iter().filter_map(|row| match row {
            Row::Session(s) if s.disposition.is_none() => s
                .effective_attention
                .as_ref()
                .filter(|a| a.rank == AttentionRank::NeedsYou)
                .map(|a| (s.id, &a.cause_id)),
            _ => None,
        });
        needing
            .filter(|(session, cause)| {
                if visible(*session) {
                    self.seen.insert((*cause).clone());
                }
                !self.seen.contains(*cause)
            })
            .count()
    }
}

/// The banners posted in this process that may still be listed, so each
/// is taken back once the user has seen its agent or shell, or its agent's
/// cause is gone.
#[derive(Debug, Default)]
pub struct Posted {
    /// Each agent's banner and the cause it tells.
    agents: HashMap<SessionId, String>,
    shells: HashSet<chasm_model::TerminalId>,
}

impl Posted {
    pub fn agent(&mut self, session: SessionId, cause_id: &str) {
        self.agents.insert(session, cause_id.to_owned());
    }

    pub fn shell(&mut self, terminal: chasm_model::TerminalId) {
        self.shells.insert(terminal);
    }

    /// Takes out the banners to dismiss: those whose agent or shell is
    /// `seen`, and, against current `rows`, those whose agent's cause is no
    /// longer its effective one (answered, replaced, snoozed or archived)
    /// or whose agent or shell is gone.
    pub fn stale(
        &mut self,
        rows: Option<&HashMap<Key, Row>>,
        seen: impl Fn(Selection) -> bool,
    ) -> Vec<Selection> {
        let mut stale = Vec::new();
        self.agents.retain(|&session, cause_id| {
            let gone = rows.is_some_and(|rows| {
                let Some(Row::Session(row)) = rows.get(&Key::Session { id: session }) else {
                    return true;
                };
                row.disposition.is_some()
                    || row.effective_attention.as_ref().map(|a| &a.cause_id) != Some(cause_id)
            });
            let keep = !(gone || seen(Selection::Agent(session)));
            if !keep {
                stale.push(Selection::Agent(session));
            }
            keep
        });
        self.shells.retain(|&terminal| {
            let gone = rows.is_some_and(|rows| !rows.contains_key(&Key::Terminal { id: terminal }));
            let keep = !(gone || seen(Selection::Terminal(terminal)));
            if !keep {
                stale.push(Selection::Terminal(terminal));
            }
            keep
        });
        stale
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{
        Disposition, EffectiveAttention, ProjectId, ProjectRow, SessionStatus, SessionSummary,
        SnoozeUntil,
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
            last_turn_failed: false,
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
            renamed: None,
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
    fn a_secret_banner_carries_its_reason() {
        let start = Instant::now();
        let rows = rows([row(id(1), Some(("secret", AttentionReason::Secret {})))]);
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "secret"), start);
        let banners = policy.due(start + COALESCE, &rows, HIDDEN);
        assert_eq!(banners[0].reason, AttentionReason::Secret {});
        assert_eq!(banners[0].rank, AttentionRank::NeedsYou);
    }

    fn found(finding: i64) -> AttentionReason {
        AttentionReason::WatchFound {
            watch: chasm_protocol::WatchId("w1".into()),
            finding: chasm_protocol::FindingId(finding),
            title: "Tori".into(),
            preview: "€70 · Vantaa".into(),
            items: 1,
        }
    }

    #[test]
    fn a_finding_posts_once_as_a_finish() {
        let t0 = Instant::now();
        let cause = "watch-finding:s:7";
        let rows = rows([row(id(1), Some((cause, found(7))))]);
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), cause), t0);
        let banners = policy.due(t0 + COALESCE, &rows, HIDDEN);
        assert_eq!(banners.len(), 1);
        assert_eq!(banners[0].reason, found(7));
        assert_eq!(banners[0].rank, AttentionRank::FinishedUnread);
        // Raised again, as a reconnect brings it back, it isn't news.
        policy.edge(&raised(id(1), cause), t0 + COALESCE);
        assert!(policy.due(t0 + COALESCE * 3, &rows, HIDDEN).is_empty());
        // It doesn't count toward the Dock's badge.
        assert_eq!(Badge::default().count(rows.values(), HIDDEN), 0);
    }

    #[test]
    fn a_newer_finding_takes_over_an_unposted_one() {
        let t0 = Instant::now();
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "watch-finding:s:7"), t0);
        // Seen before its burst was due, with a newer batch arriving.
        policy.edge(&cleared(id(1), "watch-finding:s:7"), t0);
        policy.edge(&raised(id(1), "watch-finding:s:8"), t0);
        let rows = rows([row(id(1), Some(("watch-finding:s:8", found(8))))]);
        let banners = policy.due(t0 + COALESCE, &rows, HIDDEN);
        assert_eq!(banners.len(), 1);
        assert_eq!(banners[0].reason, found(8));
    }

    #[test]
    fn a_finding_acknowledged_in_its_burst_posts_nothing() {
        let t0 = Instant::now();
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "watch-finding:s:7"), t0);
        policy.edge(&cleared(id(1), "watch-finding:s:7"), t0);
        let rows = rows([row(id(1), None)]);
        assert!(policy.due(t0 + COALESCE, &rows, HIDDEN).is_empty());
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
                reason: approval(),
                rank: AttentionRank::NeedsYou,
                visible: false,
            }]
        );
        assert_eq!(policy.next_due(), None);
    }

    #[test]
    fn sounds_follow_only_the_effective_unsuppressed_cause() {
        let sounds = chasm_config::parse(
            "notifications: { sound: { needs_you: glass.wav, finished: ping.wav, shell: pop.wav } }",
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
                .map(|b| (b.sound(&sounds).map(NotificationSound::name), b.visible))
                .collect::<Vec<_>>(),
            [
                (Some("glass.wav"), false),
                (Some("ping.wav"), false),
                (Some("glass.wav"), true)
            ]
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
        assert_eq!(banners[0].reason, AttentionReason::Question {});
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
    fn a_visible_agent_is_marked_and_its_cause_is_spent() {
        let t0 = Instant::now();
        let one = rows([row(id(1), Some(("a", approval())))]);
        let mut policy = Policy::default();
        policy.edge(&raised(id(1), "a"), t0);
        let due = policy.due(t0 + COALESCE, &one, |s| s == id(1));
        assert_eq!(due.iter().map(|b| b.visible).collect::<Vec<_>>(), [true]);
        // Looking away later doesn't bring it back.
        policy.edge(&raised(id(1), "a"), t0 + COALESCE);
        assert!(policy.due(t0 + COALESCE * 3, &one, HIDDEN).is_empty());
        // Another agent's visibility doesn't matter.
        policy.edge(&raised(id(2), "b"), t0);
        let two = rows([row(id(2), Some(("b", approval())))]);
        let due = policy.due(t0 + COALESCE, &two, |s| s == id(1));
        assert_eq!(due.iter().map(|b| b.visible).collect::<Vec<_>>(), [false]);
    }

    fn sounds(yaml: &str) -> NotificationSounds {
        chasm_config::parse(yaml, "test", std::path::Path::new("/"))
            .config
            .unwrap()
            .notification_sounds
    }

    fn alert(session: SessionId, rank: AttentionRank, visible: bool) -> Banner {
        Banner {
            session,
            cause_id: session.to_string(),
            reason: AttentionReason::TurnCompleted {},
            rank,
            visible,
        }
    }

    #[test]
    fn a_burst_plays_its_most_urgent_configured_sound_once() {
        let both = sounds("notifications: { sound: { needs_you: glass.wav, finished: done.wav } }");
        let finished = alert(id(1), AttentionRank::FinishedUnread, false);
        let needs = alert(id(2), AttentionRank::NeedsYou, false);
        let name = |b: &[Banner], s, active| burst_sound(b, s, active).map(NotificationSound::name);
        assert_eq!(
            name(&[finished.clone(), needs.clone()], &both, true),
            Some("glass.wav")
        );
        assert_eq!(
            name(&[finished.clone(), finished.clone()], &both, true),
            Some("done.wav")
        );
        // An urgent alert without a sound of its own doesn't silence the rest.
        let only_finished = sounds("notifications: { sound: { finished: done.wav } }");
        assert_eq!(
            name(&[needs.clone(), finished], &only_finished, true),
            Some("done.wav")
        );
        assert_eq!(name(&[needs], &only_finished, true), None);
        assert_eq!(name(&[], &both, true), None);
    }

    #[test]
    fn a_sound_needs_the_user_not_looking_at_its_agent() {
        let ping = sounds("notifications: { sound: { finished: ping.wav } }");
        let seen = [alert(id(1), AttentionRank::FinishedUnread, true)];
        // Visible in the active window: the user is looking.
        assert_eq!(burst_sound(&seen, &ping, true), None);
        // Visible, but Chasm is in the background.
        assert_eq!(
            burst_sound(&seen, &ping, false).map(NotificationSound::name),
            Some("ping.wav")
        );
        let hidden = [alert(id(1), AttentionRank::FinishedUnread, false)];
        assert!(burst_sound(&hidden, &ping, true).is_some());
    }

    #[test]
    fn sounds_keep_a_gap() {
        let t0 = Instant::now();
        let mut gate = SoundGate::default();
        assert!(gate.allow(t0));
        assert!(!gate.allow(t0 + SOUND_GAP / 2));
        // A refused sound doesn't extend the gap.
        assert!(gate.allow(t0 + SOUND_GAP));
        assert!(!gate.allow(t0 + SOUND_GAP));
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
        let mut badge = Badge::default();
        assert_eq!(badge.count(rows.values(), HIDDEN), 2);
        assert_eq!(badge.count(std::iter::empty(), HIDDEN), 0);
    }

    #[test]
    fn the_badge_leaves_out_a_cause_once_its_agent_was_visible() {
        let rows = rows([
            row(id(1), Some(("a", approval()))),
            row(id(2), Some(("b", AttentionReason::Question {}))),
        ]);
        let mut badge = Badge::default();
        assert_eq!(badge.count(rows.values(), HIDDEN), 2);
        assert_eq!(badge.count(rows.values(), |s| s == id(2)), 1);
        assert_eq!(badge.count(rows.values(), HIDDEN), 1, "seen counted again");
        assert_eq!(badge.count(rows.values(), |_| true), 0);
        assert_eq!(badge.count(rows.values(), HIDDEN), 0);
    }

    #[test]
    fn a_new_cause_of_a_seen_session_counts_again() {
        let mut badge = Badge::default();
        let first = rows([row(id(1), Some(("a", AttentionReason::Question {})))]);
        assert_eq!(badge.count(first.values(), |_| true), 0);
        let next = rows([row(id(1), Some(("b", approval())))]);
        assert_eq!(badge.count(next.values(), HIDDEN), 1);
        // Back to the seen cause, as when the newer one is answered.
        assert_eq!(badge.count(first.values(), HIDDEN), 0);
    }

    #[test]
    fn a_visible_session_without_a_need_sees_nothing_ahead() {
        let mut badge = Badge::default();
        let finished = rows([row(id(1), Some(("a", AttentionReason::TurnCompleted {})))]);
        assert_eq!(badge.count(finished.values(), |_| true), 0);
        let asking = rows([row(id(1), Some(("b", AttentionReason::Question {})))]);
        assert_eq!(badge.count(asking.values(), HIDDEN), 1);
    }

    #[test]
    fn a_posted_banner_goes_once_its_agent_is_seen() {
        let rows = rows([
            row(id(1), Some(("a", approval()))),
            row(id(2), Some(("b", approval()))),
        ]);
        let mut posted = Posted::default();
        posted.agent(id(1), "a");
        posted.agent(id(2), "b");
        assert!(posted.stale(Some(&rows), |_| false).is_empty());
        assert_eq!(
            posted.stale(Some(&rows), |s| s == Selection::Agent(id(2))),
            [Selection::Agent(id(2))]
        );
        assert!(
            posted.stale(Some(&rows), |_| true) == [Selection::Agent(id(1))],
            "dismissed once"
        );
        assert!(posted.stale(Some(&rows), |_| true).is_empty());
    }

    #[test]
    fn a_posted_banner_goes_once_its_cause_does() {
        let mut posted = Posted::default();
        for n in 1..=5 {
            posted.agent(id(n), "a");
        }
        let mut snoozed = row(id(3), Some(("a", approval())));
        let mut archived = row(id(4), Some(("a", approval())));
        for (row, disposition) in [
            (
                &mut snoozed,
                Disposition::Snoozed {
                    until: SnoozeUntil::UntilNeeded {},
                    since_ms: 1,
                },
            ),
            (&mut archived, Disposition::Archived { since_ms: 1 }),
        ] {
            let Row::Session(s) = row else { unreachable!() };
            s.disposition = Some(disposition);
        }
        let rows = rows([
            row(id(1), Some(("a", approval()))),
            row(id(2), None),
            snoozed,
            archived,
            row(id(5), Some(("b", approval()))),
        ]);
        // Nothing to judge by while the rows aren't current.
        assert!(posted.stale(None, |_| false).is_empty());
        let mut stale = posted.stale(Some(&rows), |_| false);
        stale.sort_by_key(|s| s.agent());
        let expected: Vec<_> = (2..=5).map(|n| Selection::Agent(id(n))).collect();
        assert_eq!(stale, expected);
        // Its row gone too.
        assert_eq!(
            posted.stale(Some(&HashMap::new()), |_| false),
            [Selection::Agent(id(1))]
        );
    }

    #[test]
    fn a_posted_shell_banner_goes_once_seen_or_closed() {
        let terminal = |n: u8| -> chasm_model::TerminalId {
            format!("01JEB6Q8Z3M4N5P6Q7R8S9T0W{n}").parse().unwrap()
        };
        let mut posted = Posted::default();
        posted.shell(terminal(1));
        posted.shell(terminal(2));
        assert!(posted.stale(None, |_| false).is_empty());
        assert_eq!(
            posted.stale(None, |s| s == Selection::Terminal(terminal(1))),
            [Selection::Terminal(terminal(1))]
        );
        assert_eq!(
            posted.stale(Some(&rows([])), |_| false),
            [Selection::Terminal(terminal(2))]
        );
    }
}
