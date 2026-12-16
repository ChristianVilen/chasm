//! Running one hook command in `hook_shell`, its output read line by line.

use std::ffi::OsString;
use std::path::Path;
use std::sync::atomic::AtomicBool;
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
    /// A hook's pid, its process group's ID, as it starts; `None` once it
    /// is reaped.
    pub on_spawn: &'a mut dyn FnMut(Option<u32>),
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
fn label(command: &str) -> &str {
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
    let mut run = Run::spawn_lines(&mut cmd).map_err(|e| {
        StepError::failed(format!(
            "cannot start {}: {e}",
            cmd.get_program().to_string_lossy()
        ))
    })?;
    (ctx.on_spawn)(Some(run.pid()));
    let ended = run.wait_lines(ctx.timeout, ctx.stop, ctx.on_line);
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
            message: format!("`{label}` was stopped after {}s", ctx.timeout.as_secs()),
            exit_code: None,
        }),
        Ended::Stopped => Err(StepError {
            kind: FailKind::Stopped,
            message: format!("`{label}` was stopped"),
            exit_code: None,
        }),
    }
}
#[cfg(all(test, windows))]
#[test]
fn node_cleanup_with_only_git_cmd_and_system32() {
    use std::{env, fs};
    let mut tools = Tools::inherit();
    let git_cmd = env::split_paths(&env::var_os("PATH").unwrap())
        .find(|dir| dir.join("git.exe").is_file() && dir.ends_with("cmd"))
        .expect("Git for Windows cmd directory");
    let system = std::path::PathBuf::from(env::var_os("SystemRoot").unwrap()).join("System32");
    tools.env.retain(|(k, _)| !k.eq_ignore_ascii_case("PATH"));
    tools
        .env
        .push(("PATH".into(), env::join_paths([system, git_cmd]).unwrap()));
    let dir = tempfile::tempdir().unwrap();
    let modules = dir.path().join("some project/node_modules");
    fs::create_dir_all(&modules).unwrap();
    fs::write(modules.join("file"), "test").unwrap();
    let mut ctx = StepCtx {
        tools: &tools,
        timeout: Duration::from_secs(20),
        stop: &AtomicBool::new(false),
        on_line: &mut |line| eprintln!("{line}"),
        on_spawn: &mut |_| {},
    };
    run(
        &["bash".into(), "-c".into()],
        crate::config::NODE_MODULES_CLEANUP_SCRIPT,
        dir.path(),
        &[],
        &mut ctx,
    )
    .unwrap();
    assert!(!modules.exists());
}
