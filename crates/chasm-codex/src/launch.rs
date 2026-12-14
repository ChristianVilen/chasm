//! How chasm starts `codex app-server`.

use chasm_model::AgentMode;

/// Overrides the `codex` binary chasm runs, as `CHASM_CLAUDE_BIN` does
/// Claude's.
pub const BIN_ENV: &str = "CHASM_CODEX_BIN";

/// The binary chasm runs without [`BIN_ENV`].
pub const DEFAULT_BIN: &str = "codex";

/// The longest Codex thread ID chasm takes. Codex's own are UUIDs.
const MAX_THREAD_ID: usize = 64;

/// The arguments after the binary. Codex loads the user's own config,
/// skills and hooks as its terminal UI would; chasm only overrides, for
/// this process, whether it asks before running commands and edits
/// outside its sandbox (`ask_approvals`) or runs them unsandboxed without
/// asking. Nothing is written to the user's config.
pub fn args(ask_approvals: bool) -> Vec<String> {
    let modes = modes(ask_approvals);
    vec![
        "app-server".to_owned(),
        "-c".to_owned(),
        format!("approval_policy=\"{}\"", modes.policy),
        "-c".to_owned(),
        format!("sandbox_mode=\"{}\"", modes.launch_sandbox),
    ]
}

pub(crate) struct Modes {
    pub policy: &'static str,
    pub launch_sandbox: &'static str,
}

/// What a turn of a session in `mode` is given: its approval policy,
/// sandbox and who reviews its requests to leave the sandbox. A mode
/// Codex lacks asks, as [`AgentMode::Default`] does.
pub(crate) struct Turn {
    pub policy: &'static str,
    pub sandbox: &'static str,
    pub reviewer: &'static str,
}

pub(crate) fn turn(mode: AgentMode) -> Turn {
    let (policy, sandbox, reviewer) = match mode {
        AgentMode::Bypass => ("never", "dangerFullAccess", "user"),
        AgentMode::AcceptEdits => ("on-request", "workspaceWrite", "user"),
        AgentMode::Auto => ("on-request", "workspaceWrite", "auto_review"),
        AgentMode::Default | AgentMode::Plan => ("on-request", "readOnly", "user"),
    };
    Turn {
        policy,
        sandbox,
        reviewer,
    }
}

/// The mode a turn given `params` (`approvalPolicy`, `sandboxPolicy` and
/// `approvalsReviewer`) runs in; `None` for an approval policy chasm
/// doesn't give.
pub(crate) fn turn_mode(params: &serde_json::Value) -> Option<AgentMode> {
    let writes = params["sandboxPolicy"]["type"] == "workspaceWrite";
    match params["approvalPolicy"].as_str()? {
        "never" => Some(AgentMode::Bypass),
        "on-request" if writes && params["approvalsReviewer"] == "auto_review" => {
            Some(AgentMode::Auto)
        }
        "on-request" if writes => Some(AgentMode::AcceptEdits),
        "on-request" => Some(AgentMode::Default),
        _ => None,
    }
}

/// How a run launches and opens its thread. Any mode but bypassing
/// permissions opens it read-only: Codex can start a turn of its own on
/// opening a thread (an active goal's), before chasm's first turn gives
/// the session's mode, and that turn must not get more than chasm's would.
pub(crate) fn modes(ask_approvals: bool) -> Modes {
    if ask_approvals {
        Modes {
            policy: "on-request",
            launch_sandbox: "read-only",
        }
    } else {
        Modes {
            policy: "never",
            launch_sandbox: "danger-full-access",
        }
    }
}

/// The arguments, after the binary, of a one-shot `codex exec` answering
/// `prompt` with `model`, else Codex's default: its final message is
/// written to stdout. No session is kept and neither `config.toml` (its
/// MCP servers, hooks and plugins) nor rules are read; the login still
/// is, from `CODEX_HOME`. It runs read-only, with low reasoning effort.
pub fn exec_args(model: Option<&str>, prompt: &str) -> Vec<String> {
    let mut args: Vec<String> = [
        "exec",
        "--ephemeral",
        "--ignore-user-config",
        "--ignore-rules",
        "--skip-git-repo-check",
        "--sandbox",
        "read-only",
        "-c",
        "model_reasoning_effort=\"low\"",
    ]
    .map(str::to_owned)
    .into();
    if let Some(model) = model {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    args.push(prompt.to_owned());
    args
}

/// Whether `id` is a thread ID chasm writes back to Codex: letters, digits
/// and `-`, starting and ending with a letter or digit.
pub fn valid_thread_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    let edge = |b: Option<&u8>| b.is_some_and(u8::is_ascii_alphanumeric);
    id.len() <= MAX_THREAD_ID
        && edge(bytes.first())
        && edge(bytes.last())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_ids_are_the_ones_codex_makes() {
        for id in ["a", "01a24def-bd19-7ba1-b239-cfdfe316bbf7"] {
            assert!(valid_thread_id(id), "{id}");
        }
        for id in ["", "-a", "a-", "a b", "a/b", "a.b", &"a".repeat(65)] {
            assert!(!valid_thread_id(id), "{id}");
        }
    }

    #[test]
    fn a_one_shot_exec_keeps_nothing_and_reads_only_the_login() {
        let args = exec_args(None, "hi");
        assert_eq!(
            args[..5],
            [
                "exec",
                "--ephemeral",
                "--ignore-user-config",
                "--ignore-rules",
                "--skip-git-repo-check"
            ]
        );
        assert!(!args.contains(&"--model".to_owned()));
        assert_eq!(args.last().unwrap(), "hi");
        let args = exec_args(Some("gpt-6-luna"), "hi");
        assert_eq!(args[args.len() - 3..], ["--model", "gpt-6-luna", "hi"]);
    }

    #[test]
    fn approvals_choose_the_policy_and_sandbox() {
        assert_eq!(
            args(true),
            [
                "app-server",
                "-c",
                "approval_policy=\"on-request\"",
                "-c",
                "sandbox_mode=\"read-only\""
            ]
        );
        assert_eq!(args(false)[2], "approval_policy=\"never\"");
        assert_eq!(args(false)[4], "sandbox_mode=\"danger-full-access\"");
    }
}
