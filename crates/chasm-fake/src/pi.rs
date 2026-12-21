//! The scripts `fake-pi` plays, and the checked-in scenarios.
//!
//! A script is NDJSON in the recordings' own format (see
//! `fixtures/README.md`), so a recording of the real Pi is a script as it
//! stands. Each line is one step:
//!
//! - `{"dir": "in", "msg": M}`: read one command from stdin and require it
//!   to be of `M`'s `type`. A command's ID is bound to `M`'s, so a
//!   response in the script answers the ID the client actually used. An
//!   `extension_ui_response` must answer `M`'s dialog the way `M` does:
//!   with its `value`, `confirmed` or `cancelled`. Other fields aren't
//!   compared, unless the line has `"match": P`, a JSON value the command
//!   must contain.
//! - `{"dir": "out", "msg": M}`: print `M`, with a response's ID mapped to
//!   the one the client used. `{"dir": "out", "msg": {"raw": "text"}}`
//!   prints `text` as is, as a line that isn't JSON.
//! - `{"do": "sleep", "ms": N}`, `{"do": "wait", "file": NAME}` (block
//!   until the test creates `NAME` in `FAKE_PI_DIR`), `{"do": "exit",
//!   "code": N}`, `{"do": "kill"}` (die of SIGKILL, as a crash would).
//!
//! Recorded times (`t_ms`) are ignored: the client's commands pace the
//! script. Once its steps are done, the script waits for stdin to close
//! and exits 0, as `pi --mode rpc` does.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::locate::cargo_bin;
use crate::run::Dialect;
use crate::scenario::Scenarios;
use serde_json::{Value, json};

/// Every scenario: its scripts, one per process started, in order. A
/// script is the concatenation of its parts: a path relative to
/// `chasm-pi`'s directory, or a script line written inline.
pub const SCENARIOS: Scenarios = &[
    ("simple-turn", &[&["scenarios/simple-turn.ndjson"]]),
    ("choose", &[&["scenarios/choose.ndjson"]]),
    ("choose-first", &[&["scenarios/choose-first.ndjson"]]),
    ("tool-run", &[&["fixtures/tool-run.ndjson"]]),
    ("abort", &[&["fixtures/abort.ndjson"]]),
    ("steer-model", &[&["fixtures/steer-model.ndjson"]]),
    ("dialogs", &[&["fixtures/dialogs.ndjson"]]),
    (
        "resume",
        &[
            &["scenarios/resume-1.ndjson"],
            &["scenarios/resume-2.ndjson"],
        ],
    ),
    (
        "crash-mid-turn",
        &[
            &["scenarios/crash-1.ndjson", r#"{"do": "kill"}"#],
            &["scenarios/resume-2.ndjson"],
        ],
    ),
    ("model-error", &[&["scenarios/model-error.ndjson"]]),
    ("prompt-refused", &[&["scenarios/prompt-refused.ndjson"]]),
    ("unknown-event", &[&["scenarios/unknown-event.ndjson"]]),
    (
        "interrupt-dialog",
        &[&["scenarios/interrupt-dialog.ndjson"]],
    ),
];

pub use crate::scenario::{Step, contains, parse};

/// The directory of `chasm-pi`, which holds the scripts' recordings.
pub fn root() -> PathBuf {
    crate::locate::workspace().join("crates/chasm-pi")
}

/// The scripts of scenario `name`, in process order.
pub fn scripts(name: &str) -> io::Result<Vec<String>> {
    crate::scenario::scripts(&root(), SCENARIOS, name)
}

/// Writes scenario `name`'s scripts into `fake_dir` as `script-0`,
/// `script-1`, …, for `FAKE_PI_DIR`.
pub fn install(name: &str, fake_dir: &Path) -> io::Result<Vec<PathBuf>> {
    crate::scenario::install(&root(), SCENARIOS, name, fake_dir)
}

/// Whether the client's `received` command is the one the script expects.
pub fn matches(expected: &Value, received: &Value) -> Result<(), String> {
    let kind = &expected["type"];
    if received["type"] != *kind {
        return Err(format!("expected a {kind} command"));
    }
    if kind == "extension_ui_response" {
        if received["id"] != expected["id"] {
            return Err(format!("expected an answer to dialog {}", expected["id"]));
        }
        for key in ["value", "confirmed", "cancelled"] {
            if expected.get(key) != received.get(key) {
                return Err(format!("expected {key} {:?}", expected.get(key)));
            }
        }
    } else if expected.get("id").is_some() && !received["id"].is_string() {
        return Err("expected the command to have an ID".into());
    }
    Ok(())
}

/// Environment variable naming a prebuilt `fake-pi` to use instead of
/// building one.
pub const FAKE_PI_ENV: &str = "CHASM_FAKE_PI";

/// Path of an up-to-date `fake-pi` binary, for tests in other crates.
pub fn fake_pi() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| cargo_bin("chasm-fake", "fake-pi", FAKE_PI_ENV))
}

/// `fake-pi`: `pi --mode rpc`'s commands, which also answers
/// `get_commands` for a probe.
pub const DIALECT: Dialect = Dialect {
    name: "fake-pi",
    dir_env: "FAKE_PI_DIR",
    matches,
    // Answers to an extension dialog carry the dialog's ID, not a request's.
    is_request: |msg| msg["type"] != "extension_ui_response",
    is_reply: |msg| msg["type"] == "response",
    probe,
    signed_out: "Not logged in",
};

/// Answers as a process started only to list commands does.
fn probe() {
    let mut stdout = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap_or_default();
        if request["type"] == "get_available_models" {
            let models = json!([
                {"provider": "openai", "id": "gpt-6.2-sol", "name": "GPT-6.2 Sol",
                 "reasoning": true},
                {"provider": "local", "id": "tiny", "name": "Tiny", "reasoning": false},
            ]);
            let response = json!({"id": request["id"], "type": "response",
                "command": "get_available_models", "success": true,
                "data": {"models": models}});
            writeln!(stdout, "{response}").unwrap();
            stdout.flush().unwrap();
            continue;
        }
        if request["type"] != "get_commands" {
            continue;
        }
        let commands = json!([
            {"name": "review", "description": "Review the diff", "source": "prompt",
             "sourceInfo": {"scope": "user"}},
            {"name": "skill:lint", "description": "Lint the project", "source": "skill",
             "sourceInfo": {"scope": "project"}},
        ]);
        let response = json!({"id": request["id"], "type": "response",
            "command": "get_commands", "success": true, "data": {"commands": commands}});
        writeln!(stdout, "{response}").unwrap();
        stdout.flush().unwrap();
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn commands_match_by_type_and_dialog_answers_by_value() {
        let prompt = json!({"id": "a", "type": "prompt"});
        assert!(
            matches(
                &prompt,
                &json!({"id": "chasm-1", "type": "prompt", "message": "x"})
            )
            .is_ok()
        );
        assert!(matches(&prompt, &json!({"type": "prompt"})).is_err());
        assert!(matches(&prompt, &json!({"id": "a", "type": "abort"})).is_err());
        let answer = json!({"type": "extension_ui_response", "id": "d", "value": "Blue"});
        assert!(matches(&answer, &answer).is_ok());
        let other = json!({"type": "extension_ui_response", "id": "d", "value": "Red"});
        assert!(matches(&answer, &other).is_err());
        let cancelled = json!({"type": "extension_ui_response", "id": "d", "cancelled": true});
        assert!(matches(&answer, &cancelled).is_err());
    }
}
