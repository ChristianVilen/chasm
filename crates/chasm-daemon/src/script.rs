//! Personal shortcuts run on the control connection's worker. Scripts can
//! call chasmd while it waits, including to reserve independent PTY runs.
use std::collections::BTreeMap;
#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::Command;
#[cfg(unix)]
use std::process::Stdio;
use std::sync::{
    RwLock,
    atomic::{AtomicBool, Ordering},
};
#[cfg(unix)]
use std::thread;
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use crate::{Shared, launch, layout, profile, terminal};
use chasm_protocol::{layout::Binding, pane::Launch};

#[derive(Default)]
pub(crate) struct Running {
    closing: AtomicBool,
    active: RwLock<()>,
}

impl Running {
    pub fn shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        // Workers hold a shared guard through wait(), including escalation.
        drop(self.active.write().unwrap());
    }

    #[cfg(windows)]
    fn execute(&self, command: &mut Command, limit: Duration) -> Result<(), String> {
        let _running = self.active.read().unwrap();
        if self.closing.load(Ordering::Acquire) {
            return Err("chasmd is stopping".into());
        }
        let mut run =
            chasm_catalog::proc::Run::spawn(command.stdin(std::process::Stdio::null()), 0)
                .map_err(|e| e.to_string())?;
        let reason = match run
            .wait_until(limit, &self.closing)
            .map_err(|e| e.to_string())?
        {
            Some(status) if status.success() => return Ok(()),
            Some(status) => format!("exited with status {}", status.code().unwrap()),
            None if self.closing.load(Ordering::Acquire) => "chasmd is stopping".into(),
            None => format!("timed out after {}s", limit.as_secs()),
        };
        let log = run.log();
        let bytes = log.text.as_bytes();
        script_error(reason, &bytes[bytes.len().saturating_sub(8192)..])
    }
    #[cfg(unix)]
    fn execute(&self, command: &mut Command, limit: Duration) -> Result<(), String> {
        let _running = self.active.read().unwrap();
        if self.closing.load(Ordering::Acquire) {
            return Err("chasmd is stopping".into());
        }
        let (mut pipe, writer) = std::io::pipe().map_err(|e| e.to_string())?;
        rustix::fs::fcntl_setfl(&pipe, rustix::fs::OFlags::NONBLOCK).map_err(|e| e.to_string())?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(writer)
            .process_group(0);
        chasm_core::spawn::reset_signal_mask(command);
        let mut child = chasm_core::spawn::spawn(command).map_err(|e| e.to_string())?;
        command.stderr(Stdio::null());
        let mut bytes = Vec::new();
        let until = Instant::now() + limit;
        let result = loop {
            if self.closing.load(Ordering::Acquire) {
                break Err("chasmd is stopping".into());
            }
            if Instant::now() >= until {
                break Err(format!("timed out after {}s", limit.as_secs()));
            }
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {
                    if !drain(&mut pipe, &mut bytes) {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
                Err(e) => break Err(e.to_string()),
            }
        };
        let reason = match result {
            Ok(status) if status.success() => return Ok(()),
            Ok(status) => match (status.code(), status.signal()) {
                (Some(code), _) => format!("exited with status {code}"),
                (_, Some(signal)) => format!("was killed by signal {signal}"),
                _ => status.to_string(),
            },
            Err(why) => {
                let group = -(child.id() as i32);
                // SAFETY: the unreaped child owns a separate process group.
                unsafe {
                    libc::kill(group, libc::SIGTERM);
                }
                thread::sleep(Duration::from_millis(150));
                unsafe {
                    libc::kill(group, libc::SIGKILL);
                }
                let _ = child.wait();
                why
            }
        };
        drain(&mut pipe, &mut bytes);
        script_error(reason, &bytes)
    }
}
fn script_error(reason: String, bytes: &[u8]) -> Result<(), String> {
    let excerpt: String = String::from_utf8_lossy(bytes)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    match excerpt.trim() {
        "" => Err(reason),
        detail => Err(format!("{reason} — {detail}")),
    }
}

// A descendant may keep stderr open after the script exits. Read available
// bytes without waiting for EOF, yielding periodically to check the deadline.
#[cfg(unix)]
fn drain(pipe: &mut std::io::PipeReader, kept: &mut Vec<u8>) -> bool {
    let mut buf = [0; 8192];
    for _ in 0..64 {
        match pipe.read(&mut buf) {
            Ok(0) => return false,
            Ok(n) => {
                kept.extend_from_slice(&buf[..n]);
                kept.drain(..kept.len().saturating_sub(8192));
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    true
}

/// Whose config defines a script that is to run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Definition {
    /// This chasmd's, which must still say what the call expects.
    Own,
    /// The asking app's, as the call gives it.
    Given,
}

fn context(
    shared: &Shared,
    call: &Launch,
    definition: Definition,
) -> Result<(chasm_config::Script, profile::Profile, String), String> {
    let config = shared.settings.config();
    if definition == Definition::Own && config.scripts.get(&call.name) != Some(&call.expected) {
        return Err("script definition changed".into());
    }
    let db = shared.db();
    let profile = profile::of_project_in(&db, &config, &call.worktree.project)?;
    if profile.id != call.profile
        || profile::active(&db, &config).map_err(|e| e.to_string())? != call.profile
    {
        return Err("script profile changed".into());
    }
    if !layout::origin(&db, call).map_err(|e| e.to_string())? {
        return Err("original pane is gone".into());
    }
    let dir: String = match call.binding {
        Binding::Agent { session } => db.query_row(
            "SELECT cwd FROM sessions WHERE session_id=?1 AND profile_id=?2",
            [&session.to_string(), &profile.id],
            |r| r.get(0),
        ),
        Binding::Terminal { terminal } => db.query_row(
            "SELECT coalesce(r.reported_cwd,r.launch_cwd) FROM terminals t \
             JOIN terminal_runs r ON r.terminal_id=t.terminal_id AND r.run_id=t.current_run \
             WHERE t.terminal_id=?1 AND t.closed_at IS NULL",
            [terminal.to_string()],
            |r| r.get(0),
        ),
    }
    .map_err(|e| e.to_string())?;
    Ok((call.expected.clone(), profile, dir))
}

pub(crate) fn run(shared: &Shared, call: &Launch, definition: Definition) -> Result<(), String> {
    if !shared.state().global_blockers().is_empty() {
        return Err("chasmd unavailable".into());
    }
    let (script, profile, dir) = context(shared, call, definition)?;
    let root = &call.worktree.path;
    let cwd = Path::new(root);
    let shell = terminal::shell(shared.settings.config().terminal.shell.as_deref())?;
    let cli = launch::cli_dir().ok_or("matching chasm executable unavailable")?;
    let mut env = launch::child_env(&profile, None, std::env::vars_os(), launch::shell_inherits)?;
    launch::direnv_env(shared, &profile, &mut env, cwd, "a workspace script", |k| {
        k == "SHELL" || k.starts_with("CHASM_")
    });
    strip_chasm_vars(&mut env, &profile);
    launch::managed_env(&shared.paths, &mut env, Some(root));
    if env
        .get("PATH")
        .and_then(|path| std::env::split_paths(path).next())
        != Some(cli)
    {
        return Err("cannot put matching chasm on PATH".into());
    }
    env.insert("SHELL".into(), shell.clone());
    env.insert("CHASM_PANE".into(), call.pane.to_string());
    env.insert("CHASM_WINDOW".into(), call.window.to_string());
    env.insert(
        "CHASM_PANE_DIR".into(),
        if terminal::valid_cwd(&dir) && Path::new(&dir).is_dir() {
            dir
        } else {
            root.clone()
        },
    );
    let (key, value) = match call.binding {
        Binding::Agent { session } => ("CHASM_CHAT", session.to_string()),
        Binding::Terminal { terminal } => ("CHASM_TERMINAL", terminal.to_string()),
    };
    env.insert(key.into(), value);
    // Directory setup can run user code and take time. Recheck before spawning.
    context(shared, call, definition)?;
    let mut cmd = Command::new(shell);
    let cmd_shell = cfg!(windows)
        && Path::new(cmd.get_program())
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("cmd.exe"));
    cmd.arg(if cmd_shell { "/c" } else { "-c" })
        .arg(script.command)
        .current_dir(cwd)
        .env_clear()
        .envs(env);
    shared.scripts.execute(&mut cmd, Duration::from_secs(30))
}

/// Drops every `CHASM_*` variable chasmd or a `.envrc` put in `env`, keeping
/// the profile's own [`profile::PROFILE_ENV`] as every child of a configured
/// profile has it.
fn strip_chasm_vars(env: &mut BTreeMap<String, String>, owner: &profile::Profile) {
    env.retain(|k, _| !k.starts_with("CHASM_"));
    if owner.is_configured() {
        env.insert(profile::PROFILE_ENV.to_owned(), owner.id.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_keep_only_their_profile_of_the_chasm_vars() {
        let work = profile::tests::profile("work", Path::new("/h"), false);
        let work = profile::Profile::configured(work);
        let inherited = || {
            BTreeMap::from(
                [
                    ("CHASM_CHANNEL", "x"),
                    ("CHASM_PROFILE", "envrc"),
                    ("PATH", "/bin"),
                ]
                .map(|(k, v)| (k.to_owned(), v.to_owned())),
            )
        };
        let mut env = inherited();
        strip_chasm_vars(&mut env, &work);
        let kept: Vec<_> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(kept, [("CHASM_PROFILE", "work"), ("PATH", "/bin")]);
        let mut env = inherited();
        strip_chasm_vars(&mut env, &profile::Profile::implicit());
        assert_eq!(env.keys().collect::<Vec<_>>(), ["PATH"]);
    }
    #[test]
    #[cfg(unix)]
    fn script_errors_survive_a_child_inheriting_stderr() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "sleep 1 & echo failed-to-start >&2; exit 9"]);
        let error = Running::default()
            .execute(&mut cmd, Duration::from_secs(3))
            .unwrap_err();
        assert_eq!(error, "exited with status 9 — failed-to-start");
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "kill -TERM $$"]);
        assert_eq!(
            Running::default()
                .execute(&mut cmd, Duration::from_secs(3))
                .unwrap_err(),
            "was killed by signal 15"
        );
    }

    #[test]
    #[cfg(unix)]
    fn drains_noisy_stderr_and_stops_a_stubborn_process_group() {
        let running = Running::default();
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "yes error | head -n 9000 >&2; printf '\\033last' >&2; exit 7",
        ]);
        let error = running
            .execute(&mut cmd, Duration::from_secs(5))
            .unwrap_err();
        assert!(error.ends_with("last") && !error.contains('\x1b') && error.len() < 8300);
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "trap '' TERM; sleep 60 & wait"]);
        assert!(
            running
                .execute(&mut cmd, Duration::from_millis(100))
                .unwrap_err()
                .contains("timed out")
        );
    }
}
#[cfg(all(test, windows))]
#[test]
fn shortcut_reports_stderr_and_status() {
    let mut cmd = Command::new("cmd.exe");
    use std::os::windows::process::CommandExt;
    cmd.raw_arg("/d /c echo detail 1>&2 & exit /b 7");
    assert_eq!(
        Running::default()
            .execute(&mut cmd, Duration::from_secs(10))
            .unwrap_err(),
        "exited with status 7 — detail"
    );
}
