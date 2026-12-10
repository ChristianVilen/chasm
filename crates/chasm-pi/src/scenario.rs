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

use std::io;
use std::path::{Path, PathBuf};

use chasm_fake::scenario::Scenarios;
use serde_json::Value;

/// Every scenario: its scripts, one per process started, in order. A
/// script is the concatenation of its parts: a path relative to this
/// crate, or a script line written inline.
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

pub use chasm_fake::scenario::{Step, contains, parse};

/// This crate's directory.
pub fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The scripts of scenario `name`, in process order.
pub fn scripts(name: &str) -> io::Result<Vec<String>> {
    chasm_fake::scenario::scripts(root(), SCENARIOS, name)
}

/// Writes scenario `name`'s scripts into `fake_dir` as `script-0`,
/// `script-1`, …, for `FAKE_PI_DIR`.
pub fn install(name: &str, fake_dir: &Path) -> io::Result<Vec<PathBuf>> {
    chasm_fake::scenario::install(root(), SCENARIOS, name, fake_dir)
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_scenario_and_recording_parses() {
        for (name, _) in SCENARIOS {
            for script in scripts(name).unwrap() {
                parse(&script).unwrap_or_else(|e| panic!("{name}: {e}"));
            }
        }
        for entry in std::fs::read_dir(root().join("fixtures")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "ndjson") {
                let text = std::fs::read_to_string(&path).unwrap();
                parse(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            }
        }
    }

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
