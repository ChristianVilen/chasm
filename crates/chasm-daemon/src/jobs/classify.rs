//! Grouping a process table into jobs, and naming them. No system calls:
//! the table and the sessions of its processes come from the caller.
//!
//! Under an agent's CLI, a process in the CLI's session is the agent's
//! `runtime`: its helpers and MCP servers stay there. Each tool call runs
//! in a session of its own (Claude's and Codex's both call `setsid`), so a
//! descendant in another session leads, with everything below it, one
//! `command`. Under a shell, the terminal's foreground group is the
//! `foreground` job, another group a background `command`, and the rest
//! the `shell`. A stray is found by its working directory; those of one
//! process group in one worktree are one job, with their descendants.

use std::collections::{BTreeMap, HashMap, HashSet};

use chasm_protocol::{JobOwner, JobRole, WorktreeRef};
use chasm_run::sample::Proc;

/// The process table one sample reads, indexed.
pub(crate) struct Table {
    pub procs: Vec<Proc>,
    by_pid: HashMap<i32, usize>,
    children: HashMap<i32, Vec<usize>>,
}

impl Table {
    /// `procs` of this user, zombies included: a live process may hang
    /// below one its parent hasn't reaped.
    pub fn new(procs: Vec<Proc>) -> Self {
        let by_pid = procs.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
        let mut children: HashMap<i32, Vec<usize>> = HashMap::new();
        for (i, p) in procs.iter().enumerate() {
            children.entry(p.ppid).or_default().push(i);
        }
        Self {
            procs,
            by_pid,
            children,
        }
    }

    pub fn get(&self, pid: i32) -> Option<&Proc> {
        self.by_pid.get(&pid).map(|&i| &self.procs[i])
    }

    fn children(&self, pid: i32) -> &[usize] {
        self.children.get(&pid).map_or(&[], Vec::as_slice)
    }

    /// `pid` and its descendants, parents first.
    pub fn tree(&self, pid: i32) -> Vec<i32> {
        self.tree_until(pid, |_| false)
    }

    /// `pid` and its descendants, parents first, leaving out those `stop`
    /// holds of and theirs. A table read process by process may hold a
    /// cycle; each process is visited once.
    fn tree_until(&self, pid: i32, stop: impl Fn(i32) -> bool) -> Vec<i32> {
        let mut seen = HashSet::from([pid]);
        let mut out = vec![pid];
        let mut i = 0;
        while i < out.len() {
            for &c in self.children(out[i]) {
                let c = self.procs[c].pid;
                if !stop(c) && seen.insert(c) {
                    out.push(c);
                }
            }
            i += 1;
        }
        out
    }
}

/// A process chasm started for an agent or terminal: the CLI or the shell
/// its shim runs.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Root {
    pub owner: JobOwner,
    pub shell: bool,
    pub child: i32,
    /// When the child started, if known, so a reused pid isn't taken for
    /// it.
    pub start_us: Option<u64>,
    pub worktree: Option<WorktreeRef>,
}

/// One job's processes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Grouped {
    pub owner: JobOwner,
    pub worktree: Option<WorktreeRef>,
    pub role: JobRole,
    /// The process naming the job.
    pub anchor: i32,
    /// Its live processes, the anchor first if live, then by pid.
    pub members: Vec<i32>,
}

/// The jobs under `roots`, and every pid they hold, shims included.
/// `sid` reads a process's session.
pub(crate) fn group(
    table: &Table,
    roots: &[Root],
    sid: impl Fn(i32) -> Option<i32>,
) -> (Vec<Grouped>, HashSet<i32>) {
    let mut jobs = Vec::new();
    let mut claimed = HashSet::new();
    for root in roots {
        let Some(child) = table
            .get(root.child)
            .filter(|p| root.start_us.is_none_or(|s| s == p.start_us) && !p.zombie)
        else {
            continue;
        };
        if claimed.contains(&child.pid) {
            continue;
        }
        claimed.insert(child.ppid);
        let tree: Vec<i32> = table
            .tree(child.pid)
            .into_iter()
            .filter(|pid| !claimed.contains(pid))
            .collect();
        claimed.extend(&tree);
        let job = |role, anchor, members| Grouped {
            owner: root.owner.clone(),
            worktree: root.worktree.clone(),
            role,
            anchor,
            members,
        };
        if root.shell {
            jobs.extend(shell_jobs(table, child, &tree, job));
        } else {
            jobs.extend(agent_jobs(table, child.pid, &tree, &sid, job));
        }
    }
    for job in &mut jobs {
        order(table, job);
    }
    jobs.retain(|j| !j.members.is_empty());
    (jobs, claimed)
}

fn agent_jobs(
    table: &Table,
    cli: i32,
    tree: &[i32],
    sid: &impl Fn(i32) -> Option<i32>,
    job: impl Fn(JobRole, i32, Vec<i32>) -> Grouped,
) -> Vec<Grouped> {
    let in_tree: HashSet<i32> = tree.iter().copied().collect();
    let session = sid(cli);
    let mut runtime = vec![cli];
    let mut commands = Vec::new();
    // Parents first: a process's job is settled before its children's.
    let mut stack = vec![cli];
    while let Some(pid) = stack.pop() {
        for &c in table.children(pid) {
            let c = table.procs[c].pid;
            if !in_tree.contains(&c) {
                continue;
            }
            if session.is_some() && sid(c) == session {
                runtime.push(c);
                stack.push(c);
            } else {
                let members: Vec<i32> = table
                    .tree(c)
                    .into_iter()
                    .filter(|p| in_tree.contains(p))
                    .collect();
                commands.push(job(JobRole::Command {}, c, members));
            }
        }
    }
    let mut out = vec![job(JobRole::Runtime {}, cli, runtime)];
    out.extend(commands);
    out
}

fn shell_jobs(
    table: &Table,
    shell: &Proc,
    tree: &[i32],
    job: impl Fn(JobRole, i32, Vec<i32>) -> Grouped,
) -> Vec<Grouped> {
    let fg = (shell.tpgid > 0 && shell.tpgid != shell.pgid).then_some(shell.tpgid);
    let mut groups: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
    let mut own = Vec::new();
    for &pid in tree {
        let Some(p) = table.get(pid) else { continue };
        if pid == shell.pid || p.pgid == shell.pgid {
            own.push(pid);
        } else {
            groups.entry(p.pgid).or_default().push(pid);
        }
    }
    let mut out = vec![job(JobRole::Shell {}, shell.pid, own)];
    for (pgid, members) in groups {
        let role = if Some(pgid) == fg {
            JobRole::Foreground {}
        } else {
            JobRole::Command {}
        };
        let anchor = leader(table, pgid, &members);
        out.push(job(role, anchor, members));
    }
    out
}

/// The member leading group `pgid`, or else the one that started first.
fn leader(table: &Table, pgid: i32, members: &[i32]) -> i32 {
    if members.contains(&pgid) {
        return pgid;
    }
    members
        .iter()
        .copied()
        .min_by_key(|&pid| table.get(pid).map_or(u64::MAX, |p| p.start_us))
        .unwrap_or(pgid)
}

/// Drops zombies, and puts the anchor first, then the rest by pid; an
/// anchor that ended gives way to the group's leader or eldest.
fn order(table: &Table, job: &mut Grouped) {
    job.members
        .retain(|&pid| table.get(pid).is_some_and(|p| !p.zombie));
    job.members.sort_unstable();
    job.members.dedup();
    if !job.members.contains(&job.anchor) {
        let pgid = table.get(job.anchor).map_or(job.anchor, |p| p.pgid);
        job.anchor = leader(table, pgid, &job.members);
    }
    if let Some(at) = job.members.iter().position(|&p| p == job.anchor) {
        job.members.remove(at);
        job.members.insert(0, job.anchor);
    }
}

/// The strays among `seeds`, each a process found working in worktree
/// `worktrees[i]`: one job per worktree and process group, with the
/// descendants of its seeds no other job holds.
pub(crate) fn strays(
    table: &Table,
    claimed: &HashSet<i32>,
    seeds: &[(i32, usize)],
    worktrees: &[WorktreeRef],
) -> Vec<Grouped> {
    let mut groups: BTreeMap<(usize, i32), Vec<i32>> = BTreeMap::new();
    let mut taken: HashSet<i32> = claimed.clone();
    let seeded: HashSet<i32> = seeds.iter().map(|&(pid, _)| pid).collect();
    for &(pid, wt) in seeds {
        let Some(p) = table.get(pid) else { continue };
        if taken.contains(&pid) || p.zombie {
            continue;
        }
        let members = groups.entry((wt, p.pgid)).or_default();
        // A seeded descendant leads its own directory's group, with what
        // is below it.
        for d in table.tree_until(pid, |d| seeded.contains(&d) || taken.contains(&d)) {
            if taken.insert(d) {
                members.push(d);
            }
        }
    }
    let mut out = Vec::new();
    for ((wt, pgid), members) in groups {
        let anchor = leader(table, pgid, &members);
        let mut job = Grouped {
            owner: JobOwner::Stray {},
            worktree: worktrees.get(wt).cloned(),
            role: JobRole::Stray {},
            anchor,
            members,
        };
        order(table, &mut job);
        if !job.members.is_empty() {
            out.push(job);
        }
    }
    out
}

/// The seeds and worktrees for [`strays`] from processes found working in
/// a worktree, by pid, start and worktree: those still running, each with
/// the index of its worktree among the distinct ones.
pub(crate) fn stray_seeds(
    found: &[(i32, u64, WorktreeRef)],
    table: &Table,
) -> (Vec<(i32, usize)>, Vec<WorktreeRef>) {
    let mut worktrees: Vec<WorktreeRef> = Vec::new();
    let mut seeds = Vec::new();
    for (pid, start, wt) in found {
        if !table.get(*pid).is_some_and(|p| p.start_us == *start) {
            continue;
        }
        let i = match worktrees.iter().position(|w| w == wt) {
            Some(i) => i,
            None => {
                worktrees.push(wt.clone());
                worktrees.len() - 1
            }
        };
        seeds.push((*pid, i));
    }
    (seeds, worktrees)
}

/// Longest characters a command keeps.
const COMMAND_CHARS: usize = 200;

/// The command a process runs, as the user would type it: a shell's `-c`
/// script, a Claude tool call's command without the shell setup Claude
/// wraps it in, or the program's name and its arguments.
pub(crate) fn command_line(args: &[String]) -> String {
    let program = args.first().map_or("", |a| basename(a));
    let line = match args {
        [_, flag, script, ..] if is_shell(program) && is_c_flag(flag) => {
            claude_command(script).unwrap_or_else(|| script.clone())
        }
        [] => String::new(),
        [_, rest @ ..] => {
            let mut line = program.to_owned();
            for arg in rest {
                line.push(' ');
                line.push_str(arg);
            }
            line
        }
    };
    let line = line.trim();
    match line.char_indices().nth(COMMAND_CHARS) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// The program a process runs, by name: a script's for an interpreter,
/// without a login shell's dash.
pub(crate) fn program(args: &[String]) -> String {
    let name = |a: &str| basename(a).trim_start_matches('-').to_owned();
    match args {
        [first, script, ..] if is_interpreter(basename(first)) && !script.starts_with('-') => {
            name(script)
        }
        [first, ..] => name(first),
        [] => String::new(),
    }
}

fn is_interpreter(program: &str) -> bool {
    matches!(program, "node" | "bun" | "deno") || program.starts_with("python")
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_shell(program: &str) -> bool {
    let program = program.strip_prefix('-').unwrap_or(program);
    matches!(program, "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh")
}

fn is_c_flag(flag: &str) -> bool {
    flag.starts_with('-') && !flag.starts_with("--") && flag.ends_with('c')
}

/// The command in a script Claude's Bash tool runs: it sources a shell
/// snapshot, then `eval`s the command single-quoted.
fn claude_command(script: &str) -> Option<String> {
    if !script.contains("/shell-snapshots/") {
        return None;
    }
    let start = script.find(" eval '")? + " eval '".len();
    let mut out = String::new();
    let mut rest = &script[start..];
    loop {
        let end = rest.find('\'')?;
        out.push_str(&rest[..end]);
        rest = &rest[end + 1..];
        // `'\''` puts a quote inside the quotes.
        match rest.strip_prefix("\\''") {
            Some(after) => {
                out.push('\'');
                rest = after;
            }
            None => return Some(out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{SessionId, TerminalId};

    fn p(pid: i32, ppid: i32, pgid: i32) -> Proc {
        Proc {
            pid,
            ppid,
            uid: 501,
            pgid,
            tpgid: 0,
            start_us: pid as u64,
            zombie: false,
            name: format!("p{pid}"),
        }
    }

    fn wt(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: chasm_protocol::ProjectId("/code/web".into()),
            path: path.into(),
        }
    }

    fn agent(child: i32) -> Root {
        Root {
            owner: JobOwner::Agent {
                session: SessionId(ulid::Ulid::from_parts(1, 1)),
            },
            shell: false,
            child,
            start_us: Some(child as u64),
            worktree: Some(wt("/code/web")),
        }
    }

    fn summary(jobs: &[Grouped]) -> Vec<(JobRole, i32, Vec<i32>)> {
        jobs.iter()
            .map(|j| (j.role, j.anchor, j.members.clone()))
            .collect()
    }

    #[test]
    fn an_agent_s_tool_calls_are_commands_and_its_helpers_its_runtime() {
        // shim 10 → claude 11 (session 10)
        //   → mcp 12 (own group, same session) → 13
        //   → zsh 20 (own session) → pnpm 21 → node 22 (setsid again)
        //   → zsh 30 (own session), a zombie 31 with a live child 32
        let mut zombie = p(31, 30, 30);
        zombie.zombie = true;
        let table = Table::new(vec![
            p(10, 1, 10),
            p(11, 10, 11),
            p(12, 11, 12),
            p(13, 12, 12),
            p(20, 11, 20),
            p(21, 20, 20),
            p(22, 21, 22),
            p(30, 11, 30),
            zombie,
            p(32, 31, 30),
            p(99, 1, 99),
        ]);
        let sessions: HashMap<i32, i32> = [
            (10, 10),
            (11, 10),
            (12, 10),
            (13, 10),
            (20, 20),
            (21, 20),
            (22, 22),
            (30, 30),
            (32, 30),
        ]
        .into();
        let (jobs, claimed) = group(&table, &[agent(11)], |pid| sessions.get(&pid).copied());
        assert_eq!(
            summary(&jobs),
            vec![
                (JobRole::Runtime {}, 11, vec![11, 12, 13]),
                (JobRole::Command {}, 20, vec![20, 21, 22]),
                (JobRole::Command {}, 30, vec![30, 32]),
            ]
        );
        assert!(claimed.contains(&10), "the shim is held");
        assert!(!claimed.contains(&99));
    }

    #[test]
    fn a_reused_pid_is_not_the_agent() {
        let table = Table::new(vec![p(10, 1, 10), p(11, 10, 11)]);
        let mut root = agent(11);
        root.start_us = Some(5);
        let (jobs, claimed) = group(&table, &[root], |_| Some(10));
        assert!(jobs.is_empty());
        assert!(claimed.is_empty());
    }

    #[test]
    fn a_shell_s_foreground_and_background_groups_are_their_own_jobs() {
        let mut shell = p(40, 39, 40);
        shell.tpgid = 50;
        let table = Table::new(vec![
            p(39, 1, 39),
            shell,
            p(41, 40, 40),
            p(50, 40, 50),
            p(51, 50, 50),
            p(60, 40, 60),
        ]);
        let root = Root {
            owner: JobOwner::Terminal {
                terminal: TerminalId(ulid::Ulid::from_parts(2, 2)),
            },
            shell: true,
            child: 40,
            start_us: Some(40),
            worktree: None,
        };
        let (jobs, _) = group(&table, &[root], |_| None);
        assert_eq!(
            summary(&jobs),
            vec![
                (JobRole::Shell {}, 40, vec![40, 41]),
                (JobRole::Foreground {}, 50, vec![50, 51]),
                (JobRole::Command {}, 60, vec![60]),
            ]
        );
    }

    #[test]
    fn a_job_whose_leader_ended_is_named_by_another_and_an_ended_one_is_none() {
        let mut shell = p(40, 39, 40);
        shell.tpgid = 50;
        // 50 led the pipeline and ended; 52 and 53 still run. 60 ended
        // alone.
        let mut ended = p(50, 40, 50);
        ended.zombie = true;
        let mut alone = p(60, 40, 60);
        alone.zombie = true;
        let table = Table::new(vec![shell, ended, p(53, 40, 50), p(52, 40, 50), alone]);
        let root = Root {
            owner: JobOwner::Terminal {
                terminal: TerminalId(ulid::Ulid::from_parts(2, 2)),
            },
            shell: true,
            child: 40,
            start_us: Some(40),
            worktree: None,
        };
        let (jobs, _) = group(&table, &[root], |_| None);
        assert_eq!(
            summary(&jobs),
            vec![
                (JobRole::Shell {}, 40, vec![40]),
                (JobRole::Foreground {}, 52, vec![52, 53]),
            ]
        );
    }

    #[test]
    fn a_cycle_in_the_table_ends() {
        let table = Table::new(vec![p(1, 2, 1), p(2, 1, 1), p(3, 3, 3)]);
        assert_eq!(table.tree(1), [1, 2]);
        assert_eq!(table.tree(3), [3]);
    }

    #[test]
    fn a_stray_below_a_stray_of_another_worktree_keeps_its_own_descendants() {
        // 70 works in web, its child 71 in docs, 72 below 71 elsewhere.
        let table = Table::new(vec![p(70, 1, 70), p(71, 70, 71), p(72, 71, 71)]);
        let worktrees = [wt("/code/web"), wt("/code/docs")];
        for seeds in [[(70, 0), (71, 1)], [(71, 1), (70, 0)]] {
            let jobs = strays(&table, &HashSet::new(), &seeds, &worktrees);
            assert_eq!(
                summary(&jobs),
                vec![
                    (JobRole::Stray {}, 70, vec![70]),
                    (JobRole::Stray {}, 71, vec![71, 72]),
                ],
                "{seeds:?}"
            );
        }
    }

    #[test]
    fn strays_group_by_worktree_and_process_group_with_their_descendants() {
        let table = Table::new(vec![
            p(70, 1, 70),
            p(71, 70, 70),
            p(72, 71, 72),
            p(80, 1, 80),
            p(90, 1, 90),
        ]);
        let claimed = HashSet::from([90]);
        let worktrees = [wt("/code/web"), wt("/code/web__worktrees/a")];
        // 70 and 71 work in the first, 80 in the second; 72 elsewhere.
        let jobs = strays(
            &table,
            &claimed,
            &[(70, 0), (71, 0), (80, 1), (90, 0)],
            &worktrees,
        );
        assert_eq!(
            summary(&jobs),
            vec![
                (JobRole::Stray {}, 70, vec![70, 71, 72]),
                (JobRole::Stray {}, 80, vec![80]),
            ]
        );
        assert_eq!(jobs[1].worktree, Some(worktrees[1].clone()));
    }

    #[test]
    fn strays_found_in_one_worktree_and_group_are_one_job() {
        let table = Table::new(vec![p(70, 1, 70), p(71, 1, 70), p(80, 1, 70)]);
        let web = wt("/code/web");
        let docs = wt("/code/docs");
        // 99 ended, or its pid was reused (a different start).
        let found = [
            (70, 70, web.clone()),
            (71, 71, web.clone()),
            (80, 80, docs.clone()),
            (99, 99, web.clone()),
            (70, 1, docs.clone()),
        ];
        let (seeds, worktrees) = stray_seeds(&found, &table);
        assert_eq!(worktrees, [web.clone(), docs.clone()]);
        let jobs = strays(&table, &HashSet::new(), &seeds, &worktrees);
        assert_eq!(
            summary(&jobs),
            vec![
                (JobRole::Stray {}, 70, vec![70, 71]),
                (JobRole::Stray {}, 80, vec![80]),
            ]
        );
        assert_eq!(jobs[1].worktree, Some(docs));
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn commands_read_as_typed() {
        let claude = "source /Users/me/.claude/shell-snapshots/snapshot-zsh-1-x.sh 2>/dev/null \
            || true && \\builtin setopt NO_EXTENDED_GLOB 2>/dev/null || true && eval 'pnpm \
            dev --port 5173 && echo '\\''done'\\''' < /dev/null && pwd -P >| /tmp/claude-1-cwd";
        assert_eq!(
            command_line(&args(&["/opt/homebrew/bin/zsh", "-c", claude])),
            "pnpm dev --port 5173 && echo 'done'"
        );
        assert_eq!(
            command_line(&args(&["/bin/zsh", "-lc", "cargo test"])),
            "cargo test"
        );
        assert_eq!(
            command_line(&args(&["/usr/bin/python3", "-m", "http.server"])),
            "python3 -m http.server"
        );
        assert_eq!(command_line(&args(&["-zsh"])), "-zsh");
        assert_eq!(program(&args(&["-zsh"])), "zsh");
        assert_eq!(
            program(&args(&["node", "/opt/lib/claude/cli.js", "--resume"])),
            "cli.js"
        );
        assert_eq!(
            program(&args(&["/usr/local/bin/codex", "app-server"])),
            "codex"
        );
        assert_eq!(command_line(&[]), "");
        let long = "x".repeat(300);
        assert_eq!(
            command_line(&args(&["sh", "-c", &long])).chars().count(),
            COMMAND_CHARS + 1
        );
    }
}
