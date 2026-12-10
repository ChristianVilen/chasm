//! Closing a project, which takes it out of the sidebar once nothing in
//! it needs the user: its agents that can be settled are, and its tabs
//! and shells close. Agents working or waiting on the user are kept, with
//! the tabs showing them, so the project stays until they are done.

use std::collections::HashSet;

use chasm_client::WorkspaceView;
use chasm_model::{SessionId, TerminalId, WindowId};
use chasm_protocol::layout::Binding;
use chasm_protocol::{PaneId, ProjectId, SessionStatus, WorktreeRef};

use super::menu::settle_blocker;
use super::model::{AgentRow, ShellRow, SidebarModel};

/// What closing a project does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Closing {
    pub settle: Vec<SessionId>,
    /// Its tabs showing no kept agent, with their panes.
    pub tabs: Vec<(WorktreeRef, WindowId, Vec<PaneId>)>,
    /// Its live shells in no tab.
    pub shells: Vec<TerminalId>,
    /// How many terminals the tabs and shells closed hold.
    pub terminals: usize,
    /// What the live shells it closes run besides the shell itself.
    pub running: Vec<String>,
    /// The agents kept as they wait on the user.
    pub kept_waiting: usize,
    /// The agents kept as their turn runs.
    pub kept_working: usize,
}

/// Whether `name`, a foreground process, is a shell at its prompt.
fn is_shell(name: &str) -> bool {
    let name = name.trim_start_matches('-');
    let name = crate::paths::basename(name);
    matches!(
        name,
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ksh"
            | "tcsh"
            | "csh"
            | "nu"
            | "elvish"
            | "xonsh"
            | "pwsh"
    )
}

/// What `shell` runs besides itself.
fn running(shell: &ShellRow) -> Option<&str> {
    let fg = shell.foreground.as_deref()?;
    (shell.is_live() && !is_shell(fg)).then_some(fg)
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
        let mut kept: HashSet<SessionId> = HashSet::new();
        for agent in agents {
            match settle_blocker(agent, false) {
                None => this.settle.push(agent.id),
                Some(_) => {
                    kept.insert(agent.id);
                    let waiting =
                        agent.open_request.is_some() || agent.status == (SessionStatus::Blocked {});
                    if waiting {
                        this.kept_waiting += 1;
                    } else {
                        this.kept_working += 1;
                    }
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
                let keeps = leaves.iter().any(
                    |(_, b)| matches!(b, Binding::Agent { session } if kept.contains(session)),
                );
                if keeps {
                    continue;
                }
                this.terminals += terminals.len();
                this.running.extend(
                    terminals
                        .iter()
                        .filter_map(|t| shell(*t))
                        .filter_map(running)
                        .map(str::to_owned),
                );
                let panes = leaves.iter().map(|(p, _)| *p).collect();
                this.tabs.push((worktree.clone(), window.id, panes));
            }
        }
        for s in model.shells() {
            if s.worktree.project == *project && s.is_live() && !in_tabs.contains(&s.id) {
                this.shells.push(s.id);
                this.terminals += 1;
                this.running.extend(running(s).map(str::to_owned));
            }
        }
        this
    }

    /// What it settles and closes, briefly.
    pub fn summary(&self) -> Option<String> {
        let count = |n: usize, one: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {one}s")),
        };
        let parts: Vec<String> = [
            count(self.settle.len(), "agent"),
            count(self.terminals, "terminal"),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// The agents it keeps, if any, as "2 agents waiting on you".
    pub fn keeps(&self) -> Option<String> {
        let agents = |n: usize| {
            if n == 1 {
                "1 agent".into()
            } else {
                format!("{n} agents")
            }
        };
        match (self.kept_working, self.kept_waiting) {
            (0, 0) => None,
            (0, w) => Some(format!("{} waiting on you", agents(w))),
            (r, 0) => Some(format!("{} working", agents(r))),
            (r, w) => Some(format!("{} working and {w} waiting on you", agents(r))),
        }
    }

    /// What it keeps, for `project`, if anything.
    pub fn kept(&self, project: &str) -> Option<String> {
        self.keeps().map(|what| format!("{project}: kept {what}"))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use chasm_model::{DividerId, RunSeq};
    use chasm_protocol::layout::{Axis, LayoutRev, Side, WorktreeLayout};
    use chasm_protocol::{
        ProjectRow, Row, SessionSummary, TerminalKind, TerminalLifecycle, TerminalRow, WorktreeRow,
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
            side_chat_of: None,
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
            unseen: false,
            completed: false,
            draft_preview: None,
            queued: 0,
            background: None,
            open_request: None,
            created_ms: 1,
            last_activity_ms: 1,
        })
    }

    fn terminal(n: u16, foreground: &str) -> Row {
        Row::Terminal(TerminalRow {
            id: ulid::<TerminalId>(n),
            worktree: wt("/a"),
            kind: TerminalKind::Shell,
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
    fn settles_what_it_can_and_keeps_tabs_of_agents_it_keeps() {
        let rows = vec![
            Row::Project(ProjectRow {
                profile: None,
                id: ProjectId("p".into()),
                name: "acme".into(),
                root: "/a".into(),
                common_git_dir: Some("/a/.git".into()),
                kind: Default::default(),
                last_harness: None,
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
                pr: None,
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
            terminal(10, "zsh"),
            terminal(11, "cargo"),
            terminal(12, "-zsh"),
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
        // Its agent's turn runs: kept with the shell beside it.
        tab(&mut layout, 2, &[agent(2), term(13)]);
        tab(&mut layout, 3, &[term(11)]);
        let view = WorkspaceView {
            profile: None,
            ui_state: None,
            display: None,
            config: None,
            layouts: HashMap::from([(wt("/a"), layout)]),
            selection: None,
        };
        let p = ProjectId("p".into());
        let agents: Vec<_> = (model.agents().chain(&model.settled))
            .filter(|a| a.project.as_ref() == Some(&p))
            .collect();
        let closing = Closing::plan(&model, Some(&view), &p, &agents);
        assert_eq!(closing.settle, [ulid::<SessionId>(1), ulid::<SessionId>(5)]);
        assert_eq!(
            closing
                .tabs
                .iter()
                .map(|(_, w, panes)| (*w, panes.len()))
                .collect::<Vec<_>>(),
            [(ulid::<WindowId>(1), 2), (ulid::<WindowId>(3), 1)]
        );
        // The shell in no tab.
        assert_eq!(closing.shells, [ulid::<TerminalId>(12)]);
        assert_eq!(closing.terminals, 3);
        // vim stays with its tab; a login shell is at its prompt.
        assert_eq!(closing.running, ["cargo"]);
        assert_eq!(closing.summary().as_deref(), Some("2 agents, 3 terminals"));
        assert_eq!(
            closing.kept("acme").as_deref(),
            Some("acme: kept 1 agent working and 1 waiting on you")
        );

        let none = Closing::plan(&model, None, &ProjectId("none".into()), &[]);
        assert_eq!(none, Closing::default());
        assert_eq!(none.summary(), None);
        assert_eq!(none.kept("none"), None);
    }
}
