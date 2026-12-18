//! The script format the fake agents play: NDJSON, one step per line.
//!
//! Each line is `{"dir": "in", "msg": M}` (the agent reads a message
//! from the client), `{"dir": "out", "msg": M}` (it prints one;
//! `{"raw": "text"}` prints `text` as is), or a directive: `{"do":
//! "sleep", "ms": N}`, `{"do": "wait", "file": NAME}` (block until the file
//! `NAME` exists in the fake's directory, which a test creates to let the
//! script go on), `{"do": "exit", "code": N}`, `{"do": "kill"}`. An
//! `in` line may carry `"match": P`, a JSON value the message must
//! contain. An optional `"respond": {"method": result}` on an `in` line
//! answers matching JSON-RPC requests while waiting for that message.
//! What an `in` message must be like is each agent's own rule.

use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// An adapter's scenarios: each one's name and its scripts, one per
/// process started, in order. A script is the concatenation of its parts:
/// a path relative to the adapter's crate, or a script line written inline.
pub type Scenarios = &'static [(&'static str, &'static [&'static [&'static str]])];

/// One step of a script.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Expect {
        msg: Value,
        contains: Option<Value>,
        respond: serde_json::Map<String, Value>,
    },
    Emit(Value),
    EmitRaw(String),
    Sleep(u64),
    Wait(String),
    Exit(i32),
    Kill,
}

/// The scripts of scenario `name` of `scenarios`, in process order, with
/// parts' paths relative to `root`.
pub fn scripts(root: &Path, scenarios: Scenarios, name: &str) -> io::Result<Vec<String>> {
    let (_, scripts) = scenarios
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
                    script.push_str(&std::fs::read_to_string(root.join(part))?);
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
/// `script-1`, …
pub fn install(
    root: &Path,
    scenarios: Scenarios,
    name: &str,
    fake_dir: &Path,
) -> io::Result<Vec<PathBuf>> {
    scripts(root, scenarios, name)?
        .into_iter()
        .enumerate()
        .map(|(n, script)| {
            let path = fake_dir.join(format!("script-{n}"));
            std::fs::write(&path, script)?;
            Ok(path)
        })
        .collect()
}

/// Takes the lowest process number not yet taken in `dir` under `prefix`,
/// by creating the file `{prefix}-{n}`.
pub fn claim(dir: &Path, prefix: &str) -> Result<usize, String> {
    for n in 0.. {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(format!("{prefix}-{n}")))
        {
            Ok(_) => return Ok(n),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("claiming a script in {}: {err}", dir.display())),
        }
    }
    unreachable!()
}

/// How long a script may wait for a file before the fake gives up.
pub const WAIT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

/// Blocks until the file `name` exists in `dir`: a [`Step::Wait`].
pub fn wait_for(dir: &Path, name: &str) {
    let deadline = std::time::Instant::now() + WAIT_DEADLINE;
    while !dir.join(name).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {name} in {}",
            dir.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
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
            "wait" => Step::Wait(
                v["file"]
                    .as_str()
                    .ok_or("wait needs a file name")?
                    .to_owned(),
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
            respond: match v.get("respond") {
                None => Default::default(),
                Some(Value::Object(map)) => map.clone(),
                Some(_) => return Err("respond needs an object".into()),
            },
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

    #[test]
    fn claims_count_up() {
        let dir = std::env::temp_dir().join(format!("chasm-fake-claim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(claim(&dir, "p").unwrap(), 0);
        assert_eq!(claim(&dir, "p").unwrap(), 1);
        assert_eq!(claim(&dir, "q").unwrap(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
