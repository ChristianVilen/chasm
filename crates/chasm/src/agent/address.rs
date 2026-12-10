//! How `chasm agent` names sessions.
//!
//! An agent that isn't settled and whose directory is in a registered
//! worktree is addressed by that worktree's directory name, its handle:
//! `agent-cli` names the worktree's only such agent, and `agent-cli/1`,
//! `agent-cli/2` its agents in creation order when it has several. A
//! handle two projects share takes the project's name first,
//! `chasm:agent-cli`. Every session, settled or not, is also named by its
//! ID or a prefix of it that no other session's ID starts with. Nothing
//! is guessed: an address that names no session or several is an error
//! listing the candidates.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::Path;

use chasm_model::SessionId;
use chasm_protocol::{Disposition, ProjectId, Row, SessionSummary, WorktreeRef};

/// The fewest characters of an ID prefix taken as an address.
const MIN_PREFIX: usize = 4;
/// The fewest characters of an ID prefix `list` prints.
const SHOWN_PREFIX: usize = 8;

/// A session with how `chasm agent` names it.
#[derive(Clone, Debug)]
pub struct Agent {
    pub summary: SessionSummary,
    /// Its project's name, if registered.
    pub project: Option<String>,
    /// The innermost registered worktree holding its directory.
    pub worktree: Option<WorktreeRef>,
    /// The shortest address naming it alone.
    pub address: String,
}

impl Agent {
    pub fn id(&self) -> SessionId {
        self.summary.id
    }

    pub fn settled(&self) -> bool {
        matches!(self.summary.disposition, Some(Disposition::Settled { .. }))
    }

    /// The worktree's directory name, which addresses it.
    pub fn handle(&self) -> Option<&str> {
        self.worktree.as_ref().and_then(|w| handle(&w.path))
    }
}

/// Every session the `Index` lists, addressed.
#[derive(Clone, Debug, Default)]
pub struct Agents {
    pub agents: Vec<Agent>,
    /// Each project's name.
    pub projects: HashMap<ProjectId, String>,
    /// Every registered worktree.
    pub worktrees: Vec<WorktreeRef>,
}

/// An address that names no session, or several.
#[derive(Debug, PartialEq, Eq)]
pub struct Unresolved {
    pub input: String,
    pub ambiguous: bool,
    /// What it could have meant: each candidate's address and title.
    pub candidates: Vec<(String, String)>,
}

impl fmt::Display for Unresolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.ambiguous {
            true => write!(f, "{:?} names several agents; use one of:", self.input)?,
            false if self.candidates.is_empty() => {
                return write!(f, "no agent {:?}, and no agents are running", self.input);
            }
            false => write!(f, "no agent {:?}; agents:", self.input)?,
        }
        for (address, title) in &self.candidates {
            write!(f, "\n  {address}")?;
            if !title.is_empty() {
                write!(f, "  {title}")?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for Unresolved {}

/// The last component of a worktree's path.
pub fn handle(path: &str) -> Option<&str> {
    Path::new(path).file_name().and_then(|n| n.to_str())
}

impl Agents {
    pub fn of(rows: &[Row]) -> Self {
        let mut projects = HashMap::new();
        let mut folders = HashSet::new();
        let mut worktrees = Vec::new();
        let mut sessions = Vec::new();
        for row in rows {
            match row {
                Row::Project(p) => {
                    projects.insert(p.id.clone(), p.name.clone());
                    if p.kind.is_folder() {
                        folders.insert(p.id.clone());
                    }
                }
                Row::Worktree(w) => worktrees.push(WorktreeRef {
                    project: w.project.clone(),
                    path: w.path.clone(),
                }),
                Row::Session(s) => sessions.push(s.clone()),
                _ => {}
            }
        }
        sessions.sort_by_key(|s| (s.created_ms, s.id));
        let mut agents: Vec<Agent> = sessions
            .into_iter()
            .map(|summary| Agent {
                project: summary
                    .project
                    .as_ref()
                    .and_then(|p| projects.get(p))
                    .cloned(),
                worktree: owner(&worktrees, &folders, &summary),
                summary,
                address: String::new(),
            })
            .collect();
        let addresses = addresses(&agents, &projects);
        let named: Vec<String> = agents
            .iter()
            .map(|agent| match addresses.get(&agent.id()) {
                Some(address) => address.clone(),
                None => shortest_prefix(&agents, agent.id()),
            })
            .collect();
        for (agent, address) in agents.iter_mut().zip(named) {
            agent.address = address;
        }
        Self {
            agents,
            projects,
            worktrees,
        }
    }

    /// How `session` is named: its agent's address, else its ID.
    pub fn name(&self, session: SessionId) -> String {
        self.agents
            .iter()
            .find(|a| a.id() == session)
            .map_or_else(|| session.to_string(), |a| a.address.clone())
    }

    /// The session `input` names.
    pub fn resolve(&self, input: &str) -> Result<&Agent, Unresolved> {
        let by_address = self.by_address(input);
        if !by_address.is_empty() {
            return match by_address.as_slice() {
                [one] => Ok(one),
                many => Err(self.unresolved(input, true, many)),
            };
        }
        let prefix = input.to_ascii_uppercase();
        let by_id: Vec<&Agent> = match prefix.len() >= MIN_PREFIX {
            true => self
                .agents
                .iter()
                .filter(|a| a.id().to_string().starts_with(&prefix))
                .collect(),
            false => Vec::new(),
        };
        match by_id.as_slice() {
            [one] => Ok(one),
            [] => {
                let live: Vec<&Agent> = self.agents.iter().filter(|a| !a.settled()).collect();
                Err(self.unresolved(input, false, &live))
            }
            many => Err(self.unresolved(input, true, many)),
        }
    }

    /// The agents, not settled, that `input` names as a handle: every
    /// agent of the worktree unless it picks one by number.
    fn by_address(&self, input: &str) -> Vec<&Agent> {
        let (project, rest) = match input.split_once(':') {
            Some((project, rest)) => (Some(project), rest),
            None => (None, input),
        };
        let (name, n) = match rest.rsplit_once('/') {
            Some((name, n)) => match n.parse::<usize>() {
                Ok(n) if n > 0 => (name, Some(n)),
                _ => return Vec::new(),
            },
            None => (rest, None),
        };
        let mut groups: BTreeMap<(ProjectId, String), Vec<&Agent>> = BTreeMap::new();
        for agent in self.agents.iter().filter(|a| !a.settled()) {
            let Some(worktree) = &agent.worktree else {
                continue;
            };
            if agent.handle() != Some(name)
                || project.is_some_and(|p| agent.project.as_deref() != Some(p))
            {
                continue;
            }
            groups
                .entry((worktree.project.clone(), worktree.path.clone()))
                .or_default()
                .push(agent);
        }
        match n {
            // Several worktrees by that name: each of their agents.
            None => groups.into_values().flatten().collect(),
            Some(n) => groups
                .into_values()
                .filter_map(|agents| agents.get(n - 1).copied())
                .collect(),
        }
    }

    fn unresolved(&self, input: &str, ambiguous: bool, agents: &[&Agent]) -> Unresolved {
        Unresolved {
            input: input.to_owned(),
            ambiguous,
            candidates: agents
                .iter()
                .map(|a| {
                    (
                        a.address.clone(),
                        a.summary.title.clone().unwrap_or_default(),
                    )
                })
                .collect(),
        }
    }

    /// The worktree `input` names by its handle, `project:handle`, or its
    /// path.
    pub fn worktree(&self, input: &str) -> Result<&WorktreeRef, String> {
        let (project, name) = match input.split_once(':') {
            Some((project, name)) => (Some(project), name),
            None => (None, input),
        };
        let found: Vec<&WorktreeRef> = self
            .worktrees
            .iter()
            .filter(|w| {
                (w.path == input || handle(&w.path) == Some(name))
                    && project.is_none_or(|p| {
                        self.projects.get(&w.project).map(String::as_str) == Some(p)
                    })
            })
            .collect();
        match found.as_slice() {
            [one] => Ok(one),
            [] => Err(format!("no worktree {input:?}")),
            many => {
                let mut message = format!("{input:?} names several worktrees; use one of:");
                for w in many {
                    let project = self.projects.get(&w.project).map_or("?", String::as_str);
                    message += &format!("\n  {project}:{}", handle(&w.path).unwrap_or(&w.path));
                }
                Err(message)
            }
        }
    }
}

/// The innermost worktree holding the session's directory, of its project
/// if it has one.
/// The innermost of `worktrees` holding `s`'s directory: a folder
/// project's, of `folders`, only its own folder.
fn owner(
    worktrees: &[WorktreeRef],
    folders: &HashSet<ProjectId>,
    s: &SessionSummary,
) -> Option<WorktreeRef> {
    worktrees
        .iter()
        .filter(|w| s.project.as_ref().is_none_or(|p| *p == w.project))
        .filter(|w| match folders.contains(&w.project) {
            true => Path::new(&s.cwd) == Path::new(&w.path),
            false => Path::new(&s.cwd).starts_with(&w.path),
        })
        .max_by_key(|w| w.path.len())
        .cloned()
}

/// The handle address of each agent that has one: not settled, in a
/// worktree, and in the only worktree of its project with that handle.
fn addresses(
    agents: &[Agent],
    projects: &HashMap<ProjectId, String>,
) -> HashMap<SessionId, String> {
    // Each worktree's agents, in creation order (`agents` is sorted).
    let mut groups: BTreeMap<(ProjectId, String), Vec<&Agent>> = BTreeMap::new();
    for agent in agents.iter().filter(|a| !a.settled()) {
        if let Some(w) = &agent.worktree {
            groups
                .entry((w.project.clone(), w.path.clone()))
                .or_default()
                .push(agent);
        }
    }
    // How many of those worktrees each handle names, overall and per
    // project.
    let mut by_handle: HashMap<&str, usize> = HashMap::new();
    let mut by_project_handle: HashMap<(&ProjectId, &str), usize> = HashMap::new();
    for (project, path) in groups.keys() {
        let Some(h) = handle(path) else { continue };
        *by_handle.entry(h).or_default() += 1;
        *by_project_handle.entry((project, h)).or_default() += 1;
    }
    let mut out = HashMap::new();
    for ((project, path), members) in &groups {
        let Some(h) = handle(path) else { continue };
        let base = match (by_handle[h], by_project_handle[&(project, h)]) {
            (1, _) => h.to_owned(),
            (_, 1) => match projects.get(project) {
                Some(name) if !name.contains(':') => format!("{name}:{h}"),
                _ => continue,
            },
            // Two worktrees of one project by one name: by ID only.
            _ => continue,
        };
        for (i, agent) in members.iter().enumerate() {
            let address = match members.len() {
                1 => base.clone(),
                _ => format!("{base}/{}", i + 1),
            };
            out.insert(agent.id(), address);
        }
    }
    out
}

/// The shortest prefix of `id`, at least [`SHOWN_PREFIX`] characters, that
/// no other session's ID starts with.
fn shortest_prefix(agents: &[Agent], id: SessionId) -> String {
    let id = id.to_string();
    let shared = agents
        .iter()
        .map(|a| a.id().to_string())
        .filter(|other| *other != id)
        .map(|other| {
            id.chars()
                .zip(other.chars())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()
        .unwrap_or(0);
    id[..(shared + 1).max(SHOWN_PREFIX).min(id.len())].to_owned()
}

#[cfg(test)]
mod tests {
    use chasm_model::Harness;
    use chasm_protocol::{ProjectRow, SessionStatus, WorktreeRow};

    use super::*;

    fn project(id: &str, name: &str) -> Row {
        Row::Project(ProjectRow {
            id: ProjectId(id.into()),
            name: name.into(),
            root: format!("/code/{name}"),
            kind: Default::default(),
            common_git_dir: Some(format!("/code/{name}/.git")),
            last_harness: None,
            profile: None,
        })
    }

    fn worktree(project: &str, path: &str) -> Row {
        Row::Worktree(WorktreeRow {
            project: ProjectId(project.into()),
            path: path.into(),
            branch: None,
            head: None,
            main: false,
            base: None,
            locked: false,
            prunable: false,
            diff: None,
            uncommitted: None,
            commits: 0,
            pr: None,
        })
    }

    fn session(id: &str, project: &str, cwd: &str, created_ms: i64) -> SessionSummary {
        SessionSummary {
            parent: None,
            side_chat_of: None,
            id: id.parse().unwrap(),
            harness: Harness::Claude,
            approvals: Default::default(),
            model: None,
            mode: None,
            effort: None,
            defaults: None,
            run_approvals: None,
            cwd: cwd.into(),
            project: Some(ProjectId(project.into())),
            worktree: None,
            profile: String::new(),
            title: Some(format!("title of {id}")),
            status: SessionStatus::Idle {},
            clock: None,
            effective_attention: None,
            unseen: false,
            completed: false,
            disposition: None,
            stop: None,
            draft_preview: None,
            queued: 0,
            background: None,
            open_request: None,
            created_ms,
            last_activity_ms: created_ms,
        }
    }

    const A: &str = "01JEB6R2A1B2C3D4E5F6G7H8J0";
    const B: &str = "01JEB6R2A1B2C3D4E5F6G7H8J1";
    const C: &str = "01JEB6S000000000000000000C";
    const D: &str = "01JEB7T000000000000000000D";
    const E: &str = "01JEB8V000000000000000000E";

    fn agents() -> Agents {
        let settled = SessionSummary {
            disposition: Some(Disposition::Settled { since_ms: 9 }),
            ..session(E, "p1", "/code/chasm__worktrees/agent-cli", 0)
        };
        let rows = vec![
            project("p1", "chasm"),
            project("p2", "aven"),
            worktree("p1", "/code/chasm"),
            worktree("p1", "/code/chasm__worktrees/agent-cli"),
            worktree("p1", "/code/chasm__worktrees/fix"),
            worktree("p2", "/code/aven"),
            worktree("p2", "/code/aven__worktrees/fix"),
            // Created second, numbered second.
            Row::Session(session(
                B,
                "p1",
                "/code/chasm__worktrees/agent-cli/crates",
                2,
            )),
            Row::Session(session(A, "p1", "/code/chasm__worktrees/agent-cli", 1)),
            Row::Session(session(C, "p1", "/code/chasm__worktrees/fix", 3)),
            Row::Session(session(D, "p2", "/code/aven__worktrees/fix", 4)),
            Row::Session(settled),
        ];
        Agents::of(&rows)
    }

    fn address(agents: &Agents, id: &str) -> String {
        let id: SessionId = id.parse().unwrap();
        agents
            .agents
            .iter()
            .find(|a| a.id() == id)
            .unwrap()
            .address
            .clone()
    }

    fn resolved(agents: &Agents, input: &str) -> String {
        agents.resolve(input).unwrap().id().to_string()
    }

    #[test]
    fn addresses_are_the_shortest_unique_names() {
        let agents = agents();
        assert_eq!(address(&agents, A), "agent-cli/1");
        assert_eq!(address(&agents, B), "agent-cli/2");
        assert_eq!(address(&agents, C), "chasm:fix");
        assert_eq!(address(&agents, D), "aven:fix");
        // Settled: by ID prefix only.
        assert_eq!(address(&agents, E), "01JEB8V0");
    }

    #[test]
    fn resolves_handles_numbers_projects_and_id_prefixes() {
        let agents = agents();
        assert_eq!(resolved(&agents, "agent-cli/2"), B);
        assert_eq!(resolved(&agents, "chasm:agent-cli/1"), A);
        assert_eq!(resolved(&agents, "aven:fix"), D);
        assert_eq!(resolved(&agents, A), A);
        assert_eq!(resolved(&agents, "01jeb7"), D);
        // A settled session, by its ID.
        assert_eq!(resolved(&agents, "01JEB8V"), E);
        // An only agent goes by its bare handle.
        let one = Agents::of(&[
            project("p1", "chasm"),
            worktree("p1", "/code/chasm__worktrees/agent-cli"),
            Row::Session(session(A, "p1", "/code/chasm__worktrees/agent-cli", 1)),
        ]);
        assert_eq!(address(&one, A), "agent-cli");
        assert_eq!(resolved(&one, "agent-cli"), A);
    }

    #[test]
    fn ambiguous_and_unknown_addresses_list_candidates() {
        let agents = agents();
        let both = agents.resolve("agent-cli").unwrap_err();
        assert!(both.ambiguous);
        assert_eq!(
            both.candidates
                .iter()
                .map(|c| c.0.as_str())
                .collect::<Vec<_>>(),
            ["agent-cli/1", "agent-cli/2"]
        );
        let fix = agents.resolve("fix").unwrap_err();
        assert!(fix.ambiguous);
        assert_eq!(fix.candidates.len(), 2);
        // A prefix of several IDs.
        assert!(agents.resolve("01JEB6R2").unwrap_err().ambiguous);
        let unknown = agents.resolve("nope").unwrap_err();
        assert!(!unknown.ambiguous);
        // The live agents, not the settled one.
        assert_eq!(unknown.candidates.len(), 4);
        assert!(unknown.to_string().contains("agent-cli/1"));
        // Too short to be taken as an ID prefix.
        assert!(agents.resolve("01J").is_err());
        assert!(agents.resolve("agent-cli/3").is_err());
    }
}
