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
//! - `{"do": "sleep", "ms": N}`, `{"do": "wait", "file": NAME}` (block
//!   until the test creates `NAME` in `FAKE_AGY_DIR`), `{"do": "exit",
//!   "code": N}`, `{"do": "kill"}` (die of SIGKILL, as a crash would).
//!
//! Recorded times (`t_ms`) are ignored: the client's messages pace the
//! script. Once its steps are done, the script waits for stdin to close
//! and exits 0, as `agy acp` does.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::locate::cargo_bin;
use crate::run::Dialect;
use crate::scenario::Scenarios;
use serde_json::Value;

/// Every scenario: its scripts, one per process started, in order. A
/// script is the concatenation of its parts: a path relative to
/// `chasm-agy`'s directory, or a script line written inline.
pub const SCENARIOS: Scenarios = &[
    ("simple-turn", &[&["scenarios/simple-turn.ndjson"]]),
    ("choose-model", &[&["scenarios/choose-model.ndjson"]]),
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
    // What scripts/demo-app's atlas agents play: an idle turn with a
    // subagent, a refused request and a failed edit; a form of three
    // questions; and a command waiting for approval.
    ("demo-idle", &[&["scenarios/demo-idle.ndjson"]]),
    ("demo-form", &[&["scenarios/demo-form.ndjson"]]),
    ("demo-approval", &[&["scenarios/demo-approval.ndjson"]]),
];

pub use crate::scenario::{Step, contains, parse};

/// The directory of `chasm-agy`, which holds the scripts' recordings.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../chasm-agy")
}

/// The scripts of scenario `name`, in process order.
pub fn scripts(name: &str) -> io::Result<Vec<String>> {
    crate::scenario::scripts(&root(), SCENARIOS, name)
}

/// Writes scenario `name`'s scripts into `fake_dir` as `script-0`,
/// `script-1`, …, for `FAKE_AGY_DIR`.
pub fn install(name: &str, fake_dir: &Path) -> io::Result<Vec<PathBuf>> {
    crate::scenario::install(&root(), SCENARIOS, name, fake_dir)
}

/// Environment variable naming a prebuilt `fake-agy` to use instead of
/// building one.
pub const FAKE_AGY_ENV: &str = "CHASM_FAKE_AGY";

/// Path of an up-to-date `fake-agy` binary, for tests in other crates.
pub fn fake_agy() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| cargo_bin("chasm-fake", "fake-agy", FAKE_AGY_ENV))
}

/// `fake-agy`: `agy acp`'s JSON-RPC over ACP, which also answers
/// `agy models`.
pub const DIALECT: Dialect = Dialect {
    name: "fake-agy",
    dir_env: "FAKE_AGY_DIR",
    matches,
    is_request: |msg| msg.get("method").is_some(),
    is_reply: |msg| msg.get("method").is_none(),
    probe,
};

/// Answers as `agy models` does: a model at two thinking levels and one
/// without.
fn probe() {
    print!(
        "Fetching available models...\n\
         gemini-4-neon-high\tGemini 4 Neon (High)\n\
         gemini-4-neon-low\tGemini 4 Neon (Low)\n\
         gemini-pro-orchestrator\tOrchestrator (Carbon)\n"
    );
}

/// Whether the client's `received` message is the one the script expects.
pub fn matches(expected: &Value, received: &Value) -> Result<(), String> {
    if received["jsonrpc"] != "2.0" {
        return Err("expected JSON-RPC 2.0".into());
    }
    if let Some(method) = expected.get("method") {
        if received.get("method") != Some(method) {
            return Err(format!("expected method {method}"));
        }
        match (expected.get("id").is_some(), received.get("id").is_some()) {
            (true, false) => return Err("expected a request".into()),
            (false, true) => return Err("expected a notification".into()),
            _ => {}
        }
        let session = &expected["params"]["sessionId"];
        if !session.is_null() && received["params"]["sessionId"] != *session {
            return Err(format!("expected session {session}"));
        }
        let elicitation = &expected["params"]["clientCapabilities"]["elicitation"];
        if method == "initialize"
            && !elicitation.is_null()
            && !contains(
                &received["params"]["clientCapabilities"]["elicitation"],
                elicitation,
            )
        {
            return Err(format!("expected elicitation capabilities {elicitation}"));
        }
        return Ok(());
    }
    if received.get("method").is_some() || received.get("id") != expected.get("id") {
        return Err(format!("expected the response to {}", expected["id"]));
    }
    match (expected.get("result"), expected.get("error")) {
        (Some(result), _) if received.get("result").is_some_and(|r| contains(r, result)) => Ok(()),
        (_, Some(error))
            if received.get("error").is_some() && received["error"]["code"] == error["code"] =>
        {
            Ok(())
        }
        _ => Err("expected another answer".into()),
    }
}

#[cfg(test)]
mod tests {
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
}
