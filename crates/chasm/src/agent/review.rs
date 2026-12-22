//! The review `chasm agent remove` shows before removing a worktree.

use super::address::Agents;

/// Paths of each kind `remove` lists before summing up the rest.
const PATHS_SHOWN: usize = 6;

/// What the removal loses and stops, as the remove sheet shows it.
pub(super) struct Review {
    pub(super) text: String,
    /// Removing it needs `-f`: work only here, files a snapshot doesn't
    /// keep, or something it stops.
    pub(super) confirm: bool,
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
    let impact = i.impact(delete_branch);
    let commits = impact.commits_lost;
    let mut text = String::new();
    let mut parts = Vec::new();
    if !i.changed.is_empty() {
        parts.push(format!("{} uncommitted", i.changed.len()));
    }
    if !i.untracked.is_empty() {
        parts.push(format!("{} untracked", i.untracked.len()));
    }
    if !i.set_aside.is_empty() {
        parts.push(format!("{} set aside by a rebase", i.set_aside.len()));
    }
    if commits > 0 {
        parts.push(plural(
            commits as usize,
            "unpushed commit",
            "unpushed commits",
        ));
    }
    let risky = impact.risky();
    if !i.conflicted.is_empty() {
        let _ = writeln!(
            text,
            "merge conflicts, which a snapshot can't keep; resolve them to remove it: {}",
            i.conflicted.join(", ")
        );
    }
    if !i.submodules.is_empty() || !i.nested.is_empty() {
        let _ = writeln!(
            text,
            "{}",
            chasm_worktree::remove::unkept(&i.submodules, &i.nested).join("; ")
        );
    }
    match risky {
        false if !i.conflicted.is_empty() || !i.submodules.is_empty() || !i.nested.is_empty() => {}
        false => {
            let lead = match impact.ignored {
                Some(_) => "no local changes",
                None => "nothing to lose: no local changes",
            };
            let _ = writeln!(text, "{lead}, and {}", i.commits_kept());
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
        (&i.set_aside, "~", "set aside by a rebase"),
    ] {
        for path in paths.iter().take(PATHS_SHOWN) {
            let _ = writeln!(text, "  {key} {path}  ({what})");
        }
        if paths.len() > PATHS_SHOWN {
            let _ = writeln!(text, "  {key} and {} more", paths.len() - PATHS_SHOWN);
        }
    }
    if !i.set_aside.is_empty() {
        text.push_str(
            "  what a rebase set aside isn't in the snapshot: it stays in the repository \
             with nothing pointing to it; put it back first, in the app's Changes panel\n",
        );
    }
    if let Some(ignored) = &impact.ignored {
        let _ = writeln!(
            text,
            "  ! {}  (ignored, not kept by the snapshot{})",
            ignored.example,
            match ignored.count {
                1 => String::new(),
                n => format!("; and {} more", n - 1),
            }
        );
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
    for a in &impact.agents {
        let name = agents.name(a.session);
        if a.interrupted() {
            let mut what = match a.state {
                chasm_protocol::WorktreeAgentState::Working {} => {
                    vec!["agent, mid-turn".to_owned()]
                }
                chasm_protocol::WorktreeAgentState::Waiting {} => {
                    vec!["agent, waiting for you".to_owned()]
                }
                chasm_protocol::WorktreeAgentState::Idle {} => vec!["agent".to_owned()],
            };
            if a.dropped_prompts > 0 {
                let queued = plural(
                    a.dropped_prompts as usize,
                    "queued prompt",
                    "queued prompts",
                );
                what.push(format!("{queued} dropped"));
            }
            running.push(format!("{name} ({})", what.join(", ")));
        }
        for task in &a.tasks {
            running.push(format!("{task} (started by an agent)"));
        }
    }
    for t in &impact.terminals {
        running.push(format!("{} (in a shell)", t.join(", ")));
    }
    if !running.is_empty() {
        let _ = writeln!(text, "stops: {}", running.join("; "));
    }
    let idle: Vec<String> = impact.archived.iter().map(|s| agents.name(*s)).collect();
    if !idle.is_empty() {
        let _ = writeln!(text, "archives: {}", idle.join(", "));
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
        confirm: impact.needs_confirmation(),
        running: impact.stops(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn inspection(extra: serde_json::Value) -> chasm_protocol::WorktreeInspection {
        let mut v = serde_json::json!({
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

    #[test]
    fn a_working_agent_and_its_queue_are_one_stop() {
        let i = inspection(serde_json::json!({
            "agents": [{
                "session": "00000000000000000000000001",
                "state": {"Working": {}},
                "queued": 2,
            }],
        }));
        let found = review(&Agents::of(&[]), &i, false);
        assert_eq!(found.running, 1);
        assert!(
            found.text.contains("2 queued prompts dropped"),
            "{}",
            found.text
        );
        assert_eq!(found.text.matches("stops:").count(), 1);
    }

    #[test]
    fn changes_still_set_aside_need_force() {
        let i = inspection(serde_json::json!({"set_aside": ["src/a.rs"]}));
        let found = review(&Agents::of(&[]), &i, false);
        assert!(found.confirm);
        for said in [
            "only here: 1 set aside by a rebase",
            "~ src/a.rs",
            "isn't in the snapshot",
        ] {
            assert!(found.text.contains(said), "{}", found.text);
        }
    }

    #[test]
    fn ignored_files_alone_are_not_risky() {
        let i = inspection(serde_json::json!({"ignored": [".env.local", "target/"]}));
        let found = review(&Agents::of(&[]), &i, false);
        assert!(!found.text.contains("only here:"), "{}", found.text);
        assert!(found.confirm, "an .env file needs -f");
        assert!(found.text.contains(".env.local"), "{}", found.text);
        assert!(!found.text.contains("nothing to lose"), "{}", found.text);
        assert!(!found.text.contains("target/"));
    }
}
