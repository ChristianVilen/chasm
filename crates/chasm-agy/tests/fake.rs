//! Plays every scenario against `fake-agy` over stdio, as chasm would: the
//! client side of each script is written with IDs of the client's own, and
//! the agent side must come back as recorded, answering those IDs.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};

use chasm_agy::scenario::{self, SCENARIOS, Step};
use serde_json::Value;

fn spawn(dir: &Path) -> Child {
    // The fixture's copy when there is one, as chasm_claude_rpc's own_bin
    // finds it: cargo on macOS replaces its own on every build, and macOS
    // assesses each new executable on its first run.
    let fake = std::env::var_os("CHASM_FAKE_AGY").map_or_else(
        || env!("CARGO_BIN_EXE_fake-agy").into(),
        std::path::PathBuf::from,
    );
    Command::new(fake)
        .args(["acp", "--disable-telemetry"])
        .env("FAKE_AGY_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn finish(mut child: Child, stdin: Option<ChildStdin>) -> (ExitStatus, String) {
    drop(stdin);
    let status = child.wait().unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    (status, stderr)
}

/// Plays `script` as the client against a started fake-agy, then returns
/// how it exited.
fn play(name: &str, script: &str, mut child: Child) -> ExitStatus {
    let mut stdin = Some(child.stdin.take().unwrap());
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    // The client's IDs of the script's requests.
    let mut ids = HashMap::<String, Value>::new();
    let mut next = 0;
    let read = |stdout: &mut BufReader<ChildStdout>| {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        line
    };
    for step in scenario::parse(script).unwrap() {
        match step {
            Step::Expect { mut msg, .. } => {
                if msg.get("method").is_some()
                    && let Some(id) = msg.get("id")
                {
                    next += 1;
                    let ours = Value::from(format!("chasm-{next}"));
                    ids.insert(id.to_string(), ours.clone());
                    msg["id"] = ours;
                }
                let stdin = stdin.as_mut().unwrap();
                writeln!(stdin, "{msg}").unwrap();
                stdin.flush().unwrap();
            }
            Step::Emit(mut msg) => {
                if msg.get("method").is_none()
                    && let Some(ours) = msg.get("id").and_then(|id| ids.get(&id.to_string()))
                {
                    msg["id"] = ours.clone();
                }
                let line = read(&mut stdout);
                let received: Value =
                    serde_json::from_str(&line).unwrap_or_else(|e| panic!("{name}: {e}: {line:?}"));
                assert_eq!(received, msg, "{name}");
            }
            Step::EmitRaw(text) => assert_eq!(read(&mut stdout), format!("{text}\n"), "{name}"),
            Step::Sleep(_) | Step::Wait(_) => {}
            Step::Exit(_) | Step::Kill => {
                // Whatever is left is the process's own end.
                assert_eq!(read(&mut stdout), "", "{name}");
                let (status, stderr) = finish(child, stdin.take());
                assert!(stderr.is_empty(), "{name}: {stderr}");
                return status;
            }
        }
    }
    let (status, stderr) = finish(child, stdin.take());
    assert!(stderr.is_empty(), "{name}: {stderr}");
    status
}

#[test]
fn every_scenario_replays_over_stdio() {
    for (name, _) in SCENARIOS {
        let dir = tempfile::tempdir().unwrap();
        let scripts = scenario::install(name, dir.path()).unwrap();
        for (n, path) in scripts.iter().enumerate() {
            let script = std::fs::read_to_string(path).unwrap();
            let status = play(name, &script, spawn(dir.path()));
            let end = scenario::parse(&script)
                .unwrap()
                .into_iter()
                .find(|s| matches!(s, Step::Exit(_) | Step::Kill));
            match end {
                Some(Step::Kill) => assert_eq!(status.signal(), Some(9), "{name} {n}"),
                Some(Step::Exit(code)) => assert_eq!(status.code(), Some(code), "{name} {n}"),
                _ => assert!(status.success(), "{name} {n}: {status}"),
            }
            let record: Value = serde_json::from_slice(
                &std::fs::read(dir.path().join(format!("record-{n}"))).unwrap(),
            )
            .unwrap();
            assert_eq!(
                record["args"],
                serde_json::json!(["acp", "--disable-telemetry"])
            );
        }
    }
}

#[test]
fn a_client_off_script_fails_the_fake() {
    let dir = tempfile::tempdir().unwrap();
    scenario::install("simple-turn", dir.path()).unwrap();
    let mut child = spawn(dir.path());
    let mut stdin = child.stdin.take().unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"session/new","params":{{}}}}"#
    )
    .unwrap();
    let (status, stderr) = finish(child, Some(stdin));
    assert_eq!(status.code(), Some(99));
    assert!(
        stderr.contains("expected method \"initialize\""),
        "{stderr}"
    );
}

#[test]
fn an_answer_to_the_agent_must_match_the_recorded_one() {
    let dir = tempfile::tempdir().unwrap();
    scenario::install("approval-always", dir.path()).unwrap();
    let script = std::fs::read_to_string(dir.path().join("script-0")).unwrap();
    // Up to the permission request, then deny where the script allowed.
    let cut = script
        .find(r#""dir": "in", "msg": {"jsonrpc": "2.0", "id": "1""#)
        .unwrap();
    let head = &script[..script[..cut].rfind('\n').unwrap() + 1];
    let mut child = spawn(dir.path());
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for step in scenario::parse(head).unwrap() {
        match step {
            Step::Expect { msg, .. } => writeln!(stdin, "{msg}").unwrap(),
            Step::Emit(_) => {
                stdout.read_line(&mut String::new()).unwrap();
            }
            _ => {}
        }
    }
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":"1","result":{{"outcome":{{"outcome":"selected","optionId":"deny"}}}}}}"#
    )
    .unwrap();
    let (status, stderr) = finish(child, Some(stdin));
    assert_eq!(status.code(), Some(99));
    assert!(stderr.contains("expected another answer"), "{stderr}");
}

/// chasm's own messages, from `chasm_acp::wire`, pass for the recorded ones.
#[test]
fn chasms_messages_play_the_scenarios() {
    use chasm_acp::wire::{self, Message};
    let dir = tempfile::tempdir().unwrap();
    scenario::install("simple-turn", dir.path()).unwrap();
    let mut child = spawn(dir.path());
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |msg: Message| -> Value {
        writeln!(stdin, "{}", msg.to_value()).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let init = send(wire::initialize("g1".into(), "chasm", "0.1.0"));
    assert_eq!(init["id"], "g1");
    let session = send(wire::new_session("g2".into(), "/work"));
    let session = session["result"]["sessionId"].as_str().unwrap().to_owned();
    // The prompt's updates, then its reply.
    let mut last = send(wire::prompt("g3".into(), &session, "What is 2+2?", None));
    while last.get("id").is_none() {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        last = serde_json::from_str(&line).unwrap();
    }
    assert_eq!(last["id"], "g3");
    assert_eq!(last["result"]["stopReason"], "end_turn");
    let (status, stderr) = finish(child, Some(stdin));
    assert!(status.success(), "{stderr}");
}

#[test]
fn the_fake_holds_the_client_to_the_recorded_session_and_capabilities() {
    use chasm_acp::wire;
    let dir = tempfile::tempdir().unwrap();
    scenario::install("simple-turn", dir.path()).unwrap();
    let script = std::fs::read_to_string(dir.path().join("script-0")).unwrap();
    let steps = scenario::parse(&script).unwrap();
    let Step::Expect { msg: init, .. } = &steps[0] else {
        panic!()
    };
    // Without form elicitation, agy asks its questions as text.
    let mut no_forms = init.clone();
    no_forms["params"]["clientCapabilities"]
        .as_object_mut()
        .unwrap()
        .remove("elicitation");
    let mut child = spawn(dir.path());
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{no_forms}").unwrap();
    let (status, stderr) = finish(child, Some(stdin));
    assert_eq!(status.code(), Some(99));
    assert!(
        stderr.contains("expected elicitation capabilities"),
        "{stderr}"
    );

    let dir = tempfile::tempdir().unwrap();
    scenario::install("simple-turn", dir.path()).unwrap();
    let mut child = spawn(dir.path());
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for msg in [
        wire::initialize(1.into(), "chasm", "0.1.0"),
        wire::new_session(2.into(), "/work"),
    ] {
        writeln!(stdin, "{}", msg.to_value()).unwrap();
        stdout.read_line(&mut String::new()).unwrap();
    }
    let prompt = wire::prompt(3.into(), "another-session", "What is 2+2?", None);
    writeln!(stdin, "{}", prompt.to_value()).unwrap();
    let (status, stderr) = finish(child, Some(stdin));
    assert_eq!(status.code(), Some(99));
    assert!(stderr.contains("expected session"), "{stderr}");
}
