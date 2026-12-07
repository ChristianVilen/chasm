//! The sidebar's view-model, built from the `Index` topic's rows without
//! GPUI: projects, their worktrees, and one row per live agent and per
//! shell in each.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chasm_model::{ApprovalMode, Harness, RunSeq, SessionId, TerminalId};
use chasm_protocol::{
    Attention, AttentionRank, DaemonPhase, DiffStat, Disposition, EffectiveAttention, HarnessRow,
    ProjectId, PullRequest, Row, RunStop, SessionStatus, SessionSummary, TerminalKind,
    TerminalLifecycle, TerminalRow, WorktreeRef, WorktreeRow,
};

use crate::workspace::Selection;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidebarModel {
    pub projects: Vec<ProjectGroup>,
    /// Agents outside every registered project.
    pub other: Vec<AgentRow>,
    /// Shells of projects no longer registered.
    pub other_shells: Vec<ShellRow>,
    /// Popup shells, which the sidebar doesn't list: at most one row per
    /// worktree, its live one, else its last.
    pub popups: Vec<ShellRow>,
    /// Terminals running a configured popup's command, which the sidebar
    /// doesn't list.
    pub command_popups: Vec<ShellRow>,
    /// Settled sessions, oldest first: not grouped, as the sidebar lists
    /// none of them.
    pub settled: Vec<AgentRow>,
    pub daemon: Option<DaemonPhase>,
    /// Whether chasmd can start each harness's agents.
    pub harnesses: Vec<HarnessRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectGroup {
    pub id: ProjectId,
    pub name: String,
    pub root: String,
    /// The harness of its latest new session, if it had one.
    pub last_harness: Option<Harness>,
    /// The main worktree first, then by name.
    pub worktrees: Vec<WorktreeGroup>,
    /// The project's agents in no listed worktree, such as one whose
    /// worktree was removed.
    pub loose: Vec<AgentRow>,
    /// The project's shells whose worktree is no longer listed.
    pub loose_shells: Vec<ShellRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorktreeGroup {
    pub path: String,
    /// The branch, or the directory name for a detached HEAD.
    pub label: String,
    /// Its HEAD is detached.
    pub detached: bool,
    pub main: bool,
    pub diff: Option<DiffStat>,
    pub pr: Option<PullRequest>,
    pub agents: Vec<AgentRow>,
    /// The shells created in it, wherever they `cd` to.
    pub shells: Vec<ShellRow>,
}

/// A shell's row: one the user created, listed in the sidebar, or a
/// worktree's popup shell, which isn't.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellRow {
    pub id: TerminalId,
    pub worktree: WorktreeRef,
    pub run: RunSeq,
    pub lifecycle: TerminalLifecycle,
    /// Set by the shell (OSC 0/2).
    pub title: Option<String>,
    /// The shell's working directory as it reports it.
    pub cwd: Option<String>,
    pub foreground: Option<String>,
    pub bell_seq: u64,
    /// The run's count of finished commands, 0 before the first.
    pub command_seq: u64,
    pub created_ms: i64,
}

impl ShellRow {
    fn new(t: &TerminalRow) -> Self {
        let text = |s: &Option<String>| s.clone().filter(|s| !s.trim().is_empty());
        Self {
            id: t.id,
            worktree: t.worktree.clone(),
            run: t.run,
            lifecycle: t.lifecycle.clone(),
            title: text(&t.title),
            cwd: text(&t.cwd),
            foreground: text(&t.foreground),
            bell_seq: t.bell_seq,
            command_seq: t.last_command.map_or(0, |c| c.seq),
            created_ms: t.created_ms,
        }
    }

    /// What the sidebar calls it: what it runs, as a terminal's tab does.
    pub fn name(&self) -> &str {
        self.foreground
            .as_deref()
            .or(self.title.as_deref())
            .unwrap_or("shell")
    }

    /// Whether its shell is still running or about to, or may be: a
    /// blocked shell chasmd can't reach can still serve its viewers.
    pub fn is_live(&self) -> bool {
        matches!(
            self.lifecycle,
            TerminalLifecycle::Starting {}
                | TerminalLifecycle::Running {}
                | TerminalLifecycle::Blocked { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentRow {
    pub id: SessionId,
    pub harness: Harness,
    pub approvals: ApprovalMode,
    pub title: String,
    /// chasmd gave it a title: it has a conversation, its own or one it was
    /// forked or handed over with.
    pub titled: bool,
    pub cwd: String,
    pub status: SessionStatus,
    pub attention: Option<Attention>,
    /// The oldest open request, in one line.
    pub open_request: Option<String>,
    pub unseen: bool,
    /// Its latest turn completed and no other has started.
    pub completed: bool,
    /// It can't go on without the user.
    pub needs_you: bool,
    /// What it needs from the user, if anything; `None` while snoozed.
    pub effective: Option<EffectiveAttention>,
    pub disposition: Option<Disposition>,
    /// A stop of its run chasmd hasn't seen through yet.
    pub stop: Option<RunStop>,
    /// It holds an unsent draft.
    pub draft: bool,
    pub queued: u32,
    /// What the background command keeping its idle process up runs.
    pub background: Option<String>,
    /// Its project, if registered.
    pub project: Option<ProjectId>,
    /// The listed worktree its cwd is in, the innermost; `None` outside
    /// every listed worktree.
    pub worktree: Option<WorktreeRef>,
    pub created_ms: i64,
    pub last_activity_ms: i64,
}

/// A session's status once its agent exited by itself, for tests.
#[cfg(test)]
pub fn ended_status() -> SessionStatus {
    SessionStatus::Ended {
        outcome: chasm_model::RunOutcome::Exited {
            status: Some(0),
            signal: None,
        },
        at_ms: 0,
        stopped: false,
        rebooted: false,
        starting: false,
        lost: false,
    }
}

/// Whether the session has an agent to show: every one the user hasn't
/// settled, with a process or not.
pub fn is_live(s: &SessionSummary) -> bool {
    !matches!(s.disposition, Some(Disposition::Settled { .. }))
}

impl AgentRow {
    fn new(s: &SessionSummary) -> Self {
        let title = session_name(s.title.as_deref());
        Self {
            id: s.id,
            harness: s.harness,
            approvals: s.approvals,
            title,
            titled: s.title.as_deref().is_some_and(|t| !t.trim().is_empty()),
            cwd: s.cwd.clone(),
            status: s.status.clone(),
            attention: s.attention.clone(),
            open_request: s.open_request.clone(),
            unseen: s.unseen,
            completed: s.completed,
            needs_you: s
                .effective_attention
                .as_ref()
                .is_some_and(|a| a.rank == AttentionRank::NeedsYou),
            effective: s.effective_attention.clone(),
            disposition: s.disposition.clone(),
            stop: s.stop.clone(),
            draft: s
                .draft_preview
                .as_deref()
                .is_some_and(|d| !d.trim().is_empty()),
            queued: s.queued,
            background: s.background.clone(),
            project: None,
            worktree: None,
            created_ms: s.created_ms,
            last_activity_ms: s.last_activity_ms,
        }
    }

    /// Whether its session waits on the user, in the Index's word, and
    /// isn't set aside.
    pub fn needs_attention(&self) -> bool {
        self.disposition.is_none() && self.effective.is_some()
    }

    pub fn snoozed(&self) -> bool {
        matches!(self.disposition, Some(Disposition::Snoozed { .. }))
    }

    pub fn settled(&self) -> bool {
        matches!(self.disposition, Some(Disposition::Settled { .. }))
    }
}

pub use chasm_model::UNTITLED;

/// A session's name: its title, else [`UNTITLED`].
pub fn session_name(title: Option<&str>) -> String {
    match title {
        Some(t) if !t.trim().is_empty() => t.to_owned(),
        _ => UNTITLED.to_owned(),
    }
}

/// The name of an agent, `None` while its row hasn't arrived.
pub fn agent_name(row: Option<&AgentRow>) -> String {
    row.map_or_else(|| UNTITLED.to_owned(), |a| a.title.clone())
}

pub fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

impl SidebarModel {
    /// Builds the model from `Index` rows. `canonical` resolves a session's
    /// cwd as chasmd does when it assigns projects (symlinks resolved), so
    /// it can be matched against worktree paths, which git reports
    /// resolved.
    pub fn build<'a>(
        rows: impl IntoIterator<Item = &'a Row>,
        mut canonical: impl FnMut(&str) -> PathBuf,
    ) -> Self {
        let mut projects = BTreeMap::new();
        let mut worktrees: Vec<&WorktreeRow> = Vec::new();
        let mut sessions: Vec<&SessionSummary> = Vec::new();
        let mut terminals: Vec<&TerminalRow> = Vec::new();
        let mut popups: Vec<&TerminalRow> = Vec::new();
        let mut command_popups: Vec<ShellRow> = Vec::new();
        let mut daemon = None;
        let mut harnesses = Vec::new();
        for row in rows {
            match row {
                Row::Project(p) => {
                    projects.insert(
                        p.id.clone(),
                        ProjectGroup {
                            id: p.id.clone(),
                            name: p.name.clone(),
                            root: p.root.clone(),
                            last_harness: p.last_harness,
                            worktrees: Vec::new(),
                            loose: Vec::new(),
                            loose_shells: Vec::new(),
                        },
                    );
                }
                Row::Worktree(w) => worktrees.push(w),
                Row::Session(s) => sessions.push(s),
                Row::Terminal(t) if t.kind == TerminalKind::Shell => terminals.push(t),
                Row::Terminal(t) if t.kind == TerminalKind::Popup => popups.push(t),
                Row::Terminal(t) if t.kind == TerminalKind::CommandPopup => {
                    command_popups.push(ShellRow::new(t));
                }
                Row::Daemon(d) => {
                    daemon = Some(d.phase.clone());
                    harnesses = d.harnesses.clone();
                }
                _ => {}
            }
        }
        for w in worktrees {
            if let Some(project) = projects.get_mut(&w.project) {
                project.worktrees.push(WorktreeGroup {
                    path: w.path.clone(),
                    label: w.branch.clone().unwrap_or_else(|| basename(&w.path)),
                    detached: w.branch.is_none(),
                    main: w.main,
                    diff: w.diff,
                    pr: w.pr.clone(),
                    agents: Vec::new(),
                    shells: Vec::new(),
                });
            }
        }
        sessions.sort_by_key(|s| (s.created_ms, s.id));
        let mut other = Vec::new();
        let mut settled = Vec::new();
        for s in sessions {
            let mut row = AgentRow::new(s);
            let Some(project) = s.project.as_ref().and_then(|p| projects.get_mut(p)) else {
                if is_live(s) {
                    other.push(row);
                } else {
                    settled.push(row);
                }
                continue;
            };
            row.project = Some(project.id.clone());
            let cwd = canonical(&s.cwd);
            // The innermost worktree holding the cwd, by whole components.
            let worktree = project
                .worktrees
                .iter_mut()
                .filter(|w| cwd.starts_with(&w.path) || Path::new(&s.cwd).starts_with(&w.path))
                .max_by_key(|w| w.path.len());
            row.worktree = worktree.as_ref().map(|w| WorktreeRef {
                project: project.id.clone(),
                path: w.path.clone(),
            });
            match worktree {
                _ if !is_live(s) => settled.push(row),
                Some(w) => w.agents.push(row),
                None => project.loose.push(row),
            }
        }
        // By the worktree a shell was created in, which chasmd records as
        // git lists it: never by where the shell is now.
        terminals.sort_by_key(|t| (t.created_ms, t.id));
        let mut other_shells = Vec::new();
        for t in terminals {
            let row = ShellRow::new(t);
            let Some(project) = projects.get_mut(&t.worktree.project) else {
                other_shells.push(row);
                continue;
            };
            match project
                .worktrees
                .iter_mut()
                .find(|w| w.path == t.worktree.path)
            {
                Some(w) => w.shells.push(row),
                None => project.loose_shells.push(row),
            }
        }
        // A worktree's live popup wins over its ended ones, then the newest.
        popups.sort_by_key(|t| {
            let live = matches!(
                t.lifecycle,
                TerminalLifecycle::Starting {} | TerminalLifecycle::Running {}
            );
            (live, t.created_ms, t.id)
        });
        let mut by_worktree = BTreeMap::new();
        for t in popups {
            by_worktree.insert((&t.worktree.project, &t.worktree.path), ShellRow::new(t));
        }
        let popups = by_worktree.into_values().collect();
        let mut projects: Vec<_> = projects.into_values().collect();
        for p in &mut projects {
            p.worktrees.sort_by(|a, b| {
                (!a.main, a.label.to_lowercase(), &a.path).cmp(&(
                    !b.main,
                    b.label.to_lowercase(),
                    &b.path,
                ))
            });
        }
        projects
            .sort_by(|a, b| (a.name.to_lowercase(), &a.id).cmp(&(b.name.to_lowercase(), &b.id)));
        Self {
            projects,
            other,
            other_shells,
            popups,
            command_popups,
            settled,
            daemon,
            harnesses,
        }
    }

    /// Every agent row, in display order.
    pub fn agents(&self) -> impl Iterator<Item = &AgentRow> {
        self.projects
            .iter()
            .flat_map(|p| p.worktrees.iter().flat_map(|w| &w.agents).chain(&p.loose))
            .chain(&self.other)
    }

    /// A session's row, listed or settled.
    pub fn agent(&self, id: SessionId) -> Option<&AgentRow> {
        self.agents().chain(&self.settled).find(|a| a.id == id)
    }

    /// Where an agent works, as its pane's header names it: its project's
    /// name, and its worktree's branch, or the directory name of its cwd
    /// outside every listed worktree. `None` outside every project.
    pub fn place(&self, agent: &AgentRow) -> Option<(&str, String)> {
        let project = self
            .projects
            .iter()
            .find(|p| Some(&p.id) == agent.project.as_ref())?;
        let at = agent.worktree.as_ref().and_then(|w| {
            project
                .worktrees
                .iter()
                .find(|g| g.path == w.path)
                .map(|g| g.label.clone())
        });
        Some((&project.name, at.unwrap_or_else(|| basename(&agent.cwd))))
    }

    /// The pull request of the listed worktree `agent` works in.
    pub fn pr(&self, agent: &AgentRow) -> Option<&PullRequest> {
        self.worktree_pr(agent.worktree.as_ref()?)
    }

    /// The pull request of the listed worktree `at`.
    pub fn worktree_pr(&self, at: &WorktreeRef) -> Option<&PullRequest> {
        self.projects
            .iter()
            .find(|p| p.id == at.project)?
            .worktrees
            .iter()
            .find(|g| g.path == at.path)?
            .pr
            .as_ref()
    }

    /// Every shell row, in display order.
    pub fn shells(&self) -> impl Iterator<Item = &ShellRow> {
        self.projects
            .iter()
            .flat_map(|p| {
                p.worktrees
                    .iter()
                    .flat_map(|w| &w.shells)
                    .chain(&p.loose_shells)
            })
            .chain(&self.other_shells)
    }

    pub fn shell(&self, id: TerminalId) -> Option<&ShellRow> {
        self.shells().find(|s| s.id == id)
    }

    /// The terminal that runs a configured popup's command.
    pub fn command_popup(&self, id: TerminalId) -> Option<&ShellRow> {
        self.command_popups.iter().find(|p| p.id == id)
    }

    /// The popup shell of `worktree`, live or the last one that ended.
    pub fn popup(&self, worktree: &WorktreeRef) -> Option<&ShellRow> {
        self.popups.iter().find(|p| p.worktree == *worktree)
    }

    /// The worktree the selection works in, as a popup shell needs one: a
    /// shell's own, fixed when it was created, or the listed worktree an
    /// agent's cwd is in, ended or not. None for an agent outside every
    /// listed worktree.
    pub fn selected_worktree(&self, selected: Option<Selection>) -> Option<WorktreeRef> {
        let selected = selected?;
        if let Selection::Agent(id) = selected {
            return self.agent(id)?.worktree.clone();
        }
        self.projects.iter().find_map(|p| {
            let w = p.worktrees.iter().find(|w| match selected {
                Selection::Terminal(id) => w.shells.iter().any(|s| s.id == id),
                Selection::Agent(_) => false,
            })?;
            Some(WorktreeRef {
                project: p.id.clone(),
                path: w.path.clone(),
            })
        })
    }

    /// The listed worktree at `path`.
    pub fn worktree_at(&self, path: &str) -> Option<WorktreeRef> {
        self.projects.iter().find_map(|p| {
            let w = p.worktrees.iter().find(|w| w.path == path)?;
            Some(WorktreeRef {
                project: p.id.clone(),
                path: w.path.clone(),
            })
        })
    }

    /// Where a new agent goes: the selected shell's worktree, the selected
    /// agent's worktree or its own directory outside one, else the first
    /// project's main worktree.
    pub fn new_agent_target(&self, selected: Option<Selection>) -> Option<Target> {
        if let Some(shell) = selected
            .and_then(Selection::terminal)
            .and_then(|id| self.shell(id))
        {
            let project = &shell.worktree.project;
            return Some(Target {
                project: self
                    .projects
                    .iter()
                    .any(|p| p.id == *project)
                    .then(|| project.clone()),
                cwd: shell.worktree.path.clone(),
            });
        }
        if let Some(a) = selected
            .and_then(Selection::agent)
            .and_then(|id| self.agent(id))
        {
            return Some(Target {
                project: a.project.clone(),
                cwd: a
                    .worktree
                    .as_ref()
                    .map_or_else(|| a.cwd.clone(), |w| w.path.clone()),
            });
        }
        let p = self.projects.first()?;
        Some(Target {
            project: Some(p.id.clone()),
            cwd: p
                .worktrees
                .iter()
                .find(|w| w.main)
                .map_or_else(|| p.root.clone(), |w| w.path.clone()),
        })
    }

    /// The project a new worktree goes in: the selected agent's or shell's,
    /// else the first.
    pub fn new_worktree_project(&self, selected: Option<Selection>) -> Option<&ProjectGroup> {
        let shell_project = selected
            .and_then(Selection::terminal)
            .and_then(|id| self.shell(id))
            .and_then(|s| self.projects.iter().find(|p| p.id == s.worktree.project));
        shell_project
            .or_else(|| {
                let project = self.agent(selected?.agent()?)?.project.as_ref()?;
                self.projects.iter().find(|p| p.id == *project)
            })
            .or(self.projects.first())
    }
}

/// Where a new agent starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub project: Option<ProjectId>,
    pub cwd: String,
}

#[cfg(test)]
pub(crate) mod tests {
    use Selection::{Agent, Terminal};
    use chasm_protocol::{DaemonRow, ProjectRow};

    use super::*;

    fn id(n: u8) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T0{:02}", n).parse().unwrap()
    }

    pub(crate) fn project(id: &str, name: &str, root: &str) -> Row {
        Row::Project(ProjectRow {
            id: ProjectId(id.into()),
            name: name.into(),
            root: root.into(),
            common_git_dir: format!("{root}/.git"),
            last_harness: None,
        })
    }

    pub(crate) fn worktree(project: &str, path: &str, branch: Option<&str>, main: bool) -> Row {
        Row::Worktree(WorktreeRow {
            project: ProjectId(project.into()),
            path: path.into(),
            branch: branch.map(Into::into),
            head: None,
            main,
            locked: false,
            prunable: false,
            diff: None,
            pr: None,
        })
    }

    pub(crate) fn session(n: u8, cwd: &str, project: Option<&str>, status: SessionStatus) -> Row {
        Row::Session(SessionSummary {
            harness: chasm_protocol::Harness::Claude,
            approvals: Default::default(),
            model: None,
            mode: None,
            effort: None,
            defaults: None,
            run_approvals: None,
            id: id(n),
            cwd: cwd.into(),
            project: project.map(|p| ProjectId(p.into())),
            title: None,
            status,
            attention: None,
            effective_attention: None,
            disposition: None,
            stop: None,
            unseen: false,
            completed: false,
            draft_preview: None,
            queued: 0,
            background: None,
            open_request: None,
            created_ms: i64::from(n),
            last_activity_ms: 0,
        })
    }

    fn tid(n: u8) -> TerminalId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T1{:02}", n).parse().unwrap()
    }

    fn terminal(n: u8, project: &str, path: &str, kind: TerminalKind) -> Row {
        Row::Terminal(TerminalRow {
            id: tid(n),
            worktree: WorktreeRef {
                project: ProjectId(project.into()),
                path: path.into(),
            },
            kind,
            run: RunSeq(1),
            lifecycle: TerminalLifecycle::Running {},
            title: None,
            // Wherever it went since.
            cwd: Some("/somewhere/else".into()),
            foreground: Some("zsh".into()),
            created_ms: i64::from(n),
            last_activity_ms: 0,
            bell_seq: 0,
            last_command: None,
            command: None,
        })
    }

    fn shells(rows: &[ShellRow]) -> Vec<TerminalId> {
        rows.iter().map(|s| s.id).collect()
    }

    #[test]
    fn groups_shells_by_the_worktree_they_were_created_in() {
        let rows = [
            project("p1", "alpha", "/a"),
            worktree("p1", "/a", Some("main"), true),
            worktree("p1", "/a-wt/fix", Some("fix"), false),
            session(1, "/a", Some("p1"), SessionStatus::Idle {}),
            terminal(3, "p1", "/a-wt/fix", TerminalKind::Shell),
            terminal(1, "p1", "/a-wt/fix", TerminalKind::Shell),
            terminal(2, "p1", "/a", TerminalKind::Shell),
            terminal(4, "p1", "/a", TerminalKind::Popup),
            terminal(5, "p1", "/a-wt/gone", TerminalKind::Shell),
            terminal(6, "nope", "/x", TerminalKind::Shell),
        ];
        let model = SidebarModel::build(&rows, |c| PathBuf::from(c));
        let alpha = &model.projects[0];
        assert_eq!(shells(&alpha.worktrees[0].shells), [tid(2)]);
        // An agent-free worktree lists its shells, oldest first.
        assert!(alpha.worktrees[1].agents.is_empty());
        assert_eq!(shells(&alpha.worktrees[1].shells), [tid(1), tid(3)]);
        assert_eq!(shells(&alpha.loose_shells), [tid(5)]);
        assert_eq!(shells(&model.other_shells), [tid(6)]);
        // A shell of an unregistered project names none.
        let target = model.new_agent_target(Some(Terminal(tid(6)))).unwrap();
        assert_eq!((target.project, target.cwd.as_str()), (None, "/x"));
        // Popups aren't listed.
        assert!(model.shell(tid(4)).is_none());
        assert_eq!(model.shell(tid(1)).unwrap().name(), "zsh");
        // A shell's worktree is where new agents and worktrees go.
        let target = model.new_agent_target(Some(Terminal(tid(3)))).unwrap();
        assert_eq!(target.cwd, "/a-wt/fix");
        assert_eq!(
            model
                .new_worktree_project(Some(Terminal(tid(3))))
                .unwrap()
                .name,
            "alpha"
        );
    }

    #[test]
    fn popups_are_kept_per_worktree_and_found_from_the_selection() {
        let mut ended = terminal(7, "p1", "/a", TerminalKind::Popup);
        if let Row::Terminal(t) = &mut ended {
            t.lifecycle = TerminalLifecycle::Exited {
                status: Some(0),
                signal: None,
            };
        }
        let rows = [
            project("p1", "alpha", "/a"),
            worktree("p1", "/a", Some("main"), true),
            worktree("p1", "/a-wt/fix", Some("fix"), false),
            session(1, "/a-wt/fix", Some("p1"), SessionStatus::Idle {}),
            session(2, "/elsewhere", Some("p1"), SessionStatus::Idle {}),
            terminal(1, "p1", "/a", TerminalKind::Shell),
            terminal(4, "p1", "/a", TerminalKind::Popup),
            ended,
        ];
        let model = SidebarModel::build(&rows, |c| PathBuf::from(c));
        let wt = |path: &str| WorktreeRef {
            project: ProjectId("p1".into()),
            path: path.into(),
        };
        // The live popup wins over a newer ended one.
        assert_eq!(model.popups.len(), 1);
        assert_eq!(model.popup(&wt("/a")).unwrap().id, tid(4));
        assert!(model.popup(&wt("/a-wt/fix")).is_none());
        assert_eq!(
            model.selected_worktree(Some(Terminal(tid(1)))),
            Some(wt("/a"))
        );
        assert_eq!(
            model.selected_worktree(Some(Agent(id(1)))),
            Some(wt("/a-wt/fix"))
        );
        // An agent outside every worktree has none.
        assert_eq!(model.selected_worktree(Some(Agent(id(2)))), None);
        assert_eq!(model.selected_worktree(None), None);
    }

    /// `/tmp` resolves to `/private/tmp`, as on macOS.
    fn canonical(cwd: &str) -> PathBuf {
        match cwd.strip_prefix("/tmp/") {
            Some(rest) => Path::new("/private/tmp").join(rest),
            None => PathBuf::from(cwd),
        }
    }

    fn titles(agents: &[AgentRow]) -> Vec<SessionId> {
        agents.iter().map(|a| a.id).collect()
    }

    #[test]
    fn a_new_agent_goes_in_the_selected_agents_worktree() {
        let rows = [
            project("p1", "alpha", "/a"),
            project("p2", "beta", "/b"),
            worktree("p1", "/a", Some("main"), true),
            worktree("p1", "/a-wt/fix", Some("fix"), false),
            session(1, "/a-wt/fix/src", Some("p1"), SessionStatus::Idle {}),
            session(2, "/elsewhere", None, SessionStatus::Idle {}),
            session(3, "/b/sub", Some("p2"), SessionStatus::Idle {}),
            session(
                4,
                "/b/old",
                Some("p2"),
                crate::sidebar::model::ended_status(),
            ),
        ];
        let model = SidebarModel::build(rows.iter(), |c| PathBuf::from(c));
        let target = |s| model.new_agent_target(s).unwrap();
        assert_eq!(target(Some(Agent(id(1)))).cwd, "/a-wt/fix");
        assert_eq!(
            target(Some(Agent(id(1)))).project,
            Some(ProjectId("p1".into()))
        );
        assert_eq!(target(Some(Agent(id(2)))).cwd, "/elsewhere");
        assert_eq!(target(Some(Agent(id(2)))).project, None);
        // Outside any worktree of its project, its own directory.
        assert_eq!(target(Some(Agent(id(3)))).cwd, "/b/sub");
        assert_eq!(target(None).cwd, "/a");
        // An ended session still places it.
        assert_eq!(target(Some(Agent(id(4)))).cwd, "/b/old");
        assert_eq!(
            model.new_worktree_project(Some(Agent(id(4)))).unwrap().name,
            "beta"
        );
        assert_eq!(
            model.new_worktree_project(Some(Agent(id(3)))).unwrap().name,
            "beta"
        );
        assert_eq!(
            model.new_worktree_project(Some(Agent(id(2)))).unwrap().name,
            "alpha"
        );
    }

    #[test]
    fn groups_agents_by_project_and_worktree() {
        let rows = vec![
            project("p2", "zeta", "/src/zeta"),
            project("p1", "Alpha", "/private/tmp/alpha"),
            worktree("p1", "/private/tmp/alpha-wt/fix", Some("fix"), false),
            worktree("p1", "/private/tmp/alpha", Some("main"), true),
            worktree("p1", "/private/tmp/alpha-wt/auth", Some("Auth"), false),
            worktree("p1", "/private/tmp/alpha/nested", None, false),
            worktree("p2", "/src/zeta", Some("main"), true),
            // Unresolved cwd, in a subdirectory of a worktree.
            session(
                1,
                "/tmp/alpha-wt/fix/src",
                Some("p1"),
                SessionStatus::Working {},
            ),
            session(2, "/private/tmp/alpha", Some("p1"), SessionStatus::Idle {}),
            // The innermost worktree wins.
            session(
                3,
                "/private/tmp/alpha/nested/x",
                Some("p1"),
                SessionStatus::Blocked {},
            ),
            // A sibling with a common prefix is no match.
            session(
                4,
                "/private/tmp/alpha-old",
                Some("p1"),
                SessionStatus::New {},
            ),
            session(5, "/home/x", None, SessionStatus::Idle {}),
            session(6, "/private/tmp/alpha", Some("p1"), ended_status()),
            match session(8, "/private/tmp/alpha", Some("p1"), ended_status()) {
                Row::Session(s) => Row::Session(SessionSummary {
                    disposition: Some(Disposition::Settled { since_ms: 1 }),
                    ..s
                }),
                _ => unreachable!(),
            },
            session(
                7,
                "/src/zeta",
                Some("p2"),
                SessionStatus::Failed {
                    message: "boom".into(),
                },
            ),
            Row::Daemon(DaemonRow {
                phase: DaemonPhase::Ready {},
                harnesses: Vec::new(),
                usage: Vec::new(),
                plugin_problem: None,
            }),
        ];
        let model = SidebarModel::build(&rows, canonical);
        let names: Vec<_> = model.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "zeta"]);
        let alpha = &model.projects[0];
        let labels: Vec<_> = alpha.worktrees.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["main", "Auth", "fix", "nested"]);
        // Listed with a process or not.
        assert_eq!(titles(&alpha.worktrees[0].agents), [id(2), id(6)]);
        assert_eq!(titles(&alpha.worktrees[1].agents), []);
        assert_eq!(titles(&alpha.worktrees[2].agents), [id(1)]);
        assert_eq!(titles(&alpha.worktrees[3].agents), [id(3)]);
        assert_eq!(titles(&alpha.loose), [id(4)]);
        assert_eq!(titles(&model.projects[1].worktrees[0].agents), [id(7)]);
        assert_eq!(titles(&model.other), [id(5)]);
        assert_eq!(model.daemon, Some(DaemonPhase::Ready {}));
        // Settled sessions aren't listed, but a pane may still show one.
        assert_eq!(model.agents().count(), 7);
        assert!(model.agents().all(|a| a.id != id(8)));
        assert!(model.agent(id(8)).unwrap().settled());
    }

    #[test]
    fn a_session_of_an_unknown_project_is_other() {
        let rows = vec![session(1, "/x", Some("gone"), SessionStatus::Idle {})];
        let model = SidebarModel::build(&rows, canonical);
        assert_eq!(titles(&model.other), [id(1)]);
        assert_eq!(model.other[0].title, UNTITLED);
    }

    /// Whether `name` shows any run of `id`'s characters long enough to
    /// read as an ID.
    fn shows_id(name: &str, id: SessionId) -> bool {
        let id = id.to_string().to_lowercase();
        let name = name.to_lowercase();
        (0..=id.len() - 4).any(|i| name.contains(&id[i..i + 4]))
    }

    #[test]
    fn an_untitled_session_is_never_named_by_its_id() {
        for n in [1, 7, 42, 99] {
            for (harness, title) in chasm_protocol::Harness::ALL
                .into_iter()
                .flat_map(|h| [None, Some(""), Some("  \n ")].map(|t| (h, t)))
            {
                let mut row = session(n, "/x", None, SessionStatus::Idle {});
                if let Row::Session(s) = &mut row {
                    s.harness = harness;
                    s.title = title.map(Into::into);
                }
                let model = SidebarModel::build([&row], canonical);
                let agent = model.agent(id(n)).unwrap();
                assert_eq!(agent.title, UNTITLED);
                assert!(!agent.titled);
                assert!(!shows_id(&agent.title, id(n)));
            }
            // Before its row arrives.
            assert!(!shows_id(&agent_name(None), id(n)));
        }
        assert_eq!(session_name(Some("fix the thing")), "fix the thing");
    }
}
