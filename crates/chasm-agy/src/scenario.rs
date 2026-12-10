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

use chasm_fake::scenario::Scenarios;

/// Every scenario: its scripts, one per process started, in order. A
/// script is the concatenation of its parts: a path relative to this
/// crate, or a script line written inline.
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
/// `script-1`, …, for `FAKE_AGY_DIR`.
pub fn install(name: &str, fake_dir: &Path) -> io::Result<Vec<PathBuf>> {
    chasm_fake::scenario::install(root(), SCENARIOS, name, fake_dir)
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
