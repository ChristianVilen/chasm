//! Runs an agent once for an answer on its stdout, as titles and watches
//! ask one.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chasm_catalog::proc::Run;

/// The most of a failed call's output its error quotes, in characters.
const MAX_REASON: usize = 200;

/// A one-shot agent's answer ([`ask`]).
pub(crate) struct Answer {
    /// Its stdout, up to the cap.
    pub stdout: Vec<u8>,
    /// It went past the cap, so `stdout` is only its start.
    pub truncated: bool,
    /// It reached its end of file, so `stdout` is all of it up to the cap.
    pub eof: bool,
}

/// Why [`ask`] has no answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AskError {
    /// The program didn't start.
    Start(String),
    /// It failed: its exit status and [`reason`].
    Failed(String),
    TimedOut,
    /// `stop` was set.
    Stopped,
}

impl std::fmt::Display for AskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AskError::Start(e) | AskError::Failed(e) => f.write_str(e),
            AskError::TimedOut => f.write_str("no answer in time"),
            AskError::Stopped => f.write_str("stopped"),
        }
    }
}

/// A program to [`ask`], and how.
pub(crate) struct Ask<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    /// All of its environment.
    pub env: &'a BTreeMap<String, String>,
    /// The directory it runs in.
    pub dir: &'a Path,
    pub timeout: Duration,
    /// The most bytes of its stdout kept.
    pub cap: usize,
    /// Set to stop it.
    pub stop: &'a AtomicBool,
    /// Also stops it once its output passes `cap`, and kills what is left
    /// of its process group when it exits.
    pub strict: bool,
}

/// Runs a one-shot agent with no stdin, in a process group of its own: its
/// stdout, if it succeeded within its timeout. The group is killed at the
/// deadline, once `stop` is set, and if this thread unwinds.
pub(crate) fn ask(ask: Ask<'_>) -> Result<Answer, AskError> {
    let Ask {
        program,
        args,
        env,
        dir,
        timeout,
        cap,
        stop,
        strict,
    } = ask;
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(env)
        .current_dir(dir)
        .stdin(Stdio::null());
    chasm_core::spawn::reset_signal_mask(&mut command);
    let mut run = Run::spawn(&mut command, cap)
        .map_err(|e| AskError::Start(format!("cannot start {program}: {e}")))?;
    if strict {
        run.stop_at_cap();
        run.kill_group_at_exit();
    }
    #[cfg(test)]
    let timeout = test_limit::started(timeout);
    let status = run
        .wait_until(timeout, stop)
        .map_err(|e| AskError::Failed(e.to_string()))?;
    match status {
        Some(status) if status.success() => Ok(Answer {
            stdout: std::mem::take(&mut run.stdout),
            truncated: run.stdout_truncated,
            eof: run.stdout_eof,
        }),
        Some(status) => {
            let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
            Err(AskError::Failed(format!(
                "{status}: {}",
                reason(&run.log().text, &stdout)
            )))
        }
        None if stop.load(Ordering::Acquire) => Err(AskError::Stopped),
        // Stopped at the cap.
        None if strict && run.stdout_truncated => Ok(Answer {
            stdout: std::mem::take(&mut run.stdout),
            truncated: true,
            eof: false,
        }),
        None => Err(AskError::TimedOut),
    }
}

/// Lets a test decide when a started program's time runs out, so that how
/// fast the machine starts programs doesn't.
#[cfg(test)]
pub(crate) mod test_limit {
    use std::cell::RefCell;
    use std::time::Duration;

    type Limit = Box<dyn FnMut(Duration) -> Duration>;

    thread_local! {
        static LIMIT: RefCell<Option<Limit>> = const { RefCell::new(None) };
    }

    /// Runs `f`, asking `limit` about each program that a check or a
    /// one-shot call starts on this thread: given the time the program has
    /// left, how long it gets.
    pub(crate) fn with<R>(
        limit: impl FnMut(Duration) -> Duration + 'static,
        f: impl FnOnce() -> R,
    ) -> R {
        LIMIT.set(Some(Box::new(limit)));
        let out = f();
        LIMIT.set(None);
        out
    }

    pub(crate) fn started(left: Duration) -> Duration {
        LIMIT.with_borrow_mut(|limit| limit.as_mut().map_or(left, |limit| limit(left)))
    }
}

/// Why a call failed, from its output: the last line of its stderr, else
/// of its stdout, where `claude -p` writes an error such as not being
/// signed in. Cut to [`MAX_REASON`] characters.
pub(crate) fn reason(stderr: &str, stdout: &str) -> String {
    let last = |text: &str| {
        text.lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_owned)
    };
    let line = last(stderr)
        .or_else(|| last(stdout))
        .unwrap_or_else(|| "no output".to_owned());
    chasm_model::shorten(&line, MAX_REASON)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_call_is_explained_by_its_stderr_else_its_stdout() {
        assert_eq!(reason("warn\nboom\n\n", "Not logged in"), "boom");
        assert_eq!(
            reason("", "Not logged in · Please run /login\n"),
            "Not logged in · Please run /login"
        );
        assert_eq!(reason(" \n", ""), "no output");
        assert!(reason("", &"x".repeat(1000)).chars().count() <= MAX_REASON + 1);
    }
}
