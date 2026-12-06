//! The scripts `fake-agy` plays, and the checked-in scenarios.
//!
//! A script is NDJSON in the recordings' own format (see
//! `fixtures/README.md`), so a recording of the real agy is a script as
//! it stands. Each line is one step:
//!
//! - `{"dir": "in", "msg": M}`: read one message from stdin and require it
//!   to be like `M`. A request or notification must have `M`'s method and
//!   the session ID `M`'s params name, and an `initialize` must offer any
//!   elicitation capabilities `M` does, as they change what agy sends; a
//!   request's ID is bound to `M`'s, so a reply in the script answers the
//!   ID the client actually used. A response must answer `M`'s ID (the
//!   agent's own) the way `M` does: with a result holding at least `M`'s
//!   fields, or with an error of `M`'s code. Other params aren't compared,
//!   unless the line has `"match": P`, a JSON value the message must
//!   contain.
//! - `{"dir": "out", "msg": M}`: print `M`, with a response's ID mapped to
//!   the one the client used. `{"dir": "out", "msg": {"raw": "text"}}`
//!   prints `text` as is, as a line that isn't JSON.
//! - `{"do": "sleep", "ms": N}`, `{"do": "exit", "code": N}`,
//!   `{"do": "kill"}` (die of SIGKILL, as a crash would).
//!
//! Recorded times (`t_ms`) are ignored: the client's messages pace the
//! script. Once its steps are done, the script waits for stdin to close
//! and exits 0, as `agy acp` does.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Every scenario: its scripts, one per process started, in order. A
/// script is the concatenation of its parts: a path relative to this
/// crate, or a script line written inline.
pub const SCENARIOS: &[(&str, &[&[&str]])] = &[
    ("simple-turn", &[&["scenarios/simple-turn.ndjson"]]),
    ("tool-run", &[&["fixtures/skip-tool-run.ndjson"]]),
    ("approval-allow", &[&["fixtures/tool-run-allow.ndjson"]]),
    ("approval-deny", &[&["fixtures/approval-deny.ndjson"]]),
    ("approval-always", &[&["scenarios/approval-always.ndjson"]]),
    ("question", &[&["fixtures/question-form.ndjson"]]),
    ("cancel-mid-tool", &[&["fixtures/cancel-mid-tool.ndjson"]]),
    ("steer", &[&["fixtures/steer.ndjson"]]),
    (
        "resume",
        &[&["fixtures/resume-1.ndjson"], &["fixtures/resume-2.ndjson"]],
    ),
    ("resume-not-found", &[&["fixtures/resume-not-found.ndjson"]]),
    (
        "crash-mid-turn",
        &[
            &["fixtures/crash-resume-1.ndjson", r#"{"do": "kill"}"#],
            &["fixtures/crash-resume-2.ndjson"],
        ],
    ),
    ("unknown-update", &[&["scenarios/unknown-update.ndjson"]]),
    (
        "unsupported-request",
        &[&["scenarios/unsupported-request.ndjson"]],
    ),
    ("signed-out", &[&["scenarios/signed-out.ndjson"]]),
    ("old-version", &[&["scenarios/old-version.ndjson"]]),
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
/// `script-1`, …, for `FAKE_AGY_DIR`.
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
    fn steps_read_as_written() {
        assert_eq!(
            parse(r#"{"dir": "out", "msg": {"raw": "hi"}}"#),
            Ok(vec![Step::EmitRaw("hi".into())])
        );
        assert_eq!(
            parse(r#"{"dir": "out", "msg": {"other": 1}}"#),
            Ok(vec![Step::Emit(json!({"other": 1}))])
        );
        assert_eq!(
            parse("{\"do\": \"exit\", \"code\": 3}\n\n{\"do\": \"kill\"}"),
            Ok(vec![Step::Exit(3), Step::Kill])
        );
        assert!(parse(r#"{"do": "sleep", "ms": -1}"#).is_err());
    }

    #[test]
    fn contains_is_a_recursive_subset() {
        let v = json!({"a": 1, "b": {"c": [1, {"d": 2, "e": 3}]}});
        assert!(contains(&v, &json!({"b": {"c": [1, {"d": 2}]}})));
        assert!(!contains(&v, &json!({"b": {"c": [1]}})));
        assert!(!contains(&v, &json!({"a": 2})));
        assert!(!contains(&v, &json!({"z": null})));
    }
}
