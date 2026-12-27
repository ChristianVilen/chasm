//! What chasmd knows of a session for a bug report: its identity, where
//! its agent and chasm keep its files, and its runs. Paths and ids only;
//! no environment values, tokens or file contents.

use std::fmt::Write as _;
use std::path::PathBuf;

use chasm_model::{Harness, SessionId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session: SessionId,
    pub title: Option<String>,
    pub harness: Harness,
    /// The version the harness's CLI reported in its latest run.
    pub harness_version: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub effort: Option<String>,
    pub project: Option<String>,
    pub worktree: Option<PathBuf>,
    pub branch: Option<String>,
    /// The session or thread id the harness knows it by.
    pub harness_session: Option<String>,
    pub transcript: Option<PathBuf>,
    /// Latest first.
    pub runs: Vec<RunInfo>,
    /// The configuration directory the latest run's harness used.
    pub config_dir: Option<PathBuf>,
    /// The names, never the values, of the variables direnv gave the latest
    /// run, empty if none; `None` before a run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direnv: Option<Vec<String>>,
    pub channel: String,
    /// chasmd's build.
    pub build: String,
    pub socket: PathBuf,
    pub data_dir: PathBuf,
    /// chasmd's log file, or the command that shows its log where systemd
    /// keeps it.
    pub daemon_log: String,
    /// The latest run's spool of its agent's output, which chasm reads the
    /// session's events from; the session's directory before a run.
    pub event_log: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunInfo {
    pub run: String,
    /// The session's current run.
    pub current: bool,
    pub pid: Option<i32>,
    /// What chasmd knows of the run's process, in a few words.
    pub state: String,
}

/// Runs a [`SessionInfo`] lists at most.
pub const INFO_RUNS: usize = 10;

impl SessionInfo {
    /// One fact per line, `key: value`; a fact chasmd doesn't know says
    /// `unknown`.
    pub fn to_lines(&self) -> String {
        let mut out = String::new();
        let mut line = |key: &str, value: Option<&str>| {
            let _ = writeln!(out, "{key}: {}", one_line(value.unwrap_or("unknown")));
        };
        let path = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string());
        line("session", Some(&self.session.to_string()));
        line("title", self.title.as_deref());
        let harness = match &self.harness_version {
            Some(v) => format!("{} {v}", self.harness.as_str()),
            None => self.harness.as_str().to_owned(),
        };
        line("harness", Some(&harness));
        line("model", self.model.as_deref());
        line("mode", self.mode.as_deref());
        line("effort", self.effort.as_deref());
        line("project", self.project.as_deref());
        line("worktree", path(&self.worktree).as_deref());
        line("branch", self.branch.as_deref());
        line("harness session", self.harness_session.as_deref());
        line("transcript", path(&self.transcript).as_deref());
        let runs: Vec<String> = (self.runs.iter())
            .map(|r| {
                let mut run = r.run.clone();
                if r.current {
                    run.push_str(" (current");
                    if let Some(pid) = r.pid {
                        let _ = write!(run, ", pid {pid}");
                    }
                    let _ = write!(run, ", {})", r.state);
                }
                run
            })
            .collect();
        let runs = match runs.is_empty() {
            true => "none".to_owned(),
            false => runs.join(", "),
        };
        line("runs", Some(&runs));
        line("config dir", path(&self.config_dir).as_deref());
        // Names only: the values may be secrets.
        let direnv = self.direnv.as_ref().map(|keys| match keys.is_empty() {
            true => "none".to_owned(),
            false => keys.join(", "),
        });
        line("direnv variables", direnv.as_deref());
        line("channel", Some(&self.channel));
        line("chasm build", Some(&self.build));
        line("chasmd socket", Some(&self.socket.display().to_string()));
        line("data dir", Some(&self.data_dir.display().to_string()));
        line("chasmd log", Some(&self.daemon_log));
        line("event log", Some(&self.event_log.display().to_string()));
        out
    }
}

/// `value` on one line: control characters, a newline among them, as
/// their escapes.
fn one_line(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            true => out.extend(c.escape_default()),
            false => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> SessionInfo {
        SessionInfo {
            session: "01JABCDEFGHJKMNPQRSTVWXYZ0".parse().unwrap(),
            title: Some("fix the login form".into()),
            harness: Harness::Claude,
            harness_version: Some("2.1.325".into()),
            model: Some("claude-haiku-5-5".into()),
            mode: Some("default".into()),
            effort: None,
            project: Some("acme".into()),
            worktree: Some("/work/acme__worktrees/login".into()),
            branch: Some("feature/login".into()),
            harness_session: Some("fedeaf18-f0c2-4c14-8aaa-5ce3f88da327".into()),
            transcript: Some("/home/u/.claude/projects/-work-acme/fedeaf18.jsonl".into()),
            runs: vec![
                RunInfo {
                    run: "3".into(),
                    current: true,
                    pid: Some(4242),
                    state: "running".into(),
                },
                RunInfo {
                    run: "2".into(),
                    current: false,
                    pid: Some(4100),
                    state: "exited 0".into(),
                },
            ],
            config_dir: Some("/home/u/.claude".into()),
            direnv: Some(vec!["GH_HOST".into(), "PATH".into()]),
            channel: "dev".into(),
            build: "abc1234".into(),
            socket: "/tmp/chasm-501/dev/chasmd.sock".into(),
            data_dir: "/home/u/.chasm/dev".into(),
            daemon_log: "/home/u/.chasm/dev/chasmd.log".into(),
            event_log: "/home/u/.chasm/dev/sessions/0190a0b0".into(),
        }
    }

    #[test]
    fn lists_one_fact_per_line_with_the_current_run_s_process() {
        assert_eq!(
            info().to_lines(),
            "session: 01JABCDEFGHJKMNPQRSTVWXYZ0\n\
             title: fix the login form\n\
             harness: claude 2.1.325\n\
             model: claude-haiku-5-5\n\
             mode: default\n\
             effort: unknown\n\
             project: acme\n\
             worktree: /work/acme__worktrees/login\n\
             branch: feature/login\n\
             harness session: fedeaf18-f0c2-4c14-8aaa-5ce3f88da327\n\
             transcript: /home/u/.claude/projects/-work-acme/fedeaf18.jsonl\n\
             runs: 3 (current, pid 4242, running), 2\n\
             config dir: /home/u/.claude\n\
             direnv variables: GH_HOST, PATH\n\
             channel: dev\n\
             chasm build: abc1234\n\
             chasmd socket: /tmp/chasm-501/dev/chasmd.sock\n\
             data dir: /home/u/.chasm/dev\n\
             chasmd log: /home/u/.chasm/dev/chasmd.log\n\
             event log: /home/u/.chasm/dev/sessions/0190a0b0\n"
        );
    }

    #[test]
    fn a_session_without_runs_says_so() {
        let mut info = info();
        info.runs.clear();
        info.harness_version = None;
        let lines = info.to_lines();
        assert!(lines.contains("\nruns: none\n"), "{lines}");
        assert!(lines.contains("\nharness: claude\n"), "{lines}");
    }

    #[test]
    fn a_value_stays_on_its_line() {
        let mut info = info();
        info.title = Some("one\nbranch: forged".into());
        let lines = info.to_lines();
        assert!(lines.contains("\ntitle: one\\nbranch: forged\n"), "{lines}");
        assert_eq!(lines.lines().count(), 20);
    }
}
