//! Processes whose working directory is inside a directory. Nothing is
//! signalled.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use chasm_run::sample::{self, ArgsReader, Proc};
use serde::{Deserialize, Serialize};

/// A process found working in a worktree.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Process {
    pub pid: i32,
    /// Microseconds since the epoch; with `pid`, names the process even
    /// after its pid is reused.
    pub start_us: u64,
    pub name: String,
    pub cwd: PathBuf,
}

/// This user's live processes whose working directory is `dir` or below
/// it, `dir` being canonical. This process and its children are left out:
/// chasmd's own git commands come and go. `complete` is false if some
/// process couldn't be read.
#[cfg(windows)]
pub fn working_in(_: &Path) -> (Vec<Process>, bool) {
    (vec![], false)
}
#[cfg(unix)]
pub fn working_in(dir: &Path) -> (Vec<Process>, bool) {
    let me = std::process::id() as i32;
    // SAFETY: no preconditions.
    let uid = unsafe { libc::geteuid() };
    let (Ok(table), Ok(mut args)) = (sample::processes(), ArgsReader::new()) else {
        return (Vec::new(), false);
    };
    let mut found = Vec::new();
    let mut complete = true;
    for p in table.iter().filter(|p| p.pid != me) {
        if p.uid != uid || p.zombie || p.ppid == me {
            continue;
        }
        let Some(cwd) = sample::cwd(p.pid) else {
            // Gone or exiting since, or not ours to read.
            complete &= !sample::hides_cwd(p.pid);
            continue;
        };
        if !cwd.starts_with(dir) {
            continue;
        }
        found.push(described(p, cwd, &mut args));
    }
    found.sort();
    (found, complete)
}

/// Live process `pid`, wherever it works; `None` if it is gone or a
/// zombie. Its `cwd` is empty if it can't be read.
pub fn read(pid: i32) -> Option<Process> {
    let p = sample::proc(pid).filter(|p| !p.zombie)?;
    let mut args = ArgsReader::new().ok()?;
    Some(described(
        &p,
        sample::cwd(pid).unwrap_or_default(),
        &mut args,
    ))
}

fn described(p: &Proc, cwd: PathBuf, args: &mut ArgsReader) -> Process {
    // The name it was run by: a process can retitle itself, as Claude
    // Code does to its version.
    let name = argv0(p.pid, args).unwrap_or_else(|| p.name.clone());
    Process {
        pid: p.pid,
        start_us: p.start_us,
        name,
        cwd,
    }
}

/// `processes`, each that has none of the others among its ancestors,
/// with how many of the others descend from it; every process is one of
/// them or counted under one. `parent` gives a process's parent,
/// [`parent`] for live ones; it is asked once per process.
pub fn trees(processes: &[Process], parent: impl Fn(i32) -> Option<i32>) -> Vec<(&Process, usize)> {
    let mut parents = HashMap::new();
    let mut parent_of = |pid: i32| *parents.entry(pid).or_insert_with(|| parent(pid));
    let listed = |pid| processes.iter().position(|p| p.pid == pid);
    // The nearest listed ancestor of each.
    let near: Vec<Option<usize>> = processes
        .iter()
        .map(|p| {
            let mut seen = HashSet::from([p.pid]);
            let mut pid = p.pid;
            while let Some(up) = parent_of(pid).filter(|up| *up > 1 && seen.insert(*up)) {
                if let Some(at) = listed(up) {
                    return Some(at);
                }
                pid = up;
            }
            None
        })
        .collect();
    // The top of each: the last listed ancestor, or in a cycle of them,
    // as a stale table can have, its first.
    let top: Vec<usize> = (0..processes.len())
        .map(|at| {
            let mut chain = vec![at];
            let mut here = at;
            while let Some(up) = near[here] {
                if let Some(cycle) = chain.iter().position(|c| *c == up) {
                    return *chain[cycle..].iter().min().expect("not empty");
                }
                chain.push(up);
                here = up;
            }
            here
        })
        .collect();
    (0..processes.len())
        .filter(|at| top[*at] == *at)
        .map(|at| {
            let under = top.iter().filter(|t| **t == at).count() - 1;
            (&processes[at], under)
        })
        .collect()
}

/// The parent of process `pid`, if it is alive.
pub fn parent(pid: i32) -> Option<i32> {
    sample::proc(pid).map(|p| p.ppid)
}

/// The file name process `pid` was run by, its `argv[0]`'s without the
/// leading `-` of a login shell.
fn argv0(pid: i32, args: &mut ArgsReader) -> Option<String> {
    // On macOS an empty argv[0] can't be told from the padding before it,
    // so what is read as the first argument might be the next one or the
    // environment, which a name has no `=` in.
    let arg = args.args(pid)?.into_iter().next()?;
    if arg.contains('=') {
        return None;
    }
    let name = arg.rsplit('/').next()?.trim_start_matches('-');
    (!name.is_empty()).then(|| name.to_owned())
}

/// When process `pid` started, in microseconds since the epoch; `None`
/// if there is no such process.
pub fn start_us(pid: i32) -> Option<u64> {
    sample::proc(pid).filter(|p| !p.zombie).map(|p| p.start_us)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn finds_a_process_working_below_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(dir.path()).unwrap();
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        // Not a child of this process: the shell's child is reparented.
        let out = Command::new("sh")
            .current_dir(&sub)
            .args(["-c", "sleep 30 >/dev/null 2>&1 & echo $!"])
            .output()
            .unwrap();
        let pid: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        // The forked shell execs sleep a moment later.
        let mut found = Vec::new();
        for _ in 0..100 {
            found = working_in(&dir).0;
            if found.iter().any(|p| p.pid == pid && p.name == "sleep") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // SAFETY: the pid is the sleep this test started.
        unsafe { libc::kill(pid, libc::SIGKILL) };
        let p = found
            .iter()
            .find(|p| p.pid == pid)
            .expect("the sleep is found");
        assert_eq!(p.cwd, sub);
        assert_eq!(p.name, "sleep");
        assert!(working_in(&dir.join("other")).0.is_empty());
    }

    #[test]
    fn a_process_is_named_by_what_ran_it() {
        let me = std::process::id() as i32;
        let exe = std::env::current_exe().unwrap();
        let file = exe.file_name().unwrap().to_string_lossy().into_owned();
        let mut args = ArgsReader::new().unwrap();
        assert_eq!(argv0(me, &mut args).as_deref(), Some(file.as_str()));
    }

    #[test]
    fn processes_are_grouped_under_their_top_most_listed_ancestor() {
        let process = |pid| Process {
            pid,
            start_us: 0,
            name: format!("p{pid}"),
            cwd: PathBuf::from("/w"),
        };
        // 10 is claude, 11 an MCP server it runs, 12 node under an
        // unlisted shell 20 of 11; 30 is a zsh of a terminal elsewhere.
        let parents = [
            (10, 5),
            (11, 10),
            (20, 11),
            (12, 20),
            (30, 6),
            (5, 1),
            (6, 1),
        ];
        let parent = |pid| parents.iter().find(|(p, _)| *p == pid).map(|(_, up)| *up);
        let listed = [process(10), process(11), process(12), process(30)];
        let tops: Vec<_> = trees(&listed, parent)
            .into_iter()
            .map(|(p, under)| (p.pid, under))
            .collect();
        assert_eq!(tops, [(10, 2), (30, 0)]);

        // A chain longer than any bound, and cycles: each process is
        // shown or counted once.
        let chain: Vec<_> = (100..200).map(process).collect();
        let parent = |pid: i32| (pid > 100 && pid < 200).then_some(pid - 1);
        let tops: Vec<_> = trees(&chain, parent)
            .into_iter()
            .map(|(p, under)| (p.pid, under))
            .collect();
        assert_eq!(tops, [(100, 99)]);
        let ring = [process(10), process(11), process(12), process(13)];
        let parent = |pid| match pid {
            10 => Some(12),
            11 => Some(10),
            12 => Some(11),
            13 => Some(13),
            _ => None,
        };
        let tops: Vec<_> = trees(&ring, parent)
            .into_iter()
            .map(|(p, under)| (p.pid, under))
            .collect();
        assert_eq!(tops, [(10, 2), (13, 0)]);
    }

    #[test]
    fn a_process_with_no_name_to_run_it_by_isnt_named_by_its_environment() {
        use std::os::unix::process::CommandExt;
        // Only an empty argv[0], then the environment.
        let mut child = Command::new("/bin/cat")
            .arg0("")
            .env("PROBE", "x")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let ran = |pid| sample::proc(pid).is_some_and(|p| p.name == "cat");
        for _ in 0..100 {
            if ran(pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let name = argv0(pid, &mut ArgsReader::new().unwrap());
        child.kill().unwrap();
        child.wait().unwrap();

        assert_eq!(name, None);
    }
}
