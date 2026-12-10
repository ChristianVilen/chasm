//! A scripted stand-in for `agy acp`, for tests.
//!
//! `FAKE_AGY_DIR` holds `script-<n>` for the n-th process started with it
//! (see `chasm_agy::scenario`, which documents the format and installs the
//! checked-in scenarios), or `script-default` for every process without
//! its own. The pid, arguments, cwd and environment are written to
//! `record-<n>` first. A step the client doesn't match prints to stderr and
//! exits 99.
//!
//! A process started with `CHASM_COMMAND_PROBE` set, as chasmd starts
//! `agy models` to list the models, takes no script number: it writes its
//! record to `probe-record-<k>` for the k-th probe and prints a model at
//! two thinking levels and one without.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_agy::scenario::{self, Step, contains};
use chasm_fake::scenario::claim;
use serde_json::{Value, json};

fn main() {
    let dir = PathBuf::from(std::env::var_os("FAKE_AGY_DIR").expect("FAKE_AGY_DIR is set"));
    if std::env::var_os("CHASM_COMMAND_PROBE").is_some() {
        probe(&dir);
    }
    let n = claim(&dir, "claimed").unwrap_or_else(|e| fail(&e));
    let record = json!({
        "pid": std::process::id(),
        "args": std::env::args().skip(1).collect::<Vec<_>>(),
        "cwd": std::env::current_dir().unwrap(),
        "env": std::env::vars().collect::<HashMap<_, _>>(),
    });
    write_record(&dir, &format!("record-{n}"), &record);
    let own = dir.join(format!("script-{n}"));
    let path = if own.exists() {
        own
    } else {
        dir.join("script-default")
    };
    let script = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| fail(&format!("reading {}: {e}", path.display())));
    let steps = scenario::parse(&script).unwrap_or_else(|e| fail(&e));

    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    // The script's IDs of the client's requests, by the ones it used.
    let mut ids = HashMap::<String, Value>::new();
    for (ix, step) in steps.into_iter().enumerate() {
        let at = format!("step {}", ix + 1);
        match step {
            Step::Expect {
                msg,
                contains: pattern,
            } => {
                let mut line = String::new();
                if stdin.read_line(&mut line).unwrap() == 0 {
                    fail(&format!("{at}: stdin closed, expected {msg}"));
                }
                let received: Value = serde_json::from_str(&line)
                    .unwrap_or_else(|e| fail(&format!("{at}: not JSON ({e}): {line}")));
                if let Err(why) = matches(&msg, &received) {
                    fail(&format!("{at}: {why}\nexpected {msg}\nreceived {received}"));
                }
                if let Some(pattern) = pattern
                    && !contains(&received, &pattern)
                {
                    fail(&format!(
                        "{at}: expected it to contain {pattern}\nreceived {received}"
                    ));
                }
                if msg.get("method").is_some()
                    && let (Some(from), Some(to)) = (msg.get("id"), received.get("id"))
                {
                    ids.insert(from.to_string(), to.clone());
                }
            }
            Step::Emit(mut msg) => {
                if msg.get("method").is_none()
                    && let Some(to) = msg.get("id").and_then(|id| ids.get(&id.to_string()))
                {
                    msg["id"] = to.clone();
                }
                writeln!(stdout, "{msg}").unwrap();
                stdout.flush().unwrap();
            }
            Step::EmitRaw(text) => {
                writeln!(stdout, "{text}").unwrap();
                stdout.flush().unwrap();
            }
            Step::Sleep(ms) => std::thread::sleep(Duration::from_millis(ms)),
            Step::Wait(name) => chasm_fake::scenario::wait_for(&dir, &name),
            Step::Exit(code) => std::process::exit(code),
            #[cfg(unix)]
            Step::Kill => {
                // SAFETY: signals this process.
                unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
                // SIGKILL can't be handled; wait for it to land.
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            #[cfg(not(unix))]
            Step::Kill => std::process::exit(137),
        }
    }
    let mut rest = String::new();
    if stdin.read_line(&mut rest).unwrap() > 0 {
        fail(&format!("expected stdin to close, received {rest}"));
    }
}

/// Answers as `agy models` does.
fn probe(dir: &Path) -> ! {
    let k = claim(dir, "probe-claimed").unwrap_or_else(|e| fail(&e));
    let record = json!({
        "args": std::env::args().skip(1).collect::<Vec<_>>(),
        "cwd": std::env::current_dir().unwrap(),
        "env": std::env::vars().collect::<HashMap<_, _>>(),
    });
    write_record(dir, &format!("probe-record-{k}"), &record);
    print!(
        "Fetching available models...\n\
         gemini-4-neon-high\tGemini 4 Neon (High)\n\
         gemini-4-neon-low\tGemini 4 Neon (Low)\n\
         gemini-pro-orchestrator\tOrchestrator (Carbon)\n"
    );
    std::process::exit(0)
}

/// Whether the client's `received` message is the one the script expects.
fn matches(expected: &Value, received: &Value) -> Result<(), String> {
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

fn fail(message: &str) -> ! {
    eprintln!("fake-agy: {message}");
    std::process::exit(99);
}

/// Writes `record` to `name` in `dir` whole: a test that sees the file
/// can read it at once.
fn write_record(dir: &Path, name: &str, record: &Value) {
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, record.to_string()).unwrap();
    std::fs::rename(tmp, dir.join(name)).unwrap();
}
