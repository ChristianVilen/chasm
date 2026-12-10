//! The scripts `fake-codex` plays, and the checked-in scenarios.
//!
//! A script is NDJSON in the recordings' own format (see
//! `fixtures/README.md`), so a recording of the real Codex is a script as
//! it stands. Each line is one step:
//!
//! - `{"dir": "in", "msg": M}`: read one message from stdin and require it
//!   to be like `M`: a request or notification of `M`'s `method`, or, for
//!   an `M` without one, the answer to Codex's request `M.id`, with `M`'s
//!   `decision`, or an error if `M` is one. A request's ID is bound to
//!   `M`'s, so a response in the script answers the ID the client actually
//!   used. Other fields aren't compared, unless the line has `"match": P`,
//!   a JSON value the message must contain.
//! - `{"dir": "out", "msg": M}`: print `M`, with a response's ID mapped to
//!   the one the client used. `{"dir": "out", "msg": {"raw": "text"}}`
//!   prints `text` as is, as a line that isn't JSON.
//! - `{"do": "sleep", "ms": N}`, `{"do": "wait", "file": NAME}` (block
//!   until the test creates `NAME` in `FAKE_CODEX_DIR`), `{"do": "exit",
//!   "code": N}`, `{"do": "kill"}` (die of SIGKILL, as a crash would).
//!
//! Recorded times (`t_ms`) are ignored: the client's messages pace the
//! script. Once its steps are done, the script waits for stdin to close
//! and exits 0, as `codex app-server` does.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::locate::cargo_bin;
use crate::run::Dialect;
use crate::scenario::Scenarios;
use serde_json::{Value, json};

/// Every scenario: its scripts, one per process started, in order. A
/// script is the concatenation of its parts: a path relative to
/// `chasm-codex`'s directory, or a script line written inline.
pub const SCENARIOS: Scenarios = &[
    ("tool-approval", &[&["fixtures/tool-approval.ndjson"]]),
    ("session", &[&["fixtures/session.ndjson"]]),
    ("settings", &[&["fixtures/settings.ndjson"]]),
    ("choose", &[&["scenarios/choose.ndjson"]]),
    (
        "resume",
        &[&["scenarios/resume-1.ndjson"], &["fixtures/resume.ndjson"]],
    ),
    ("unsupported", &[&["scenarios/unsupported.ndjson"]]),
    ("question", &[&["scenarios/question.ndjson"]]),
    ("steer", &[&["scenarios/steer.ndjson"]]),
    ("fork", &[&["scenarios/fork.ndjson"]]),
    ("goal", &[&["scenarios/goal.ndjson"]]),
    ("subagents", &[&["scenarios/subagents.ndjson"]]),
];

pub use crate::scenario::{Step, contains, parse};

/// The directory of `chasm-codex`, which holds the scripts' recordings.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../chasm-codex")
}

/// The scripts of scenario `name`, in process order.
pub fn scripts(name: &str) -> io::Result<Vec<String>> {
    crate::scenario::scripts(&root(), SCENARIOS, name)
}

/// Writes scenario `name`'s scripts into `fake_dir` as `script-0`,
/// `script-1`, …, for `FAKE_CODEX_DIR`.
pub fn install(name: &str, fake_dir: &Path) -> io::Result<Vec<PathBuf>> {
    crate::scenario::install(&root(), SCENARIOS, name, fake_dir)
}

/// Whether the client's `received` message is the one the script
/// expects.
pub fn matches(expected: &Value, received: &Value) -> Result<(), String> {
    if let Some(method) = expected.get("method") {
        if received.get("method") != Some(method) {
            return Err(format!("expected a {method} message"));
        }
        if expected.get("id").is_some() && !is_id(&received["id"]) {
            return Err("expected the request to have an ID".into());
        }
        return Ok(());
    }
    if received.get("method").is_some() || received.get("id") != expected.get("id") {
        return Err(format!("expected an answer to request {}", expected["id"]));
    }
    if expected.get("error").is_some() != received.get("error").is_some() {
        return Err("expected an answer of the other kind: result or error".into());
    }
    let decision = &expected["result"]["decision"];
    if !decision.is_null() && received["result"]["decision"] != *decision {
        return Err(format!("expected decision {decision}"));
    }
    Ok(())
}

/// Whether `id` is a JSON-RPC request ID.
fn is_id(id: &Value) -> bool {
    id.is_string() || id.is_number()
}

/// Environment variable naming a prebuilt `fake-codex` to use instead of
/// building one.
pub const FAKE_CODEX_ENV: &str = "CHASM_FAKE_CODEX";

/// Path of an up-to-date `fake-codex` binary, for tests in other crates.
pub fn fake_codex() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| cargo_bin("chasm-fake", "fake-codex", FAKE_CODEX_ENV))
}

/// `fake-codex`: `codex app-server`'s JSON-RPC, which also answers
/// `skills/list` and `model/list` for a probe.
pub const DIALECT: Dialect = Dialect {
    name: "fake-codex",
    dir_env: "FAKE_CODEX_DIR",
    matches,
    is_request: |msg| msg.get("method").is_some(),
    is_reply: |msg| msg.get("method").is_none(),
    probe,
};

/// Answers as a process started only to list commands does.
fn probe() {
    let mut stdout = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap_or_default();
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        let result = match request["method"].as_str() {
            Some("skills/list") => {
                let cwd = request["params"]["cwds"][0].clone();
                json!({"data": [{"cwd": cwd, "errors": [], "skills": [
                    {"name": "lint", "description": "Lint the project",
                     "scope": "repo", "enabled": true},
                    {"name": "notes", "description": "Keep notes", "scope": "user",
                     "enabled": true},
                    {"name": "off", "description": "Turned off", "scope": "user",
                     "enabled": false},
                ]}]})
            }
            Some("model/list") => json!({"data": [
                {"model": "gpt-6.2-sol", "displayName": "GPT-6.2-Sol", "isDefault": true,
                 "defaultReasoningEffort": "medium",
                 "supportedReasoningEfforts": [{"reasoningEffort": "low"},
                     {"reasoningEffort": "medium"}, {"reasoningEffort": "high"}]},
                {"model": "gpt-6-astra", "displayName": "GPT-6-Astra",
                 "defaultReasoningEffort": "high",
                 "supportedReasoningEfforts": [{"reasoningEffort": "medium"},
                     {"reasoningEffort": "high"}, {"reasoningEffort": "xhigh"}]},
            ]}),
            _ => json!({}),
        };
        writeln!(stdout, "{}", json!({"id": id, "result": result})).unwrap();
        stdout.flush().unwrap();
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
    fn requests_match_by_method_and_answers_by_decision() {
        let start = json!({"id": "a", "method": "turn/start"});
        assert!(
            matches(
                &start,
                &json!({"id": "chasm-1", "method": "turn/start", "params": {}})
            )
            .is_ok()
        );
        assert!(matches(&start, &json!({"method": "turn/start"})).is_err());
        assert!(matches(&start, &json!({"id": "a", "method": "turn/interrupt"})).is_err());
        let accept = json!({"id": 0, "result": {"decision": "accept"}});
        assert!(matches(&accept, &accept).is_ok());
        let decline = json!({"id": 0, "result": {"decision": "decline"}});
        assert!(matches(&accept, &decline).is_err());
        assert!(matches(&accept, &json!({"id": 1, "result": {"decision": "accept"}})).is_err());
        let refused = json!({"id": 0, "error": {"code": -32601}});
        assert!(matches(&refused, &refused).is_ok());
        assert!(matches(&refused, &accept).is_err());
    }
}
