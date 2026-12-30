//! Processes whose working directory is inside a directory. Nothing is
//! signalled.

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
