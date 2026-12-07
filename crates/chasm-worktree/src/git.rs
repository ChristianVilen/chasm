//! git as the lifecycle runs it: in an explicit directory, with the tools'
//! environment, output captured.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Instant;

use chasm_catalog::Tools;

/// git in `dir`, as `tools` runs it, with a locale whose messages and
/// output chasm can read.
pub fn command(tools: &Tools, dir: &Path) -> Command {
    let mut cmd = tools.command(&tools.git);
    cmd.current_dir(dir).env("LC_ALL", "C");
    cmd
}

/// Runs git in `dir`; its stdout, or an error naming the command with git's
/// stderr.
pub fn run<I, S>(tools: &Tools, dir: &Path, args: I) -> Result<Vec<u8>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_with(command(tools, dir), args)
}

/// Runs `cmd` with `args`, as [`run`] does.
pub fn run_with<I, S>(mut cmd: Command, args: I) -> Result<Vec<u8>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    cmd.args(args);
    let output = output(&mut cmd)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failed(&cmd, &output))
    }
}

/// Runs git in `dir` and returns its trimmed stdout as text.
pub fn text<I, S>(tools: &Tools, dir: &Path, args: I) -> Result<String, String>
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
) -> Result<String, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = command(tools, dir);
    cmd.args(args);
    let output = output_by(&mut cmd, deadline)?;
    if !output.status.success() {
        return Err(failed(&cmd, &output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Runs git in `dir`: `Some(stdout)` on success, `None` when it exits 1
/// (a `--verify --quiet` that finds nothing, say), an error otherwise.
pub fn maybe<I, S>(tools: &Tools, dir: &Path, args: I) -> Result<Option<String>, String>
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
) -> Result<Option<String>, String>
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
        _ => Err(failed(&cmd, &output)),
    }
}

fn output(cmd: &mut Command) -> Result<Output, String> {
    cmd.output()
        .map_err(|e| format!("cannot run {}: {e}", describe(cmd)))
}

/// [`output`], git stopped at `deadline` if given.
fn output_by(cmd: &mut Command, deadline: Option<Instant>) -> Result<Output, String> {
    let Some(deadline) = deadline else {
        return output(cmd);
    };
    chasm_catalog::proc::output_by(cmd, deadline)
        .map_err(|e| format!("cannot run {}: {e}", describe(cmd)))?
        .ok_or_else(|| format!("{} took too long", describe(cmd)))
}

fn failed(cmd: &Command, output: &Output) -> String {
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
pub fn commit(tools: &Tools, dir: &Path, rev: &str) -> Result<Option<String>, String> {
    commit_by(tools, dir, rev, None)
}

/// [`commit`], git stopped at `deadline` if given.
pub fn commit_by(
    tools: &Tools,
    dir: &Path,
    rev: &str,
    deadline: Option<Instant>,
) -> Result<Option<String>, String> {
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

/// Whether local branch `branch` exists.
pub fn branch_exists(tools: &Tools, dir: &Path, branch: &str) -> Result<bool, String> {
    Ok(maybe(
        tools,
        dir,
        [
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )?
    .is_some())
}
