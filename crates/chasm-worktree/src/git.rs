//! git as the lifecycle runs it: in an explicit directory, with the tools'
//! environment, output captured.

use std::ffi::OsStr;
use std::io;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitStatus, Output};
use std::time::{Duration, Instant};

use chasm_catalog::Tools;

/// git in `dir`, as `tools` runs it, with a locale whose messages and
/// output chasm can read.
pub fn command(tools: &Tools, dir: &Path) -> Command {
    let mut cmd = tools.command(&tools.git);
    cmd.current_dir(dir).env("LC_ALL", "C");
    cmd
}

/// git in `dir`, as [`command`] runs it, holding `tools`' lease
/// while it runs: for git that writes a worktree's files or index,
/// which whoever takes the lock next waits for.
pub fn leased(tools: &Tools, dir: &Path) -> Command {
    let mut cmd = command(tools, dir);
    // A daemon or a detached gc git started would hold the lease long
    // after the command.
    cmd.args(["-c", "core.fsmonitor=false", "-c", "gc.auto=0"]);
    #[cfg(unix)]
    if let Some(lease) = tools.lease.clone() {
        // SAFETY: fcntl is async-signal-safe, and only clears the
        // close-on-exec flag of the child's copy of the lease's fd, which
        // the closure keeps open until the command is gone.
        unsafe {
            cmd.pre_exec(move || {
                if libc::fcntl(lease.as_raw_fd(), libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    cmd
}

/// Builds a Git command with hooks, replace objects, and interactive prompts
/// disabled, strict fsck enabled, and inherited repository/index environment
/// variables stripped. Callers keep lease inheritance and protocol settings
/// explicit.
fn hardened(mut cmd: Command) -> Command {
    for key in [
        "GIT_DIR",
        "GIT_INDEX_FILE",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
    cmd.env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "transfer.fsckObjects=true",
            "-c",
            "fetch.fsckObjects=true",
        ]);
    cmd
}

/// Hardened no-hooks git command in `dir` without a lease.
pub fn no_hooks(tools: &Tools, dir: &Path) -> Command {
    let mut cmd = hardened(command(tools, dir));
    cmd.args(["-c", "core.fsmonitor=false", "-c", "gc.auto=0"]);
    cmd
}

/// [`leased`], additionally disabling Git hooks, replace objects, and
/// interactive prompts, and stripping inherited repository/index environment
/// variables. Used for transfer checkouts so untrusted hooks never execute.
pub fn leased_no_hooks(tools: &Tools, dir: &Path) -> Command {
    hardened(leased(tools, dir))
}

/// Runs git in `dir`; its stdout, or an error naming the command with git's
/// stderr.
pub fn run<I, S>(tools: &Tools, dir: &Path, args: I) -> Result<Vec<u8>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_with(command(tools, dir), args)
}

/// [`run`], holding the lease as [`leased`] git does.
pub fn run_leased<I, S>(tools: &Tools, dir: &Path, args: I) -> Result<Vec<u8>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_with(leased(tools, dir), args)
}

/// How long git another process runs is waited for to let go of the index.
pub(crate) fn index_wait() -> Duration {
    chasm_core::test_time::or_env("CHASM_TEST_INDEX_WAIT_MS", Duration::from_secs(5))
}

/// Waits before the index is looked at again: 10 to 30 ms, at random.
/// Waits all alike can keep step with a process that locks the
/// index regularly, and meet its lock every time.
pub(crate) fn index_poll() {
    use std::hash::BuildHasher;
    let random = std::collections::hash_map::RandomState::new().hash_one(());
    std::thread::sleep(Duration::from_micros(10_000 + random % 20_000));
}

/// What `git` gives, run again while another process has the index locked,
/// as any `git status` does for a moment: git itself doesn't wait. Only for
/// a git that takes the lock before it changes anything.
pub(crate) fn unlocked<T>(git: impl FnMut() -> Result<T, Error>) -> Result<T, Error> {
    unlocked_while(git, || true)
}

/// [`unlocked`], for a git that may have changed something before it met
/// the lock: run again only while `untouched`.
pub(crate) fn unlocked_while<T>(
    mut git: impl FnMut() -> Result<T, Error>,
    untouched: impl Fn() -> bool,
) -> Result<T, Error> {
    let by = Instant::now() + index_wait();
    loop {
        match git() {
            Err(e)
                if e.contains("index.lock': File exists") && Instant::now() < by && untouched() =>
            {
                index_poll();
            }
            done => return done,
        }
    }
}

/// Runs `cmd` with `args`, as [`run`] does.
pub fn run_with<I, S>(cmd: Command, args: I) -> Result<Vec<u8>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_with_by(cmd, args, None)
}

/// [`run_with`], git stopped at `deadline` if given.
pub fn run_with_by<I, S>(
    mut cmd: Command,
    args: I,
    deadline: Option<Instant>,
) -> Result<Vec<u8>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    cmd.args(args);
    let output = output_by(&mut cmd, deadline)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(Error::ended(failed(&cmd, &output), output.status))
    }
}

/// Runs `cmd` with `args` and `input` as its stdin; its stdout, or an error
/// as [`run`]'s.
pub(crate) fn run_fed<I, S>(cmd: Command, args: I, input: &[u8]) -> Result<Vec<u8>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_fed_by(cmd, args, input, None)
}

/// [`run_fed`], its git stopped at `deadline` if given.
pub(crate) fn run_fed_by<I, S>(
    mut cmd: Command,
    args: I,
    input: &[u8],
    deadline: Option<Instant>,
) -> Result<Vec<u8>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    use std::io::{Seek, Write};
    use std::process::Stdio;
    cmd.args(args);
    // Through a file: git may write more than a pipe holds before it has
    // read everything.
    let mut file = tempfile::tempfile()
        .map_err(|e| Error::not_started(format!("cannot run {}: {e}", describe(&cmd)), &e))?;
    file.write_all(input)
        .and_then(|()| file.rewind())
        .map_err(|e| Error::not_started(format!("cannot run {}: {e}", describe(&cmd)), &e))?;
    cmd.stdin(file)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = match deadline {
        None => chasm_core::spawn::spawn(&mut cmd)
            .and_then(|child| child.wait_with_output())
            .map_err(|e| Error::not_started(format!("cannot run {}: {e}", describe(&cmd)), &e))?,
        Some(deadline) => chasm_catalog::proc::output_with_stdin_by(&mut cmd, deadline)
            .map_err(|e| Error::not_started(format!("cannot run {}: {e}", describe(&cmd)), &e))?
            .ok_or_else(|| Error::of(format!("{} took too long", describe(&cmd))))?,
    };
    match output.status.success() {
        true => Ok(output.stdout),
        false => Err(Error::ended(failed(&cmd, &output), output.status)),
    }
}

/// Runs git in `dir` and returns its trimmed stdout as text.
pub fn text<I, S>(tools: &Tools, dir: &Path, args: I) -> Result<String, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    text_by(tools, dir, args, None)
}

/// [`text`], git stopped at `deadline` if given.
pub fn text_by<I, S>(
    tools: &Tools,
    dir: &Path,
    args: I,
    deadline: Option<Instant>,
) -> Result<String, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = command(tools, dir);
    cmd.args(args);
    let output = output_by(&mut cmd, deadline)?;
    if !output.status.success() {
        return Err(Error::ended(failed(&cmd, &output), output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Runs git in `dir`: `Some(stdout)` on success, `None` when it exits 1
/// (a `--verify --quiet` that finds nothing, say), an error otherwise.
pub fn maybe<I, S>(tools: &Tools, dir: &Path, args: I) -> Result<Option<String>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    maybe_by(tools, dir, args, None)
}

/// [`maybe`], git stopped at `deadline` if given.
pub fn maybe_by<I, S>(
    tools: &Tools,
    dir: &Path,
    args: I,
    deadline: Option<Instant>,
) -> Result<Option<String>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = command(tools, dir);
    cmd.args(args);
    let output = output_by(&mut cmd, deadline)?;
    match output.status.code() {
        Some(0) => Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        )),
        Some(1) => Ok(None),
        _ => Err(Error::ended(failed(&cmd, &output), output.status)),
    }
}

/// Runs git in `dir` and returns its trimmed stdout, or `None` when git
/// exits 128 saying `dir` is outside any repository. Any other failure is
/// an error. Git is stopped at `deadline` if given.
pub fn text_in_repository_by<I, S>(
    tools: &Tools,
    dir: &Path,
    args: I,
    deadline: Option<Instant>,
) -> Result<Option<String>, Error>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = command(tools, dir);
    cmd.args(args);
    let output = output_by(&mut cmd, deadline)?;
    if output.status.success() {
        return Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        ));
    }
    if output.status.code() == Some(128)
        && String::from_utf8_lossy(&output.stderr).contains("not a git repository")
    {
        return Ok(None);
    }
    Err(Error::ended(failed(&cmd, &output), output.status))
}

/// Why a git command failed, and whether it was cut short from outside,
/// rather than ending of itself: killed by a signal, or not started for
/// want of processes or memory. Run again, a command cut short may well
/// succeed; one that exited with an error would fail the same way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub message: String,
    pub cut_short: bool,
}

impl Error {
    /// Another process had the index locked.
    pub(crate) fn index_locked(&self) -> bool {
        self.message.contains("index.lock': File exists")
    }

    pub(crate) fn of(message: String) -> Self {
        Self {
            message,
            cut_short: false,
        }
    }

    /// For a git that couldn't start, `message` saying what it was to do.
    pub(crate) fn not_started(message: String, _e: &io::Error) -> Self {
        Self {
            message,
            #[cfg(windows)]
            cut_short: false,
            #[cfg(unix)]
            cut_short: matches!(_e.raw_os_error(), Some(libc::EAGAIN | libc::ENOMEM)),
        }
    }

    /// For a git that ended with `message`, as `status`.
    pub(crate) fn ended(message: String, _status: ExitStatus) -> Self {
        Self {
            message,
            #[cfg(windows)]
            cut_short: false,
            #[cfg(unix)]
            cut_short: _status.signal().is_some(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl std::ops::Deref for Error {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::of(message)
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Self::of(message.to_owned())
    }
}

impl From<Error> for String {
    fn from(e: Error) -> Self {
        e.message
    }
}

fn output(cmd: &mut Command) -> Result<Output, Error> {
    chasm_core::spawn::output(cmd)
        .map_err(|e| Error::not_started(format!("cannot run {}: {e}", describe(cmd)), &e))
}

/// [`output`], git stopped at `deadline` if given.
pub(crate) fn output_by(cmd: &mut Command, deadline: Option<Instant>) -> Result<Output, Error> {
    let Some(deadline) = deadline else {
        return output(cmd);
    };
    let output = chasm_catalog::proc::output_by(cmd, deadline)
        .map_err(|e| Error::not_started(format!("cannot run {}: {e}", describe(cmd)), &e))?;
    // Stopped at the caller's deadline, it would be again.
    output.ok_or_else(|| Error::of(format!("{} took too long", describe(cmd))))
}

pub(crate) fn failed(cmd: &Command, output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() {
        format!("{} failed ({})", describe(cmd), output.status)
    } else {
        format!("{} failed: {stderr}", describe(cmd))
    }
}

fn describe(cmd: &Command) -> String {
    let args: Vec<_> = cmd
        .get_args()
        .take(3)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    format!("git {}", args.join(" "))
}

/// The commit `rev` names, if it names one.
pub fn commit(tools: &Tools, dir: &Path, rev: &str) -> Result<Option<String>, Error> {
    commit_by(tools, dir, rev, None)
}

/// [`commit`], git stopped at `deadline` if given.
pub fn commit_by(
    tools: &Tools,
    dir: &Path,
    rev: &str,
    deadline: Option<Instant>,
) -> Result<Option<String>, Error> {
    maybe_by(
        tools,
        dir,
        [
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
        deadline,
    )
}

/// The names of the repository's local branches, sorted.
pub fn local_branches(tools: &Tools, dir: &Path) -> Result<Vec<String>, Error> {
    let mut names: Vec<String> = text(
        tools,
        dir,
        ["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )?
    .lines()
    .map(str::to_owned)
    .collect();
    names.sort();
    Ok(names)
}

/// The full names of the refs of `remote` that match `pattern`, asked of
/// the remote itself. A pattern matches the end of a ref's name too.
pub fn ls_remote(
    tools: &Tools,
    dir: &Path,
    remote: &str,
    pattern: &str,
    deadline: Instant,
) -> Result<Vec<String>, Error> {
    let mut cmd = command(tools, dir);
    // A remote asking for credentials fails rather than waits.
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null());
    let listed = run_with_by(cmd, ["ls-remote", remote, pattern], Some(deadline))?;
    Ok(String::from_utf8_lossy(&listed)
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(_, name)| name.to_owned())
        .collect())
}

/// Whether local branch `branch` exists: a branch of exactly that name,
/// not any revision `refs/heads/{branch}` resolves to, such as `main~1`.
pub fn branch_exists(tools: &Tools, dir: &Path, branch: &str) -> Result<bool, Error> {
    branch_exists_by(tools, dir, branch, None)
}

pub(crate) fn branch_exists_by(
    tools: &Tools,
    dir: &Path,
    branch: &str,
    deadline: Option<Instant>,
) -> Result<bool, Error> {
    Ok(maybe_by(
        tools,
        dir,
        [
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
        deadline,
    )?
    .is_some())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;
    use std::process::Stdio;

    /// git started under the lease holds its lock after the process that
    /// lent it let go of it, as a killed one would, until git exits.
    #[test]
    fn leased_git_holds_the_lock_until_it_exits() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("lease");
        let lent = File::create(&path).unwrap();
        lent.lock_shared().unwrap();
        let fd = lent.as_raw_fd();
        let mut tools = Tools::inherit();
        tools.lease = Some(std::sync::Arc::new(lent));
        // Waits for its input.
        let mut git = leased(&tools, tmp.path())
            .args(["hash-object", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        // chasmd is gone; its git isn't. The lent number stays open, on
        // /dev/null.
        let null = File::open("/dev/null").unwrap();
        // SAFETY: replaces the lent descriptor, which the lease stops owning.
        assert_ne!(unsafe { libc::dup2(null.as_raw_fd(), fd) }, -1);
        std::mem::forget(tools.lease.take());
        let taker = File::open(&path).unwrap();
        assert!(matches!(
            taker.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        git.stdin.take().unwrap().write_all(b"x").unwrap();
        assert!(git.wait().unwrap().success());
        taker.try_lock().unwrap();
    }

    /// A git killed by a signal was cut short; one that failed of itself,
    /// saying why, was not, nor one that succeeded after it.
    #[test]
    fn only_a_git_killed_from_outside_was_cut_short() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let killed = tmp.path().join("killed");
        std::fs::write(&killed, "#!/bin/sh\nkill -9 $$\n").unwrap();
        std::fs::set_permissions(&killed, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut tools = Tools::inherit();
        tools.git = killed;
        let e = run(&tools, tmp.path(), ["status"]).unwrap_err();
        assert!(e.cut_short, "{e}");
        let real = Tools::inherit();
        run(&real, tmp.path(), ["--version"]).unwrap();
        let e = run(&real, tmp.path(), ["rev-parse", "--verify", "nothing"]).unwrap_err();
        assert!(e.contains("fatal"), "{e}");
        assert!(!e.cut_short, "{e}");
    }
}
