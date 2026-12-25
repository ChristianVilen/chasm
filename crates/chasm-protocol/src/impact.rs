//! What removing a worktree loses and stops, counted once for every client.

use crate::{SessionId, WorktreeAgentState, WorktreeInspection};

/// Names of ignored files and directories that a build or an install
/// makes again, so losing them isn't worth a mention. chasmd leaves those
/// the user's `worktree.cleanup.disposable` names out of the inspection.
const REGENERABLE: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    "coverage",
    "tmp",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".parcel-cache",
    ".cache",
    ".gradle",
    ".venv",
    "venv",
    ".direnv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".DS_Store",
];

/// An agent that removing the worktree interrupts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentImpact {
    pub session: SessionId,
    pub state: WorktreeAgentState,
    /// Queued prompts that removing it drops.
    pub dropped_prompts: u32,
    /// Background tasks it started that stop with it.
    pub tasks: Vec<String>,
}

impl AgentImpact {
    /// Whether the agent itself is interrupted: mid-turn, waiting for the
    /// user, or holding prompts that are dropped.
    pub fn interrupted(&self) -> bool {
        self.state != (WorktreeAgentState::Idle {}) || self.dropped_prompts > 0
    }
}

/// Ignored files a snapshot doesn't keep and a build doesn't remake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotableIgnored {
    /// One of them: an `.env` file if there is one.
    pub example: String,
    pub count: usize,
}

/// What removing a worktree, and with `delete_branch` its branch, loses and
/// stops. Read-only: derived from the inspection, never stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovalImpact {
    /// Agents that something happens to: mid-turn, waiting, holding queued
    /// prompts, or with tasks.
    pub agents: Vec<AgentImpact>,
    /// Agents with nothing running, archived without interruption.
    pub archived: Vec<SessionId>,
    /// Per terminal that runs something besides its shell, what it runs.
    pub terminals: Vec<Vec<String>>,
    /// Tracked paths with changes.
    pub changed: usize,
    pub untracked: usize,
    /// Files with changes a rebase set aside, which the snapshot lacks.
    pub set_aside: usize,
    /// Commits only this worktree keeps that the removal loses.
    pub commits_lost: u64,
    pub ignored: Option<NotableIgnored>,
}

impl RemovalImpact {
    /// Whether work exists only in the worktree, so that at most a snapshot
    /// is left to find it by. Ignored files don't count: see
    /// [`ignored`](Self::ignored).
    pub fn risky(&self) -> bool {
        self.changed > 0 || self.untracked > 0 || self.set_aside > 0 || self.commits_lost > 0
    }

    /// Whether a non-interactive removal needs the user's say-so: work only
    /// here, files a snapshot doesn't keep, or anything it stops.
    pub fn needs_confirmation(&self) -> bool {
        self.risky() || self.ignored.is_some() || self.stops() > 0
    }

    /// Queued prompts dropped across all agents.
    pub fn dropped_prompts(&self) -> u32 {
        self.agents.iter().map(|a| a.dropped_prompts).sum()
    }

    /// How many things the removal stops: each interrupted agent, each of
    /// its tasks, and each terminal running a command. An agent with
    /// queued prompts is one stop, not two.
    pub fn stops(&self) -> usize {
        let agents: usize = self
            .agents
            .iter()
            .map(|a| usize::from(a.interrupted()) + a.tasks.len())
            .sum();
        agents + self.terminals.len()
    }
}

impl WorktreeInspection {
    /// What removing it loses and stops.
    pub fn impact(&self, delete_branch: bool) -> RemovalImpact {
        let mut agents = Vec::new();
        let mut archived = Vec::new();
        for a in &self.agents {
            let impact = AgentImpact {
                session: a.session,
                state: a.state,
                dropped_prompts: a.queued,
                tasks: a.tasks.clone(),
            };
            if impact.interrupted() || !impact.tasks.is_empty() {
                agents.push(impact);
            } else {
                archived.push(a.session);
            }
        }
        RemovalImpact {
            agents,
            archived,
            terminals: (self.terminals.iter())
                .filter(|t| !t.running.is_empty())
                .map(|t| t.running.clone())
                .collect(),
            changed: self.changed.len(),
            untracked: self.untracked.len(),
            set_aside: self.set_aside.len(),
            commits_lost: self.commits_lost(delete_branch),
            ignored: notable_ignored(&self.ignored),
        }
    }
}

/// The ignored paths worth a mention: what isn't build output, a cache or
/// installed packages. An `.env` file is the example when there is one.
pub fn notable_ignored(ignored: &[String]) -> Option<NotableIgnored> {
    let name = |path: &str| {
        let path = path.trim_end_matches('/');
        path.rsplit('/').next().unwrap_or(path).to_owned()
    };
    let notable: Vec<&String> = ignored
        .iter()
        .filter(|path| {
            let name = name(path);
            !REGENERABLE.contains(&name.as_str())
                && ![".pyc", ".log", ".tsbuildinfo"]
                    .iter()
                    .any(|ext| name.ends_with(ext))
        })
        .collect();
    let example = (notable.iter())
        .find(|path| name(path).starts_with(".env"))
        .or(notable.first())?;
    Some(NotableIgnored {
        example: (*example).clone(),
        count: notable.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn inspection(extra: Value) -> WorktreeInspection {
        let mut v = json!({
            "path": "/w",
            "branch": "polish",
            "unpushed_count": 0,
            "upstream": {"None": {}},
            "token": "t",
        });
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    fn agent(state: &str, queued: u32, tasks: &[&str]) -> Value {
        json!({
            "session": "00000000000000000000000001",
            "state": {state: {}},
            "tasks": tasks,
            "queued": queued,
        })
    }

    #[test]
    fn commits_only_its_branch_keeps_are_at_risk_only_when_it_is_deleted() {
        let kept = inspection(json!({"unpushed_count": 3}));
        assert!(!kept.impact(false).risky(), "the branch keeps them");
        assert!(kept.impact(true).risky());
        assert_eq!(kept.impact(true).commits_lost, 3);
        let detached = inspection(json!({"branch": null, "unpushed_count": 1}));
        assert!(detached.impact(false).risky(), "no branch keeps them");
        assert!(!inspection(json!({})).impact(true).risky());
    }

    #[test]
    fn ignored_files_are_no_risk_and_only_the_irreplaceable_are_noted() {
        let i = inspection(json!({
            "ignored": ["dev/local/", "node_modules/", ".env.local", "a.log"],
        }));
        let impact = i.impact(false);
        assert!(!impact.risky());
        assert!(impact.needs_confirmation(), "a .env file isn't snapshotted");
        assert_eq!(
            impact.ignored,
            Some(NotableIgnored {
                example: ".env.local".into(),
                count: 2
            })
        );
        let builds = inspection(json!({"ignored": ["target/", "a/node_modules/"]}));
        assert_eq!(builds.impact(false).ignored, None);
        assert!(!builds.impact(false).needs_confirmation());
    }

    #[test]
    fn changes_still_set_aside_are_at_risk() {
        let i = inspection(json!({"set_aside": ["a.rs", "b.rs"]}));
        let impact = i.impact(false);
        assert!(impact.risky() && impact.needs_confirmation());
        assert_eq!(impact.set_aside, 2);
    }

    #[test]
    fn an_agent_with_queued_prompts_is_one_stop() {
        let i = inspection(json!({
            "agents": [
                agent("Working", 2, &[]),
                agent("Idle", 1, &[]),
                agent("Idle", 0, &["cargo watch"]),
                agent("Idle", 0, &[]),
            ],
            "terminals": [
                {"terminal": "00000000000000000000000002", "running": ["vite"]},
                {"terminal": "00000000000000000000000003"},
            ],
        }));
        let impact = i.impact(false);
        // working+queue, idle+queue, the task, and the terminal's command.
        assert_eq!(impact.stops(), 4);
        assert_eq!(impact.dropped_prompts(), 3);
        assert_eq!(impact.agents.len(), 3);
        assert_eq!(impact.archived.len(), 1);
        assert_eq!(impact.terminals, vec![vec!["vite".to_owned()]]);
    }
}
