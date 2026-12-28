//! Closing a project, which takes it out of the sidebar: its agents are
//! archived whatever they are doing, and its tabs and shells close.

use std::collections::HashSet;

use chasm_client::WorkspaceView;
use chasm_model::TerminalId;
use chasm_protocol::layout::Binding;
use chasm_protocol::{
    ProjectCloseActivity, ProjectClosePlan, ProjectCloseTab, ProjectId, SessionStatus,
    project_close_command,
};

use super::model::{AgentRow, ShellRow, SidebarModel};

/// What closing a project does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Closing {
    pub plan: ProjectClosePlan,
    /// How many terminals the tabs and shells closed hold.
    pub terminals: usize,
    /// What the live shells it closes run besides the shell itself.
    pub running: Vec<String>,
    /// The agents closed as they wait on the user.
    pub waiting: usize,
    /// The agents closed as their turn runs.
    pub working: usize,
    /// The agents closed with a prompt queued, which is kept as a draft.
    pub queued: usize,
}

fn running(shell: &ShellRow) -> Option<&str> {
    shell
        .is_live()
        .then_some(shell.foreground.as_deref())
        .flatten()
        .and_then(project_close_command)
}

impl Closing {
    /// What closing `project` does, whose lines show `agents`.
    pub fn plan(
        model: &SidebarModel,
        view: Option<&WorkspaceView>,
        project: &ProjectId,
        agents: &[&AgentRow],
    ) -> Self {
        let mut this = Self::default();
        for agent in agents {
            this.plan.agents.push(agent.id);
            for affected in std::iter::once(*agent).chain(model.side_chats_of(agent.id)) {
                if affected.id != agent.id {
                    this.plan.side_chats.push(affected.id);
                }
                this.plan.open_requests.extend(
                    affected
                        .open_request_ids
                        .iter()
                        .cloned()
                        .map(|request| (affected.id, request)),
                );
                let activity = ProjectCloseActivity::observed(
                    affected.clock,
                    affected.status == SessionStatus::Working {},
                    affected.open_request.is_some() || affected.status == SessionStatus::Blocked {},
                );
                match activity {
                    Some(activity) => {
                        this.plan.active_agents.push((affected.id, activity));
                        match activity {
                            ProjectCloseActivity::Waiting { .. } => this.waiting += 1,
                            ProjectCloseActivity::Working { .. } => this.working += 1,
                        }
                    }
                    None if affected.queued > 0 => this.queued += 1,
                    None => {}
                }
            }
        }
        let shell = |id: TerminalId| model.shells().find(|s| s.id == id);
        let mut in_tabs: HashSet<TerminalId> = HashSet::new();
        let mut layouts: Vec<_> = view
            .into_iter()
            .flat_map(|v| &v.layouts)
            .filter(|(w, _)| w.project == *project)
            .collect();
        layouts.sort_by(|a, b| a.0.path.cmp(&b.0.path));
        for (worktree, layout) in layouts {
            for window in &layout.windows {
                let leaves = window.root.leaves();
                let terminals: Vec<TerminalId> = leaves
                    .iter()
                    .filter_map(|(_, b)| match b {
                        Binding::Terminal { terminal } => Some(*terminal),
                        Binding::Agent { .. } => None,
                    })
                    .collect();
                in_tabs.extend(&terminals);
                this.plan.tab_terminals.extend(
                    terminals
                        .iter()
                        .filter_map(|&id| shell(id).map(|s| (id, s.run))),
                );
                this.terminals += terminals.len();
                for id in terminals {
                    if let Some(command) = shell(id).and_then(running) {
                        this.running.push(command.to_owned());
                        this.plan.foreground_commands.push((id, command.to_owned()));
                    }
                }
                this.plan.tabs.push(ProjectCloseTab {
                    worktree: worktree.clone(),
                    window: window.id,
                    panes: leaves.into_iter().map(|(p, b)| (p, b.clone())).collect(),
                });
            }
        }
        for s in model.shells() {
            if s.worktree.project == *project && s.is_live() && !in_tabs.contains(&s.id) {
                this.plan.shells.push((s.id, s.run));
                this.terminals += 1;
                if let Some(command) = running(s) {
                    this.running.push(command.to_owned());
                    this.plan
                        .foreground_commands
                        .push((s.id, command.to_owned()));
                }
            }
        }
        this
    }

    /// What it archives and closes, briefly.
    pub fn summary(&self) -> Option<String> {
        let count = |n: usize, one: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {one}s")),
        };
        let parts: Vec<String> = [
            count(self.plan.agents.len(), "agent"),
            count(self.terminals, "terminal"),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// What closing it interrupts or discards, if anything, as the
    /// question put before it is done.
    pub fn interrupts(&self) -> Option<String> {
        let agents = |n: usize| match n {
            1 => "1 agent".to_owned(),
            n => format!("{n} agents"),
        };
        match (self.working, self.waiting) {
            (0, 0) => None,
            (0, w) => Some(format!("{} waiting on you", agents(w))),
            (r, 0) => Some(format!("{} working", agents(r))),
            (r, w) => Some(format!("{} working and {w} waiting on you", agents(r))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chasm_model::{DividerId, RunSeq, SessionId, WindowId};
    use chasm_protocol::layout::{Axis, LayoutRev, Side, WorktreeLayout};
    use chasm_protocol::{
        PaneId, ProjectRow, Row, SessionSummary, TerminalKind, TerminalLifecycle, TerminalRow,
        WorktreeRef, WorktreeRow,
    };

    use super::*;

    fn ulid<T: std::str::FromStr>(n: u16) -> T
    where
        T::Err: std::fmt::Debug,
    {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn wt(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn session(n: u16, project: Option<&str>, cwd: &str, status: SessionStatus) -> Row {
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
            id: ulid::<SessionId>(n),
            cwd: cwd.into(),
            project: project.map(|p| ProjectId(p.into())),
            worktree: None,
            title: None,
            status,
            clock: None,
            effective_attention: None,
            disposition: None,
            stop: None,
            usage_limit: None,
            unseen: false,
            completed: false,
            last_turn_failed: false,
            draft_preview: None,
            queued: 0,
            armed: None,
            unprompted: false,
            background: None,
            subagents: Vec::new(),
            open_request: None,
            open_request_ids: Vec::new(),
            created_ms: 1,
            changed_ms: None,
            last_activity_ms: 1,
        })
    }

    fn terminal(n: u16, foreground: &str) -> Row {
        Row::Terminal(TerminalRow {
            id: ulid::<TerminalId>(n),
            worktree: wt("/a"),
            kind: TerminalKind::Shell,
            profile: None,
            run: RunSeq(1),
            lifecycle: TerminalLifecycle::Running {},
            title: None,
            cwd: None,
            foreground: Some(foreground.into()),
            created_ms: 1,
            last_activity_ms: 1,
            bell_seq: 0,
            last_command: None,
            command: None,
        })
    }

    /// Opens a tab of `leaves` in `layout`.
    fn tab(layout: &mut WorktreeLayout, n: u16, leaves: &[Binding]) {
        let pane = |i: usize| ulid::<PaneId>(n * 100 + i as u16);
        let window = ulid::<WindowId>(n);
        layout
            .open_window(window, pane(0), leaves[0].clone(), None, true)
            .unwrap();
        for (i, b) in leaves.iter().enumerate().skip(1) {
            let divider = ulid::<DividerId>(n * 100 + 50 + i as u16);
            layout
                .split(
                    window,
                    pane(i - 1),
                    pane(i),
                    divider,
                    b.clone(),
                    Axis::LeftRight,
                    Side::After,
                )
                .unwrap();
        }
    }

    #[test]
    fn closes_everything_and_says_what_it_interrupts() {
        let rows = vec![
            Row::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                profile: None,
                id: ProjectId("p".into()),
                name: "acme".into(),
                renamed: None,
                root: "/a".into(),
                common_git_dir: Some("/a/.git".into()),
                kind: Default::default(),
                last_harness: None,
                icon: None,
                images: Vec::new(),
                github: None,
            }),
            Row::Worktree(WorktreeRow {
                project: ProjectId("p".into()),
                path: "/a".into(),
                branch: Some("main".into()),
                head: None,
                main: true,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                pr: None,
                issue: None,
                upstream: None,
            }),
            session(1, Some("p"), "/a", SessionStatus::Idle {}),
            session(2, Some("p"), "/a", SessionStatus::Working {}),
            session(3, Some("p"), "/a", SessionStatus::Blocked {}),
            session(4, Some("other"), "/a", SessionStatus::Idle {}),
            // Ended, as its line still shows it.
            session(
                5,
                Some("p"),
                "/a",
                SessionStatus::Failed {
                    message: "boom".into(),
                },
            ),
            terminal(10, "/usr/bin/nu"),
            terminal(11, "cargo"),
            terminal(12, "-nu"),
            terminal(13, "vim"),
        ];
        let model = SidebarModel::build_placed(&rows);
        let agent = |n| Binding::Agent {
            session: ulid::<SessionId>(n),
        };
        let term = |n| Binding::Terminal {
            terminal: ulid::<TerminalId>(n),
        };
        let mut layout = WorktreeLayout::new(wt("/a"), LayoutRev(1));
        tab(&mut layout, 1, &[agent(1), term(10)]);
        // Its agent's turn runs.
        tab(&mut layout, 2, &[agent(2), term(13)]);
        tab(&mut layout, 3, &[term(11)]);
        let view = WorkspaceView {
            sidebar_projects: Vec::new(),
            profile: None,
            ui_state: None,
            display: None,
            config: None,
            layouts: HashMap::from([(wt("/a"), layout)]),
            selection: None,
        };
        let p = ProjectId("p".into());
        let agents: Vec<_> = (model.agents().chain(&model.archived))
            .filter(|a| a.project.as_ref() == Some(&p))
            .collect();
        let closing = Closing::plan(&model, Some(&view), &p, &agents);
        assert_eq!(
            closing.plan.agents,
            [
                ulid::<SessionId>(1),
                ulid::<SessionId>(2),
                ulid::<SessionId>(3),
                ulid::<SessionId>(5)
            ]
        );
        assert_eq!(
            closing
                .plan
                .tabs
                .iter()
                .map(|tab| (tab.window, tab.panes.len()))
                .collect::<Vec<_>>(),
            [
                (ulid::<WindowId>(1), 2),
                (ulid::<WindowId>(2), 2),
                (ulid::<WindowId>(3), 1)
            ]
        );
        // The shell in no tab.
        assert_eq!(closing.plan.shells, [(ulid::<TerminalId>(12), RunSeq(1))]);
        assert_eq!(closing.terminals, 4);
        // A login shell is at its prompt.
        assert_eq!(closing.running, ["vim", "cargo"]);
        assert_eq!(closing.summary().as_deref(), Some("4 agents, 4 terminals"));
        assert_eq!(
            closing.interrupts().as_deref(),
            Some("1 agent working and 1 waiting on you")
        );

        let none = Closing::plan(&model, None, &ProjectId("none".into()), &[]);
        assert_eq!(none, Closing::default());
        assert_eq!(none.summary(), None);
        assert_eq!(none.interrupts(), None);
    }
}
