//! The sidebar's view-model, built from the `Index` topic's rows without
//! GPUI: projects, their worktrees, and one row per live agent in each.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chasm_model::SessionId;
use chasm_protocol::{
    Attention, DaemonPhase, ProjectId, Row, SessionStatus, SessionSummary, WorktreeRow,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidebarModel {
    pub projects: Vec<ProjectGroup>,
    /// Agents outside every registered project.
    pub other: Vec<AgentRow>,
    pub daemon: Option<DaemonPhase>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectGroup {
    pub id: ProjectId,
    pub name: String,
    pub root: String,
    /// The main worktree first, then by name.
    pub worktrees: Vec<WorktreeGroup>,
    /// The project's agents in no listed worktree, such as one whose
    /// worktree was removed.
    pub loose: Vec<AgentRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorktreeGroup {
    pub path: String,
    /// The branch, or the directory name for a detached HEAD.
    pub label: String,
    pub main: bool,
    pub agents: Vec<AgentRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentRow {
    pub id: SessionId,
    pub title: String,
    pub cwd: String,
    pub status: SessionStatus,
    pub attention: Option<Attention>,
    /// The oldest open request, in one line.
    pub open_request: Option<String>,
    pub unseen: bool,
    created_ms: i64,
}

/// Whether the session has an agent to show: every status but `Ended`.
/// A failed run stays, so its failure is seen.
pub fn is_live(status: &SessionStatus) -> bool {
    !matches!(status, SessionStatus::Ended {})
}

impl AgentRow {
    fn new(s: &SessionSummary) -> Self {
        let title = match &s.title {
            Some(t) if !t.trim().is_empty() => t.clone(),
            _ => format!("Claude {}", short_id(s.id)),
        };
        Self {
            id: s.id,
            title,
            cwd: s.cwd.clone(),
            status: s.status.clone(),
            attention: s.attention.clone(),
            open_request: s.open_request.clone(),
            unseen: s.unseen,
            created_ms: s.created_ms,
        }
    }
}

/// The last characters of a session ID, which differ between sessions
/// started close together (the first ones are its time).
pub fn short_id(id: SessionId) -> String {
    let s = id.to_string();
    s[s.len() - 6..].to_lowercase()
}

fn basename(path: &str) -> String {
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
        let mut daemon = None;
        for row in rows {
            match row {
                Row::Project(p) => {
                    projects.insert(
                        p.id.clone(),
                        ProjectGroup {
                            id: p.id.clone(),
                            name: p.name.clone(),
                            root: p.root.clone(),
                            worktrees: Vec::new(),
                            loose: Vec::new(),
                        },
                    );
                }
                Row::Worktree(w) => worktrees.push(w),
                Row::Session(s) if is_live(&s.status) => sessions.push(s),
                Row::Daemon(d) => daemon = Some(d.phase.clone()),
                _ => {}
            }
        }
        for w in worktrees {
            if let Some(project) = projects.get_mut(&w.project) {
                project.worktrees.push(WorktreeGroup {
                    path: w.path.clone(),
                    label: w.branch.clone().unwrap_or_else(|| basename(&w.path)),
                    main: w.main,
                    agents: Vec::new(),
                });
            }
        }
        sessions.sort_by_key(|s| (s.created_ms, s.id));
        let mut other = Vec::new();
        for s in sessions {
            let row = AgentRow::new(s);
            let Some(project) = s.project.as_ref().and_then(|p| projects.get_mut(p)) else {
                other.push(row);
                continue;
            };
            let cwd = canonical(&s.cwd);
            // The innermost worktree holding the cwd, by whole components.
            let worktree = project
                .worktrees
                .iter_mut()
                .filter(|w| cwd.starts_with(&w.path) || Path::new(&s.cwd).starts_with(&w.path))
                .max_by_key(|w| w.path.len());
            match worktree {
                Some(w) => w.agents.push(row),
                None => project.loose.push(row),
            }
        }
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
            daemon,
        }
    }

    /// Every agent row, in display order.
    pub fn agents(&self) -> impl Iterator<Item = &AgentRow> {
        self.projects
            .iter()
            .flat_map(|p| p.worktrees.iter().flat_map(|w| &w.agents).chain(&p.loose))
            .chain(&self.other)
    }

    pub fn agent(&self, id: SessionId) -> Option<&AgentRow> {
        self.agents().find(|a| a.id == id)
    }

    /// Where a new agent goes: the selected agent's worktree, or its own
    /// directory outside one, else the first project's main worktree.
    pub fn new_agent_target(&self, selected: Option<SessionId>) -> Option<Target> {
        if let Some(id) = selected {
            for p in &self.projects {
                for w in &p.worktrees {
                    if w.agents.iter().any(|a| a.id == id) {
                        return Some(Target {
                            project: Some(p.id.clone()),
                            cwd: w.path.clone(),
                        });
                    }
                }
                if let Some(a) = p.loose.iter().find(|a| a.id == id) {
                    return Some(Target {
                        project: Some(p.id.clone()),
                        cwd: a.cwd.clone(),
                    });
                }
            }
            if let Some(a) = self.other.iter().find(|a| a.id == id) {
                return Some(Target {
                    project: None,
                    cwd: a.cwd.clone(),
                });
            }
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

    /// The project a new worktree goes in: the selected agent's, else the
    /// first.
    pub fn new_worktree_project(&self, selected: Option<SessionId>) -> Option<&ProjectGroup> {
        selected
            .and_then(|id| {
                self.projects.iter().find(|p| {
                    p.loose.iter().any(|a| a.id == id)
                        || p.worktrees
                            .iter()
                            .any(|w| w.agents.iter().any(|a| a.id == id))
                })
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
mod tests {
    use chasm_protocol::{DaemonRow, ProjectRow};

    use super::*;

    fn id(n: u8) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T0{:02}", n).parse().unwrap()
    }

    fn project(id: &str, name: &str, root: &str) -> Row {
        Row::Project(ProjectRow {
            id: ProjectId(id.into()),
            name: name.into(),
            root: root.into(),
            common_git_dir: format!("{root}/.git"),
        })
    }

    fn worktree(project: &str, path: &str, branch: Option<&str>, main: bool) -> Row {
        Row::Worktree(WorktreeRow {
            project: ProjectId(project.into()),
            path: path.into(),
            branch: branch.map(Into::into),
            head: None,
            main,
            locked: false,
            prunable: false,
        })
    }

    fn session(n: u8, cwd: &str, project: Option<&str>, status: SessionStatus) -> Row {
        Row::Session(SessionSummary {
            id: id(n),
            cwd: cwd.into(),
            project: project.map(|p| ProjectId(p.into())),
            title: None,
            status,
            attention: None,
            unseen: false,
            draft_preview: None,
            queued: 0,
            open_request: None,
            created_ms: i64::from(n),
            last_activity_ms: 0,
        })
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
        ];
        let model = SidebarModel::build(rows.iter(), |c| PathBuf::from(c));
        let target = |s| model.new_agent_target(s).unwrap();
        assert_eq!(target(Some(id(1))).cwd, "/a-wt/fix");
        assert_eq!(target(Some(id(1))).project, Some(ProjectId("p1".into())));
        assert_eq!(target(Some(id(2))).cwd, "/elsewhere");
        assert_eq!(target(Some(id(2))).project, None);
        // Outside any worktree of its project, its own directory.
        assert_eq!(target(Some(id(3))).cwd, "/b/sub");
        assert_eq!(target(None).cwd, "/a");
        assert_eq!(
            model.new_worktree_project(Some(id(3))).unwrap().name,
            "beta"
        );
        assert_eq!(
            model.new_worktree_project(Some(id(2))).unwrap().name,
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
            session(6, "/private/tmp/alpha", Some("p1"), SessionStatus::Ended {}),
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
            }),
        ];
        let model = SidebarModel::build(&rows, canonical);
        let names: Vec<_> = model.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "zeta"]);
        let alpha = &model.projects[0];
        let labels: Vec<_> = alpha.worktrees.iter().map(|w| w.label.as_str()).collect();
        assert_eq!(labels, ["main", "Auth", "fix", "nested"]);
        assert_eq!(titles(&alpha.worktrees[0].agents), [id(2)]);
        assert_eq!(titles(&alpha.worktrees[1].agents), []);
        assert_eq!(titles(&alpha.worktrees[2].agents), [id(1)]);
        assert_eq!(titles(&alpha.worktrees[3].agents), [id(3)]);
        assert_eq!(titles(&alpha.loose), [id(4)]);
        assert_eq!(titles(&model.projects[1].worktrees[0].agents), [id(7)]);
        assert_eq!(titles(&model.other), [id(5)]);
        assert_eq!(model.daemon, Some(DaemonPhase::Ready {}));
        // Ended sessions have no agent to show.
        assert!(model.agent(id(6)).is_none());
        assert_eq!(model.agents().count(), 6);
    }

    #[test]
    fn a_session_of_an_unknown_project_is_other() {
        let rows = vec![session(1, "/x", Some("gone"), SessionStatus::Idle {})];
        let model = SidebarModel::build(&rows, canonical);
        assert_eq!(titles(&model.other), [id(1)]);
        assert_eq!(model.other[0].title, format!("Claude {}", short_id(id(1))));
    }
}
