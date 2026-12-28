//! What the `Index` says of the chat's session that changes how it draws:
//! its harness and what that harness can do, where it runs, and the setup
//! of the new worktree it waits on.

use std::collections::HashMap;
use std::path::Path;

use chasm_model::{AgentMode, ApprovalMode, Harness, HarnessCaps, SessionId};
use chasm_protocol::{
    Availability, HarnessRow, Key, ProjectId, ProjectKind, Row, SessionRole, SessionStatus,
    WorktreeOpRow, WorktreeRef,
};

use crate::sidebar::limit::Limit;

/// A worktree of the session's project, as a new worktree's menu lists it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ProjectWorktree {
    pub at: WorktreeRef,
    /// `None` for a detached HEAD.
    pub branch: Option<String>,
    pub main: bool,
    /// The number of its branch's pull request, if it has one.
    pub pr: Option<u64>,
}

/// What kind of place a session runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// A git project's main worktree.
    Main,
    /// A git project's linked worktree.
    Worktree,
    /// A folder project, outside every repository.
    Folder,
    /// The home folder.
    Home,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Facts {
    pub harness: Harness,
    pub approvals: ApprovalMode,
    /// The model chosen for its next turns, if any.
    pub model: Option<String>,
    /// The permission mode chosen for its next turns, if any.
    pub mode: Option<AgentMode>,
    /// The reasoning effort chosen for its next turns, if any.
    pub effort: Option<String>,
    /// What its agent starts with where nothing is chosen, as known.
    pub defaults: chasm_protocol::StartDefaults,
    /// The launch mode while a change to `approvals` needs a restart.
    pub run_approvals: Option<ApprovalMode>,
    /// Its first run hasn't started, so its harness can still change.
    pub blank: bool,
    /// Nothing was sent in it yet
    /// ([`chasm_protocol::SessionSummary::unprompted`]).
    pub unprompted: bool,
    /// The usage limit it waits out or that needs the user.
    pub limit: Option<Limit>,
    pub role: SessionRole,
    /// Whether chasmd can start each harness's agents in its profile.
    pub harnesses: Vec<HarnessRow>,
    /// When it runs with another profile's accounts than its project's:
    /// its profile's label, the project's name and the project's
    /// profile's label.
    pub other_account: Option<(String, String, String)>,
    /// The harness its project's last new session ran.
    pub last_harness: Option<Harness>,
    pub project: Option<ProjectId>,
    /// Its project's name, if registered.
    pub project_name: Option<String>,
    /// The user hid what new worktrees of its project lack.
    pub env_hint_hidden: bool,
    /// The worktree its cwd is in, the innermost, and its branch.
    pub worktree: Option<(WorktreeRef, Option<String>)>,
    /// What kind of place its cwd is, when its project and worktree are
    /// known or its worktree is being made.
    pub place: Option<Place>,
    pub cwd: String,
    /// Its project's worktrees, the main one first, then by branch.
    pub worktrees: Vec<ProjectWorktree>,
    /// The setup of the new worktree it was made in, while its prompts
    /// wait on it.
    pub setup: Option<Box<WorktreeOpRow>>,
    /// A run is starting where its last one ended.
    pub starting: bool,
    /// Its agent waits for room on the disk ([`chasm_protocol::DaemonRow::disk_full`]).
    pub disk_full: bool,
}

pub(super) fn sender_name(rows: &HashMap<Key, Row>, id: SessionId) -> Option<String> {
    let Row::Session(session) = rows.get(&Key::Session { id })? else {
        return None;
    };
    if let Some(title) = session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(title.to_owned());
    }
    let (worktree, _) = Facts::of(rows, id)?.worktree?;
    Some(
        Path::new(&worktree.path)
            .file_name()?
            .to_string_lossy()
            .into_owned(),
    )
}

/// The first step back through prompts asks for this session, then its
/// project's others but automations' runs, most recently active first. Their order can change
/// with every index update without changing anything the chat draws.
pub(super) fn recall_sessions(rows: &HashMap<Key, Row>, session: SessionId) -> Vec<SessionId> {
    let Some(Row::Session(s)) = rows.get(&Key::Session { id: session }) else {
        return vec![session];
    };
    let Some(project) = s.project.as_ref() else {
        return vec![session];
    };
    let mut others: Vec<_> = rows
        .values()
        .filter_map(|row| match row {
            Row::Session(o)
                if o.id != session
                    && o.project.as_ref() == Some(project)
                    && o.role != (SessionRole::AutomationRun {}) =>
            {
                Some((o.last_activity_ms, o.id))
            }
            _ => None,
        })
        .collect();
    others.sort_unstable_by(|a, b| b.cmp(a));
    std::iter::once(session)
        .chain(others.into_iter().map(|(_, id)| id))
        .collect()
}

impl super::ChatView {
    /// The setup of the worktree the session waits on, if it does.
    pub(super) fn setup_row(&self) -> Option<&WorktreeOpRow> {
        self.facts.as_ref()?.setup.as_deref()
    }
}

impl Facts {
    pub fn of(rows: &HashMap<Key, Row>, session: SessionId) -> Option<Self> {
        let Row::Session(s) = rows.get(&Key::Session { id: session })? else {
            return None;
        };
        let mut daemon = Vec::new();
        let mut profiles = Vec::new();
        let mut project = None;
        let mut worktree: Option<(WorktreeRef, Option<String>)> = None;
        let mut worktrees = Vec::new();
        let mut main = false;
        let mut setup = None;
        let mut disk_full = false;
        for row in rows.values() {
            match row {
                Row::WorktreeOp(op) if op.session == Some(session) => setup = Some(op.clone()),
                Row::Daemon(d) => {
                    // Its profile's, which can turn one off.
                    daemon = (d.profiles.iter())
                        .find(|p| p.id == s.profile)
                        .map_or_else(|| d.harnesses.clone(), |p| p.harnesses.clone());
                    profiles = d.profiles.clone();
                    disk_full = d.disk_full;
                }
                Row::Project(p) if Some(&p.id) == s.project.as_ref() => project = Some(p),
                Row::Worktree(w) if Some(&w.project) == s.project.as_ref() => {
                    let at = WorktreeRef {
                        project: w.project.clone(),
                        path: w.path.clone(),
                    };
                    if Path::new(&s.cwd).starts_with(&w.path)
                        && worktree
                            .as_ref()
                            .is_none_or(|(k, _)| k.path.len() < w.path.len())
                    {
                        main = w.main;
                        worktree = Some((at.clone(), w.branch.clone()));
                    }
                    worktrees.push(ProjectWorktree {
                        at,
                        branch: w.branch.clone(),
                        main: w.main,
                        pr: w.pr.as_ref().map(|p| p.number),
                    });
                }
                _ => {}
            }
        }
        let label = |id: &str| {
            (profiles.iter())
                .find(|p| p.id == id)
                .map_or_else(|| id.to_owned(), |p| p.label.clone())
        };
        let other_account = project
            .filter(|_| profiles.len() > 1 && !s.profile.is_empty())
            .and_then(|p| Some((p, p.profile.as_deref()?)))
            .filter(|(_, owner)| *owner != s.profile)
            .map(|(p, owner)| (label(&s.profile), p.display_name().to_owned(), label(owner)));
        worktrees.sort_by(|a, b| {
            (!a.main, &a.branch, &a.at.path).cmp(&(!b.main, &b.branch, &b.at.path))
        });
        let place = project.and_then(|p| match p.kind {
            ProjectKind::Folder => Some(Place::Folder),
            ProjectKind::Home => Some(Place::Home),
            ProjectKind::Git if main => Some(Place::Main),
            // Or the new one it waits on.
            ProjectKind::Git => (worktree.is_some() || setup.is_some()).then_some(Place::Worktree),
        });
        Some(Self {
            harness: s.harness,
            approvals: s.approvals,
            model: s.model.clone(),
            mode: s.mode,
            effort: s.effort.clone(),
            defaults: s.defaults.clone().unwrap_or_default(),
            run_approvals: s.run_approvals,
            blank: s.status == SessionStatus::New {},
            unprompted: s.unprompted,
            limit: Limit::of_summary(s),
            role: s.role,
            harnesses: daemon,
            other_account,
            last_harness: project.and_then(|p| p.last_harness),
            project: s.project.clone(),
            project_name: project.map(|p| p.display_name().to_owned()),
            env_hint_hidden: project.is_some_and(|p| p.env_hint_hidden),
            worktree,
            place,
            cwd: s.cwd.clone(),
            worktrees,
            setup,
            starting: crate::actions::prompts::starting(&s.status),
            disk_full,
        })
    }

    pub fn caps(&self) -> HarnessCaps {
        self.harness.caps()
    }

    pub fn availability(&self, harness: Harness) -> Availability {
        crate::harness::availability(&self.harnesses, harness)
    }

    /// Why its own harness can't run now, and the fix.
    pub fn unavailable(&self) -> Option<(String, String)> {
        crate::harness::unavailable(self.harness, &self.availability(self.harness))
    }
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{DaemonPhase, DaemonRow, HarnessRow};

    use super::*;
    use crate::sidebar::model::tests::{id, of, profile_row, project, session, worktree};

    #[test]
    fn project_activity_changes_recall_order_without_changing_the_chat() {
        let mut rows = HashMap::new();
        for (n, project) in [
            (1, Some("p")),
            (2, Some("p")),
            (3, Some("p")),
            (4, Some("q")),
            (5, None),
        ] {
            let row = session(n, "/acme", project, SessionStatus::Idle {});
            rows.insert(row.key(), row);
        }
        let before = Facts::of(&rows, id(1)).unwrap();
        assert_eq!(recall_sessions(&rows, id(1)), [id(1), id(3), id(2)]);
        let Some(Row::Session(other)) = rows.get_mut(&Key::Session { id: id(2) }) else {
            unreachable!()
        };
        other.last_activity_ms = 42;
        other.disposition = Some(chasm_protocol::Disposition::Archived { since_ms: 43 });
        assert_eq!(Facts::of(&rows, id(1)).unwrap(), before);
        assert_eq!(recall_sessions(&rows, id(1)), [id(1), id(2), id(3)]);
        assert_eq!(recall_sessions(&rows, id(5)), [id(5)]);
        assert_eq!(recall_sessions(&rows, id(6)), [id(6)]);
    }

    #[test]
    fn sender_names_distinguish_sessions_in_one_worktree() {
        let tree = worktree("p", "/acme", Some("main"), true);
        let mut rows = HashMap::from([(tree.key(), tree)]);
        for (n, title, expected) in [
            (1, Some("Review tests"), "Review tests"),
            (2, Some(" Fix login "), "Fix login"),
            (3, Some("  "), "acme"),
            (4, None, "acme"),
        ] {
            let Row::Session(mut s) = session(n, "/acme", Some("p"), SessionStatus::Idle {}) else {
                unreachable!()
            };
            let id = s.id;
            assert_eq!(sender_name(&rows, id), None);
            s.title = title.map(str::to_owned);
            rows.insert(Key::Session { id }, Row::Session(s));
            assert_eq!(sender_name(&rows, id).as_deref(), Some(expected));
        }
    }

    fn facts(rows: Vec<Row>, profiles: Vec<chasm_protocol::ProfileRow>) -> Facts {
        let mut rows: HashMap<Key, Row> = rows.into_iter().map(|r| (r.key(), r)).collect();
        let daemon = Row::Daemon(DaemonRow {
            profiles,
            phase: DaemonPhase::Ready {},
            harnesses: Vec::new(),
            usage: Vec::new(),
            plugin_problem: None,
            disk_full: false,
        });
        rows.insert(daemon.key(), daemon);
        let Some(Row::Session(s)) = rows.values().find(|r| matches!(r, Row::Session(_))) else {
            panic!("no session");
        };
        Facts::of(&rows, s.id).unwrap()
    }

    #[test]
    fn a_session_of_another_profile_than_its_project_says_so() {
        let rows = || {
            vec![
                of("work", project("p", "acme", "/a")),
                of("home", session(1, "/a", Some("p"), SessionStatus::Idle {})),
            ]
        };
        let two = vec![profile_row("home", "Home"), profile_row("work", "Work")];
        assert_eq!(
            facts(rows(), two.clone()).other_account,
            Some(("Home".into(), "acme".into(), "Work".into()))
        );
        // Its own project's, or with one profile, it's nothing to say.
        let mine = vec![
            of("home", project("p", "acme", "/a")),
            of("home", session(1, "/a", Some("p"), SessionStatus::Idle {})),
        ];
        assert_eq!(facts(mine, two).other_account, None);
        assert_eq!(
            facts(rows(), vec![profile_row("home", "Home")]).other_account,
            None
        );
    }

    #[test]
    fn a_session_s_harnesses_are_its_profile_s() {
        let mut work = profile_row("work", "Work");
        work.harnesses = vec![HarnessRow {
            harness: Harness::Claude,
            availability: Availability::Unavailable {
                reason: "turned off".into(),
            },
            sign_in: String::new(),
        }];
        let rows = || vec![of("work", session(1, "/a", None, SessionStatus::Idle {}))];
        let f = facts(rows(), vec![profile_row("home", "Home"), work.clone()]);
        assert!(f.unavailable().is_some());
        let rows = vec![of("home", session(1, "/a", None, SessionStatus::Idle {}))];
        let f = facts(rows, vec![profile_row("home", "Home"), work]);
        assert!(f.unavailable().is_none());
    }

    #[test]
    fn a_session_s_place_is_its_project_s_kind_and_worktree_s() {
        let place = |kind: ProjectKind, cwd: &str| {
            let Row::Project(mut p) = project("p", "acme", "/a") else {
                unreachable!()
            };
            p.kind = kind;
            let rows = vec![
                of("home", Row::Project(p)),
                of("home", worktree("p", "/a", Some("main"), true)),
                of("home", worktree("p", "/a/wt", Some("fix"), false)),
                of("home", session(1, cwd, Some("p"), SessionStatus::New {})),
            ];
            facts(rows, vec![profile_row("home", "Home")]).place
        };
        assert_eq!(place(ProjectKind::Git, "/a"), Some(Place::Main));
        assert_eq!(place(ProjectKind::Git, "/a/src"), Some(Place::Main));
        assert_eq!(place(ProjectKind::Git, "/a/wt/src"), Some(Place::Worktree));
        assert_eq!(place(ProjectKind::Folder, "/a"), Some(Place::Folder));
        assert_eq!(place(ProjectKind::Home, "/a"), Some(Place::Home));
        // Outside every worktree it reads, it's not known.
        assert_eq!(place(ProjectKind::Git, "/b"), None);
    }

    #[test]
    fn facts_use_custom_project_display_name() {
        let Row::Project(mut p) = project("p", "master", "/a") else {
            unreachable!()
        };
        p.renamed = Some("app".into());
        let rows = vec![
            of("work", Row::Project(p)),
            of("work", worktree("p", "/a", Some("master"), true)),
            of("home", session(1, "/a", Some("p"), SessionStatus::Idle {})),
        ];
        let f = facts(
            rows,
            vec![profile_row("home", "Home"), profile_row("work", "Work")],
        );
        assert_eq!(f.project_name.as_deref(), Some("app"));
        assert_eq!(
            f.other_account,
            Some(("Home".into(), "app".into(), "Work".into()))
        );
    }
}
