//! Running one hook command in `hook_shell`, its output read line by line.

use std::ffi::OsString;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chasm_catalog::Tools;
use chasm_catalog::proc::{Ended, Run};
use serde::{Deserialize, Serialize};

/// What a running step may take from its caller.
pub struct StepCtx<'a> {
    pub tools: &'a Tools,
    /// How long one hook may run; its process group is stopped then.
    pub timeout: Duration,
    /// Set to stop the running hook.
    pub stop: &'a AtomicBool,
    /// Each line of output, of hooks and of what the step reports.
    pub on_line: &'a mut dyn FnMut(&str),
    /// How far the step is, as often as git says.
    pub on_progress: &'a mut dyn FnMut(Progress),
    /// A hook's pid, its process group's ID, as it starts; `None` once it
    /// is reaped.
    pub on_spawn: &'a mut dyn FnMut(Option<u32>),
}

impl StepCtx<'_> {
    /// Fails, as [`FailKind::Stopped`], once `stop` is set.
    pub fn check_stop(&self) -> Result<(), StepError> {
        if !self.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        Err(StepError {
            kind: FailKind::Stopped,
            message: "stopped".into(),
            exit_code: None,
        })
    }
}

/// Why a step failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepError {
    pub kind: FailKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FailKind {
    Failed,
    TimedOut,
    Stopped,
    /// What was to be fetched isn't on the remote: running the step again
    /// won't help.
    Missing,
}

impl StepError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            kind: FailKind::Failed,
            message: message.into(),
            exit_code: None,
        }
    }
}

impl From<String> for StepError {
    fn from(message: String) -> Self {
        Self::failed(message)
    }
}

impl std::fmt::Display for StepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Runs `command` as the last argument of `shell` in `cwd`, with the
/// tools' environment and `vars` over it, stdin closed.
pub fn run(
    shell: &[String],
    command: &str,
    cwd: &Path,
    vars: &[(&str, OsString)],
    ctx: &mut StepCtx<'_>,
) -> Result<(), StepError> {
    let (program, args) = shell
        .split_first()
        .ok_or_else(|| StepError::failed("hook_shell is empty"))?;
    let program = Path::new(program);
    #[cfg(windows)]
    let bash = (program == Path::new("bash"))
        .then(|| git_bash(ctx.tools))
        .flatten();
    #[cfg(windows)]
    let program = bash.as_deref().unwrap_or(program);
    let mut cmd = ctx.tools.command(program);
    cmd.args(args)
        .arg(command)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null());
    for (key, value) in vars {
        cmd.env(key, value);
    }
    watch(cmd, label(command), ctx)
}

/// Git for Windows typically puts only its cmd directory on PATH.
/// Resolve its Bash sibling without adding Unix tools to other commands.
#[cfg(windows)]
fn git_bash(tools: &Tools) -> Option<std::path::PathBuf> {
    let (_, path) = tools
        .env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))?;
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute() && dir.ends_with("cmd") && dir.join("git.exe").is_file())
        .filter_map(|dir| Some(dir.parent()?.join("bin/bash.exe")))
        .find(|shell| shell.is_file())
}

/// The first non-blank line of `command`, trimmed, or `command` itself if
/// every line is blank.
pub fn label(command: &str) -> &str {
    command
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(command.trim())
}

/// Runs `cmd`, its output read line by line, stopped as a hook is; `label`
/// names it in a failure.
pub fn watch(
    mut cmd: std::process::Command,
    label: &str,
    ctx: &mut StepCtx<'_>,
) -> Result<(), StepError> {
    let run = Run::spawn_lines(&mut cmd);
    follow(run, &cmd, label, ctx.timeout, ctx, |ctx, line| {
        (ctx.on_line)(line)
    })
}

/// Runs git command `cmd`, given `--progress`, as [`watch`] does, for at
/// most `timeout`. What it says of its progress goes to `on_progress`, and
/// a failure is told in its own words.
pub fn watch_git(
    mut cmd: std::process::Command,
    label: &str,
    timeout: Duration,
    ctx: &mut StepCtx<'_>,
) -> Result<(), StepError> {
    cmd.env("GIT_PROGRESS_DELAY", "0")
        .stdin(std::process::Stdio::null());
    let run = Run::spawn_redrawn(&mut cmd);
    // The first of what ended it, else of what else went wrong.
    let (mut fatal, mut error) = (None, None);
    let ran = follow(run, &cmd, label, timeout, ctx, |ctx, line| {
        if let Some(progress) = progress(line) {
            return (ctx.on_progress)(progress);
        }
        // A remote pads what it draws over.
        let line = line.trim_end();
        // Progress of what isn't counted ahead, or of a remote's part.
        if line.is_empty() || line.starts_with("remote: ") && line.contains("objects: ") {
            return;
        }
        if line.starts_with("ssh: ") {
            fatal.get_or_insert_with(|| line.to_owned());
        } else if let Some(said) = line.strip_prefix("fatal: ") {
            fatal.get_or_insert_with(|| said.to_owned());
        } else if let Some(said) = line.strip_prefix("error: ") {
            error.get_or_insert_with(|| said.to_owned());
        }
        (ctx.on_line)(line);
    });
    ran.map_err(|mut e| {
        if let (FailKind::Failed, Some(said)) = (e.kind, fatal.or(error)) {
            if said.contains("couldn't find remote ref") {
                e.kind = FailKind::Missing;
            }
            e.message = said;
        }
        e
    })
}

/// How far a git command is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub what: Counted,
    pub done: u64,
    pub total: u64,
    /// The bytes received so far, of objects.
    pub bytes: Option<u64>,
}

/// What a [`Progress`] counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counted {
    /// Objects received from a remote.
    Objects,
    /// Received objects put together from their differences.
    Deltas,
    /// Files written into a checkout.
    Files,
}

/// The progress `line` of git's stderr tells, such as
/// `Receiving objects:  59% (11920/20202), 1.85 MiB | 3.69 MiB/s`.
fn progress(line: &str) -> Option<Progress> {
    let (title, rest) = line.split_once(": ")?;
    let what = match title {
        // A few objects are unpacked as they come.
        "Receiving objects" | "Unpacking objects" => Counted::Objects,
        "Resolving deltas" => Counted::Deltas,
        "Updating files" | "Filtering content" => Counted::Files,
        _ => return None,
    };
    let (counts, rest) = rest.split_once('(')?.1.split_once(')')?;
    let (done, total) = counts.split_once('/')?;
    let bytes = || {
        let (size, unit) = rest
            .strip_prefix(", ")?
            .split(" |")
            .next()?
            .split_once(' ')?;
        let scale = match unit.split([',', ' ']).next()? {
            "bytes" | "byte" => 1.0,
            "KiB" => 1024.0,
            "MiB" => 1024.0 * 1024.0,
            "GiB" => 1024.0 * 1024.0 * 1024.0,
            _ => return None,
        };
        Some((size.parse::<f64>().ok()? * scale) as u64)
    };
    Some(Progress {
        what,
        done: done.parse().ok()?,
        total: total.parse().ok()?,
        bytes: bytes().filter(|_| what == Counted::Objects),
    })
}

/// Reads `run`, started from `cmd`, to its end.
fn follow(
    run: std::io::Result<Run>,
    cmd: &std::process::Command,
    label: &str,
    timeout: Duration,
    ctx: &mut StepCtx<'_>,
    mut on_line: impl FnMut(&mut StepCtx<'_>, &str),
) -> Result<(), StepError> {
    let mut run = run.map_err(|e| {
        StepError::failed(format!(
            "cannot start {}: {e}",
            cmd.get_program().to_string_lossy()
        ))
    })?;
    (ctx.on_spawn)(Some(run.pid()));
    let stop = ctx.stop;
    let ended = run.wait_lines(timeout, stop, &mut |line| on_line(ctx, line));
    drop(run);
    (ctx.on_spawn)(None);
    let ended =
        ended.map_err(|e| StepError::failed(format!("reading `{label}`'s output failed: {e}")))?;
    match ended {
        Ended::Exited(status) if status.success() => Ok(()),
        Ended::Exited(status) => Err(StepError {
            kind: FailKind::Failed,
            message: format!("`{label}` failed ({status})"),
            exit_code: status.code(),
        }),
        Ended::TimedOut => Err(StepError {
            kind: FailKind::TimedOut,
            message: format!("`{label}` was stopped after {}s", timeout.as_secs()),
            exit_code: None,
        }),
        Ended::Stopped => Err(StepError {
            kind: FailKind::Stopped,
            message: format!("`{label}` was stopped"),
            exit_code: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_git_says_of_its_progress_is_read() {
        let of = |what, done, total, bytes| {
            Some(Progress {
                what,
                done,
                total,
                bytes,
            })
        };
        for (line, read) in [
            (
                "Receiving objects:  59% (11920/20202), 1.50 MiB | 3.69 MiB/s",
                of(Counted::Objects, 11920, 20202, Some(1_572_864)),
            ),
            (
                "Receiving objects: 100% (3/3), 214 bytes | 214.00 KiB/s, done.",
                of(Counted::Objects, 3, 3, Some(214)),
            ),
            (
                "Receiving objects: 100% (3/3), done.",
                of(Counted::Objects, 3, 3, None),
            ),
            (
                "Unpacking objects: 100% (3/3), 227 bytes | 113.00 KiB/s, done.",
                of(Counted::Objects, 3, 3, Some(227)),
            ),
            (
                "Resolving deltas:   7% (1/14)",
                of(Counted::Deltas, 1, 14, None),
            ),
            (
                "Updating files:  43% (8600/20000)",
                of(Counted::Files, 8600, 20000, None),
            ),
            (
                "Filtering content:  50% (1/2), 9.00 MiB | 1.00 MiB/s",
                of(Counted::Files, 1, 2, None),
            ),
            ("remote: Counting objects:  50% (1/2)", None),
            ("Receiving objects: many", None),
            ("From /srv/origin", None),
        ] {
            assert_eq!(progress(line), read, "{line}");
        }
    }
}
