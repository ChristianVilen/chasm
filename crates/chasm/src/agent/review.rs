//! The review `chasm agent remove` shows before removing a worktree.

use super::address::Agents;

/// Paths of each kind `remove` lists before summing up the rest.
const PATHS_SHOWN: usize = 6;

/// What the removal loses and stops, as the remove sheet shows it.
pub(super) struct Review {
    pub(super) text: String,
    /// Work exists only in the worktree.
    pub(super) risky: bool,
    /// What it stops: agents mid-turn or waiting, their tasks, commands in
    /// terminals.
    pub(super) running: usize,
    /// Processes chasm didn't start work there.
    pub(super) outside: bool,
}

pub(super) fn review(
    agents: &Agents,
    i: &chasm_protocol::WorktreeInspection,
    delete_branch: bool,
) -> Review {
    use std::fmt::Write as _;
    let commits = i.commits_lost(delete_branch);
    let mut text = String::new();
    let mut parts = Vec::new();
    if !i.changed.is_empty() {
        parts.push(format!("{} uncommitted", i.changed.len()));
    }
    if !i.untracked.is_empty() {
        parts.push(format!("{} untracked", i.untracked.len()));
    }
    if !i.ignored.is_empty() {
        parts.push(plural(i.ignored.len(), "ignored file", "ignored files"));
    }
    if commits > 0 {
        parts.push(plural(
            commits as usize,
            "unpushed commit",
            "unpushed commits",
        ));
    }
    let risky = !parts.is_empty();
    if !i.conflicted.is_empty() {
        let _ = writeln!(
            text,
            "merge conflicts, which a snapshot can't keep; resolve them to remove it: {}",
            i.conflicted.join(", ")
        );
    }
    if !i.submodules.is_empty() {
        let _ = writeln!(
            text,
            "{}",
            chasm_worktree::remove::submodules_unkept(&i.submodules)
        );
    }
    match risky {
        false if !i.conflicted.is_empty() || !i.submodules.is_empty() => {}
        false => {
            let _ = writeln!(
                text,
                "nothing to lose: no local changes, and {}",
                i.commits_kept()
            );
        }
        true => {
            let _ = writeln!(text, "only here: {}", parts.join(" · "));
            if let Some(published) = i.commits_published() {
                let _ = writeln!(text, "  ↑ {published}");
            }
        }
    }
    if let Some(merge) = i.merge.as_ref().filter(|m| m.merged_differs())
        && let Some(pr) = &merge.pr
    {
        let _ = writeln!(text, "HEAD differs from merged PR #{}", pr.number);
    }
    for (paths, key, what) in [
        (&i.changed, "M", "uncommitted"),
        (&i.untracked, "?", "untracked"),
        (&i.ignored, "!", "ignored, not kept by the snapshot"),
    ] {
        for path in paths.iter().take(PATHS_SHOWN) {
            let _ = writeln!(text, "  {key} {path}  ({what})");
        }
        if paths.len() > PATHS_SHOWN {
            let _ = writeln!(text, "  {key} and {} more", paths.len() - PATHS_SHOWN);
        }
    }
    if commits > 0 {
        let _ = writeln!(
            text,
            "  ↑ {} {}",
            plural(commits as usize, "commit", "commits"),
            commits_where(i)
        );
        for c in &i.unpushed {
            let _ = writeln!(
                text,
                "    {} {}",
                c.oid.chars().take(7).collect::<String>(),
                c.subject
            );
        }
    }
    let mut running = Vec::new();
    for a in &i.agents {
        let name = agents.name(a.session);
        match a.state {
            chasm_protocol::WorktreeAgentState::Working {} => {
                running.push(format!("{name} (agent, mid-turn)"))
            }
            chasm_protocol::WorktreeAgentState::Waiting {} => {
                running.push(format!("{name} (agent, waiting for you)"))
            }
            chasm_protocol::WorktreeAgentState::Idle {} => {}
        }
        if a.queued > 0 {
            let queued = plural(a.queued as usize, "queued prompt", "queued prompts");
            running.push(format!("{name} ({queued}, dropped)"));
        }
        for task in &a.tasks {
            running.push(format!("{task} (started by an agent)"));
        }
    }
    for t in &i.terminals {
        if !t.running.is_empty() {
            running.push(format!("{} (in a shell)", t.running.join(", ")));
        }
    }
    if !running.is_empty() {
        let _ = writeln!(text, "stops: {}", running.join("; "));
    }
    let idle: Vec<String> = i
        .agents
        .iter()
        .filter(|a| {
            a.state == chasm_protocol::WorktreeAgentState::Idle {}
                && a.tasks.is_empty()
                && a.queued == 0
        })
        .map(|a| agents.name(a.session))
        .collect();
    if !idle.is_empty() {
        let _ = writeln!(text, "settles: {}", idle.join(", "));
    }
    if !i.processes.is_empty() {
        let _ = writeln!(
            text,
            "processes chasm didn't start, which removing it leaves running:"
        );
        for p in &i.processes {
            let children = match p.children {
                0 => String::new(),
                n => format!(" +{}", plural(n as usize, "child", "children")),
            };
            let _ = writeln!(text, "  {} {}{children}  ({})", p.pid, p.name, p.cwd);
        }
    }
    if i.processes_incomplete {
        text.push_str("some processes couldn't be read\n");
    }
    Review {
        text,
        risky,
        running: running.len(),
        outside: !i.processes.is_empty(),
    }
}

/// Where the commits only a worktree keeps are: on its branch alone, or
/// on no branch.
fn commits_where(i: &chasm_protocol::WorktreeInspection) -> String {
    match &i.branch {
        Some(branch) => format!("only on {branch}, on no remote"),
        None => "on no branch or remote".to_owned(),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
