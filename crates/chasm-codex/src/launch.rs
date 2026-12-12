//! How chasm starts `codex app-server`.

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
    pub turn_sandbox: &'static str,
}

pub(crate) fn modes(ask_approvals: bool) -> Modes {
    if ask_approvals {
        Modes {
            policy: "on-request",
            launch_sandbox: "read-only",
            turn_sandbox: "readOnly",
        }
    } else {
        Modes {
            policy: "never",
            launch_sandbox: "danger-full-access",
            turn_sandbox: "dangerFullAccess",
        }
    }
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
