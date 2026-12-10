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

use std::io;
use std::path::{Path, PathBuf};

use chasm_fake::scenario::Scenarios;
use serde_json::Value;

/// Every scenario: its scripts, one per process started, in order. A
/// script is the concatenation of its parts: a path relative to this
/// crate, or a script line written inline.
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
/// `script-1`, …, for `FAKE_CODEX_DIR`.
pub fn install(name: &str, fake_dir: &Path) -> io::Result<Vec<PathBuf>> {
    chasm_fake::scenario::install(root(), SCENARIOS, name, fake_dir)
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
