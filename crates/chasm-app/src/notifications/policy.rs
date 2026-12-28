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
//! A project the user muted ([`ProjectRow::muted`]) raises nothing: its
//! causes are taken as they arise, so unmuting it brings none back. The
//! project is the session's or terminal's own, never its lead's.
//!
//! [`ProjectRow::muted`]: chasm_protocol::ProjectRow::muted
//!
//! What automations' runs come to isn't told by edges but by the notices in
//! their rows ([`super::Notifier`]).
//!
//! A banner also needs its agent not visible in the window. A sound needs
//! only that the user isn't looking at it: the agent not visible, or the
//! window not active. The bursts due together play one sound, the most
//! urgent one configured, and a sound never follows another within
//! [`SOUND_GAP`].

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chasm_config::{BannerScope, NotificationSound, NotificationSounds};
use chasm_model::SessionId;
use chasm_protocol::{
    AttentionRank, AttentionReason, AutomationId, AutomationNoticeKind, AutomationRunId, Key,
    ProjectId, Row,
};

use crate::sidebar::attention;
use crate::sync::AttentionEdge;
use crate::workspace::{AutomationKey, RunKey, Selection};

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

/// The projects among `rows` the user muted.
pub fn muted_projects(rows: &HashMap<Key, Row>) -> HashSet<ProjectId> {
    (rows.values())
        .filter_map(|row| match row {
            Row::Project(p) if p.muted => Some(p.id.clone()),
            _ => None,
        })
        .collect()
}

/// Whether the agent's or shell's project is muted. One without a project
/// never is.
pub fn muted(rows: &HashMap<Key, Row>, leaf: Selection) -> bool {
    let project = match leaf {
        Selection::Agent(id) => match rows.get(&Key::Session { id }) {
            Some(Row::Session(s)) => s.project.clone(),
            _ => None,
        },
        Selection::Terminal(id) => match rows.get(&Key::Terminal { id }) {
            Some(Row::Terminal(t)) => Some(t.worktree.project.clone()),
            _ => None,
        },
        Selection::Automation { id, .. } => match rows.get(&Key::Automation { id: id.id() }) {
            Some(Row::Automation(a)) => Some(a.project.clone()),
            _ => None,
        },
    };
    let row = project.and_then(|id| rows.get(&Key::Project { id }));
    matches!(row, Some(Row::Project(p)) if p.muted)
}

impl Banner {
    /// Whether `scope` lets it show as a banner.
    pub fn in_scope(&self, scope: BannerScope) -> bool {
        match scope {
            BannerScope::Everything => true,
            BannerScope::NeedsYou => self.rank == AttentionRank::NeedsYou,
        }
    }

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
            AttentionEdge::Notice { .. }
            | AttentionEdge::WorktreeRemoved { .. }
            | AttentionEdge::WorktreeWarning { .. } => {}
        }
    }

    /// Drops the bursts of agents in muted projects. Their causes stay
    /// taken.
    pub fn drop_muted(&mut self, rows: &HashMap<Key, Row>) {
        self.pending
            .retain(|&session, _| !muted(rows, Selection::Agent(session)));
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
                if row.disposition.is_some()
                    || !burst.causes.contains(&cause.cause_id)
                    || muted(rows, Selection::Agent(session))
                {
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

    /// Counts the automations' runs among `rows` that failed, first taking
    /// those `visible` as seen. One the user opened is.
    /// Changes to merge are news like a finding, which it doesn't count.
    pub fn count_runs(
        &mut self,
        rows: &HashMap<Key, Row>,
        visible: impl Fn(Selection) -> bool,
    ) -> usize {
        let ended = rows.values().filter_map(|row| match row {
            Row::Automation(a) => Some(attention::of_automation(a).map(move |e| (a, e))),
            _ => None,
        });
        ended
            .flatten()
            .filter(|(_, e)| !e.seen && !e.waits && e.rank == AttentionRank::NeedsYou)
            .filter(|(a, ended)| {
                let chat = ended.run.and_then(|r| r.session);
                if run_of(&a.id, ended.run.map(|r| &r.id)).is_some_and(&visible)
                    || chat.is_some_and(|id| visible(Selection::Agent(id)))
                {
                    self.seen.insert(ended.cause_id.clone());
                }
                !self.seen.contains(&ended.cause_id)
            })
            .count()
    }
}

/// The run `run` in its automation `id`.
pub fn run_of(id: &AutomationId, run: Option<&AutomationRunId>) -> Option<Selection> {
    Some(Selection::Automation {
        id: AutomationKey::of(id)?,
        run: run.and_then(RunKey::of),
    })
}

/// The banners posted in this process that may still be listed, so each
/// is taken back once the user has seen its agent or shell, or its agent's
/// cause is gone.
#[derive(Debug, Default)]
pub struct Posted {
    /// Each agent's banner and the cause it tells.
    agents: HashMap<SessionId, String>,
    shells: HashSet<chasm_model::TerminalId>,
    /// Each run's banner, by the run in its automation.
    runs: HashMap<Selection, (AutomationNoticeKind, Option<SessionId>)>,
}

impl Posted {
    pub fn run(&mut self, run: Selection, kind: AutomationNoticeKind, chat: Option<SessionId>) {
        self.runs.insert(run, (kind, chat));
    }

    pub fn agent(&mut self, session: SessionId, cause_id: &str) {
        self.agents.insert(session, cause_id.to_owned());
    }

    pub fn shell(&mut self, terminal: chasm_model::TerminalId) {
        self.shells.insert(terminal);
    }

    #[cfg(test)]
    pub fn has(&self, leaf: Selection) -> bool {
        match leaf {
            Selection::Agent(id) => self.agents.contains_key(&id),
            Selection::Terminal(id) => self.shells.contains(&id),
            Selection::Automation { .. } => self.runs.contains_key(&leaf),
        }
    }

    /// Counts what an earlier process may have posted for `project` as
    /// posted: the banners of its agents that draw attention, and of its
    /// shells and automations.
    pub fn adopt(&mut self, rows: &HashMap<Key, Row>, project: &ProjectId) {
        for row in rows.values() {
            match row {
                Row::Session(s) if s.project.as_ref() == Some(project) => {
                    if let Some(cause) = &s.effective_attention {
                        self.agent(s.id, &cause.cause_id);
                    }
                }
                Row::Terminal(t) if t.worktree.project == *project => self.shell(t.id),
                Row::Automation(a) if a.project == *project => {
                    for run in a.latest.iter().chain(&a.waiting).chain(&a.finding) {
                        if let Some(of) = run_of(&a.id, Some(&run.id)) {
                            self.run(of, AutomationNoticeKind::Finding, run.session);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Takes out the banners to dismiss: those whose agent or shell is
    /// `seen`, and, against current `rows`, those whose agent's cause is no
    /// longer its effective one (answered, replaced, snoozed or archived),
    /// whose agent or shell is gone, or whose project is muted. A run's goes
    /// too once the user opened it, or it no longer waits or goes on as it
    /// says.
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
                    || muted(rows, Selection::Agent(session))
            });
            let keep = !(gone || seen(Selection::Agent(session)));
            if !keep {
                stale.push(Selection::Agent(session));
            }
            keep
        });
        self.shells.retain(|&terminal| {
            let gone = rows.is_some_and(|rows| {
                !rows.contains_key(&Key::Terminal { id: terminal })
                    || muted(rows, Selection::Terminal(terminal))
            });
            let keep = !(gone || seen(Selection::Terminal(terminal)));
            if !keep {
                stale.push(Selection::Terminal(terminal));
            }
            keep
        });
        self.runs.retain(|&of, &mut (kind, chat)| {
            let gone = rows.is_some_and(|rows| {
                let Selection::Automation { id, run } = of else {
                    return true;
                };
                let Some(Row::Automation(row)) = rows.get(&Key::Automation { id: id.id() }) else {
                    return true;
                };
                let listed = (row.latest.iter().chain(&row.waiting).chain(&row.finding))
                    .find(|r| run == RunKey::of(&r.id));
                let going = listed.is_some_and(|r| r.outcome.is_none());
                let over = match kind {
                    AutomationNoticeKind::Overrun => !going,
                    AutomationNoticeKind::Asks => {
                        let chat = chat.and_then(|id| rows.get(&Key::Session { id }));
                        !going
                            || !matches!(chat, Some(Row::Session(s))
                                if s.effective_attention.is_some())
                    }
                    AutomationNoticeKind::Paused => row.paused.is_none(),
                    // Nobody has any left to open. An older one than those
                    // listed may still be.
                    AutomationNoticeKind::Finding | AutomationNoticeKind::Changes => {
                        !attention::of_automation(row).any(|a| {
                            !a.seen && (a.waits || a.rank == AttentionRank::FinishedUnread)
                        })
                    }
                    // It says when it failed, also once a later run worked.
                    AutomationNoticeKind::Failed => false,
                };
                over || listed.is_some_and(|r| r.seen) || muted(rows, of)
            });
            let keep = !(gone || seen(of) || chat.is_some_and(|id| seen(Selection::Agent(id))));
            if !keep {
                stale.push(of);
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
            role: Default::default(),
            run_of: None,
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
            usage_limit: None,
            unseen: false,
            completed: false,
            last_turn_failed: false,
            disposition: None,
            stop: None,
            draft_preview: None,
            queued: 0,
            armed: None,
            unprompted: false,
            background: None,
            subagents: Vec::new(),
            open_request: None,
            open_request_ids: Vec::new(),
            created_ms: 0,
            changed_ms: None,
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
            worktrees_unread: false,
            muted: false,
            env_hint_hidden: false,
            images_unread: false,
            profile: None,
            id: ProjectId("p".into()),
            name: "Chasm".into(),
            renamed: None,
            root: "/w".into(),
            common_git_dir: Some("/w/.git".into()),
            kind: Default::default(),
            last_harness: None,
            icon: None,
            images: Vec::new(),
            github: None,
        });
        rows.insert(project.key(), project);
        rows
    }

    /// `rows` with the project of [`row`]'s sessions muted or not.
    fn with_muted(mut rows: HashMap<Key, Row>, muted: bool) -> HashMap<Key, Row> {
        for row in rows.values_mut() {
            if let Row::Project(p) = row {
                p.muted = muted;
            }
        }
        rows
    }

    #[test]
    fn a_muted_project_raises_nothing_and_unmuting_brings_nothing_back() {
        let t0 = Instant::now();
        let list = || rows([row(id(1), Some(("a", approval())))]);
        let (on, off) = (with_muted(list(), true), list());
        let mut policy = Policy::default();
        // Raised while muted, then unmuted before its burst was due.
        policy.edge(&raised(id(1), "a"), t0);
        policy.drop_muted(&on);
        assert_eq!(policy.next_due(), None);
        policy.edge(&raised(id(1), "a"), t0);
        assert!(policy.due(t0 + COALESCE, &off, HIDDEN).is_empty());
        // Muted while its burst gathers.
        policy.edge(&raised(id(1), "b"), t0);
        assert!(policy.due(t0 + COALESCE, &on, HIDDEN).is_empty());
        // What comes after unmuting alerts again.
        let asked = rows([row(id(1), Some(("c", AttentionReason::Question {})))]);
        policy.edge(&raised(id(1), "c"), t0);
        policy.drop_muted(&asked);
        assert_eq!(policy.due(t0 + COALESCE, &asked, HIDDEN).len(), 1);
    }

    #[test]
    fn muting_goes_by_the_sessions_own_project() {
        let of = |n, project: Option<&str>| {
            let Row::Session(mut s) = row(id(n), Some(("a", approval()))) else {
                unreachable!()
            };
            s.project = project.map(|p| ProjectId(p.into()));
            // Led by an agent of the muted project.
            s.parent = Some(id(1));
            Row::Session(s)
        };
        let muted_rows = with_muted(
            rows([of(1, Some("p")), of(2, None), of(3, Some("q"))]),
            true,
        );
        let is_muted = |n| muted(&muted_rows, Selection::Agent(id(n)));
        assert_eq!([1, 2, 3].map(is_muted), [true, false, false]);
        assert_eq!(muted_projects(&muted_rows), [ProjectId("p".into())].into());
    }

    #[test]
    fn muting_leaves_the_dock_count() {
        let muted = with_muted(rows([row(id(1), Some(("a", approval())))]), true);
        assert_eq!(Badge::default().count(muted.values(), HIDDEN), 1);
    }

    #[test]
    fn muting_takes_back_the_projects_banners() {
        let list = || {
            rows([
                row(id(1), Some(("a", approval()))),
                row(id(2), Some(("b", approval()))),
                row(id(3), None),
            ])
        };
        let mut posted = Posted::default();
        posted.agent(id(1), "a");
        assert!(posted.stale(Some(&list()), |_| false).is_empty());
        let muted = with_muted(list(), true);
        assert_eq!(
            posted.stale(Some(&muted), |_| false),
            [Selection::Agent(id(1))]
        );
        // An earlier process's too.
        posted.adopt(&muted, &ProjectId("p".into()));
        let mut stale = posted.stale(Some(&muted), |_| false);
        stale.sort_by_key(|s| s.agent());
        assert_eq!(stale, [1, 2].map(|n| Selection::Agent(id(n))));
    }

    #[test]
    fn only_what_needs_the_user_is_in_the_narrow_scope() {
        let of = |reason: AttentionReason| Banner {
            session: id(1),
            cause_id: "a".into(),
            rank: reason.rank(),
            reason,
            visible: false,
        };
        let finished = of(AttentionReason::TurnCompleted {});
        assert!(finished.in_scope(BannerScope::Everything));
        assert!(!finished.in_scope(BannerScope::NeedsYou));
        for reason in [
            approval(),
            AttentionReason::Question {},
            AttentionReason::TurnFailed {
                message: "overloaded".into(),
            },
            AttentionReason::SignedOut {},
        ] {
            assert!(of(reason).in_scope(BannerScope::NeedsYou));
        }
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
