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
//! - `{"do": "sleep", "ms": N}`, `{"do": "exit", "code": N}`,
//!   `{"do": "kill"}` (die of SIGKILL, as a crash would).
//!
//! Recorded times (`t_ms`) are ignored: the client's commands pace the
//! script. Once its steps are done, the script waits for stdin to close
//! and exits 0, as `pi --mode rpc` does.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Every scenario: its scripts, one per process started, in order. A
/// script is the concatenation of its parts: a path relative to this
/// crate, or a script line written inline.
pub const SCENARIOS: &[(&str, &[&[&str]])] = &[
    ("simple-turn", &[&["scenarios/simple-turn.ndjson"]]),
    ("choose", &[&["scenarios/choose.ndjson"]]),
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

/// One step of a script.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Expect { msg: Value, contains: Option<Value> },
    Emit(Value),
    EmitRaw(String),
    Sleep(u64),
    Exit(i32),
    Kill,
}

/// This crate's directory.
pub fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The scripts of scenario `name`, in process order.
pub fn scripts(name: &str) -> io::Result<Vec<String>> {
    let (_, scripts) = SCENARIOS
        .iter()
        .find(|(n, _)| *n == name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no scenario {name}")))?;
    scripts
        .iter()
        .map(|parts| {
            let mut script = String::new();
            for part in *parts {
                if part.starts_with('{') {
                    script.push_str(part);
                    script.push('\n');
                } else {
                    script.push_str(&std::fs::read_to_string(root().join(part))?);
                    if !script.ends_with('\n') {
                        script.push('\n');
                    }
                }
            }
            Ok(script)
        })
        .collect()
}

/// Writes scenario `name`'s scripts into `fake_dir` as `script-0`,
/// `script-1`, …, for `FAKE_PI_DIR`.
pub fn install(name: &str, fake_dir: &Path) -> io::Result<Vec<PathBuf>> {
    scripts(name)?
        .into_iter()
        .enumerate()
        .map(|(n, script)| {
            let path = fake_dir.join(format!("script-{n}"));
            std::fs::write(&path, script)?;
            Ok(path)
        })
        .collect()
}

/// A script's steps. Blank lines are skipped.
pub fn parse(script: &str) -> Result<Vec<Step>, String> {
    script
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(n, line)| step(line).map_err(|e| format!("line {}: {e}", n + 1)))
        .collect()
}

fn step(line: &str) -> Result<Step, String> {
    let v: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
    if let Some(action) = v["do"].as_str() {
        let needs = || format!("{action} needs a number");
        return Ok(match action {
            "sleep" => Step::Sleep(v["ms"].as_u64().ok_or_else(needs)?),
            "exit" => Step::Exit(
                v["code"]
                    .as_i64()
                    .and_then(|c| i32::try_from(c).ok())
                    .ok_or_else(needs)?,
            ),
            "kill" => Step::Kill,
            _ => return Err(format!("unknown directive {action}")),
        });
    }
    let msg = v.get("msg").cloned().ok_or("no msg")?;
    match v["dir"].as_str() {
        Some("in") => Ok(Step::Expect {
            msg,
            contains: v.get("match").cloned(),
        }),
        Some("out") => match msg.as_object().filter(|o| o.len() == 1) {
            Some(obj) if let Some(Value::String(raw)) = obj.get("raw") => {
                Ok(Step::EmitRaw(raw.clone()))
            }
            _ => Ok(Step::Emit(msg)),
        },
        _ => Err("dir is neither in nor out".into()),
    }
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

/// Whether `value` holds everything `pattern` does: the same scalars, and
/// objects with at least the pattern's keys, recursively. Arrays compare
/// element by element and must be as long.
pub fn contains(value: &Value, pattern: &Value) -> bool {
    match (value, pattern) {
        (Value::Object(v), Value::Object(p)) => p
            .iter()
            .all(|(k, pv)| v.get(k).is_some_and(|vv| contains(vv, pv))),
        (Value::Array(v), Value::Array(p)) => {
            v.len() == p.len() && v.iter().zip(p).all(|(v, p)| contains(v, p))
        }
        _ => value == pattern,
    }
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

    #[test]
    fn contains_is_a_recursive_subset() {
        let v = json!({"a": 1, "b": {"c": [1, {"d": 2, "e": 3}]}});
        assert!(contains(&v, &json!({"b": {"c": [1, {"d": 2}]}})));
        assert!(!contains(&v, &json!({"b": {"c": [1]}})));
        assert!(!contains(&v, &json!({"a": 2})));
    }
}
