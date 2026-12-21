//! A scripted stand-in for `claude` in stream-json mode.
//!
//! `FAKE_CLAUDE_DIR` holds `script-<n>` for the n-th process started with
//! it (see the `scenario` module for the checked-in ones), or
//! `script-default` for every process without its own. Blank lines and
//! `#` comments are skipped; every other line is one step:
//!
//! - `>>> {json}`: read one stdin line and require it to equal `json`,
//!   ignoring a control request's `request_id` and a user message's `uuid`.
//!   The script's ids are mapped to the received ones. A
//!   `get_context_usage`, `initialize`, `get_settings` or `mcp_status`
//!   request chasmd sends on its own is skipped, here and wherever a step
//!   reads stdin, unless the step expects one of that subtype.
//! - `{json}`: print it as written, with the script's uuids replaced by the
//!   received ones and a control response's `request_id` rewritten through
//!   the map.
//! - `### split <offsets> {json}`: print it as `{json}` does, in separate
//!   flushed writes cut at the comma-separated byte offsets of the line as
//!   written, with a pause between them.
//! - `### raw <json string>`: print the string as is, with no newline.
//! - `### kill`: die of SIGKILL, as a crash would.
//! - `### args <arg>...`: require these arguments, in a row, on the command
//!   line.
//! - `### prompt <uuid>`: read one stdin line, whatever prompt it holds,
//!   and require a user message; its `uuid` replaces `<uuid>` from then
//!   on, as `>>>` maps them, so a script can play a turn for a prompt sent
//!   through chasm.
//! - `### sleep <ms>`, `### stderr <text>`, `### exit <code>`.
//! - `### await <path>`: wait until the file exists, so a test decides
//!   when the script goes on.
//! - `### eof`: wait for stdin to close, then exit 0. `eof-<n>` is created
//!   first.
//! - `### hang`: sleep until killed. `### ignore-term`: ignore SIGTERM.
//! - `### close-stdin`: close stdin and go on.
//! - `### big <bytes>`: print a record of that many bytes.
//! - `### spawn-child`: start a `sleep` in the process group and write its
//!   pid to `child-<n>`.
//! - `### no-input <ms>`: require that no line arrives for that long.
//! - `### append <path> <line>`: append a line to a file, creating it and
//!   its directory, as claude writes its transcript. The line's uuids are
//!   mapped as printed ones are.
//! - `### write <path> <json string>`: replace a file's content with the
//!   string, as a tool writes a file.
//! - `### respond`: answer each prompt by its first word until stdin
//!   closes, raising the cause it names (`approval`, `question`,
//!   `rate-limit`, `fail`, `done`, `interrupt`, `long`, `work`); see the
//!   `respond` module.
//!
//! A path starting with `$FAKE_CLAUDE_DIR/` is taken relative to that
//! directory.
//!
//! A mismatch prints to stderr and exits 99. The pid, arguments, cwd and
//! environment are written to `record-<n>` first.
//!
//! A process started with `CHASM_COMMAND_PROBE` set, as chasmd starts one
//! only to list commands, takes no script number: it writes its record to
//! `probe-record-<k>` for the k-th probe, follows `probe-script` if there is
//! one (lines `sleep <ms>`, `await <path>`, `exit <code>` or `hang`), then
//! answers an `initialize` with a few commands, skills and agents, a
//! `set_model` and a `get_settings` as a run on its start model does, and
//! exits once stdin closes.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_fake::run::write_record;
use chasm_fake::scenario::claim;
use serde_json::{Value, json};

#[path = "fake-claude/respond.rs"]
mod respond;

/// Whether a stdin line is a request chasmd sends on its own: a
/// `get_context_usage` between turns, the `initialize` asking a run for
/// its commands, a `get_settings` asking for its effort, or an
/// `mcp_status` asking for its MCP servers.
fn is_probe(line: &str) -> bool {
    [
        "get_context_usage",
        "initialize",
        "get_settings",
        "mcp_status",
    ]
    .iter()
    .any(|s| line.contains(&format!(r#""subtype":"{s}""#)))
}

/// Answers `claude auth status` and `claude auth login` as claude does,
/// signed out while the directory holds a `signed-out` file, which signing
/// in removes; `None` for any other command line. Neither claims a script.
fn auth(dir: &Path) -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let marker = dir.join(respond::SIGNED_OUT);
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["auth", "status", ..] => {
            let out = marker.exists();
            let status = match out {
                true => json!({"loggedIn": false, "authMethod": "none",
                    "apiProvider": "firstParty"}),
                false => json!({"loggedIn": true, "authMethod": "claude.ai",
                    "apiProvider": "firstParty"}),
            };
            println!("{}", serde_json::to_string_pretty(&status).unwrap());
            Some(i32::from(out))
        }
        ["auth", "login", ..] => {
            println!("Opening browser to sign in…");
            std::thread::sleep(Duration::from_millis(1500));
            let _ = std::fs::remove_file(&marker);
            println!("Login successful.");
            Some(0)
        }
        _ => None,
    }
}

fn main() {
    let dir = PathBuf::from(std::env::var_os("FAKE_CLAUDE_DIR").unwrap());
    if std::env::var_os("CHASM_COMMAND_PROBE").is_some() {
        probe(&dir);
    }
    if let Some(code) = auth(&dir) {
        std::process::exit(code);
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
    let script = std::fs::read_to_string(if own.exists() {
        own
    } else {
        dir.join("script-default")
    })
    .unwrap();
    // Unbuffered by std, so `no-input` can poll the descriptor.
    // SAFETY: fd 0 is open and only used through this reader.
    #[cfg(unix)]
    let mut stdin = std::io::BufReader::new(unsafe {
        <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(0)
    });
    #[cfg(windows)]
    let mut stdin = std::io::BufReader::new(std::io::stdin());
    let mut stdout = std::io::stdout().lock();
    let mut ids = HashMap::<String, Value>::new();
    let mut uuids = Vec::<(String, String)>::new();

    for step in script.lines().filter(|line| {
        let line = line.trim();
        !line.is_empty() && (!line.starts_with('#') || line.starts_with("### "))
    }) {
        if let Some(expected) = step.strip_prefix(">>> ") {
            let mut expected: Value = serde_json::from_str(expected).unwrap();
            let subtype = format!(r#""subtype":{}"#, expected["request"]["subtype"]);
            let mut line = String::new();
            loop {
                line.clear();
                if stdin.read_line(&mut line).unwrap() == 0 {
                    fail(&format!("stdin closed, expected {expected}"));
                }
                if !is_probe(&line) || line.contains(&subtype) {
                    break;
                }
            }
            let mut received: Value = serde_json::from_str(&line)
                .unwrap_or_else(|e| fail(&format!("malformed stdin line {line:?}: {e}")));
            if expected["type"] == "control_request" {
                let from = expected.as_object_mut().unwrap().remove("request_id");
                let to = received.as_object_mut().unwrap().remove("request_id");
                if let (Some(Value::String(from)), Some(to)) = (from, to) {
                    ids.insert(from, to);
                }
            }
            if expected["type"] == "user"
                && let Some(Value::String(from)) = expected.as_object_mut().unwrap().remove("uuid")
                && let Some(Value::String(to)) = received.as_object_mut().unwrap().remove("uuid")
            {
                uuids.push((from, to));
            }
            if received != expected {
                fail(&format!("expected {expected}, received {received}"));
            }
        } else if let Some(directive) = step.strip_prefix("### ") {
            let (name, arg) = directive.split_once(' ').unwrap_or((directive, ""));
            match name {
                "sleep" => std::thread::sleep(Duration::from_millis(arg.parse().unwrap())),
                "await" => {
                    await_file(&resolve(&dir, arg));
                }
                "stderr" => eprintln!("{arg}"),
                "prompt" => {
                    if arg.is_empty() {
                        fail("### prompt needs the uuid it stands for");
                    }
                    let mut line = String::new();
                    loop {
                        line.clear();
                        if stdin.read_line(&mut line).unwrap() == 0 {
                            fail("stdin closed, expected a prompt");
                        }
                        if !is_probe(&line) {
                            break;
                        }
                    }
                    let received: Value = serde_json::from_str(&line)
                        .unwrap_or_else(|e| fail(&format!("malformed stdin line {line:?}: {e}")));
                    if received["type"] != "user" {
                        fail(&format!("expected a prompt, received {line}"));
                    }
                    if let Some(to) = received["uuid"].as_str() {
                        uuids.push((arg.to_owned(), to.to_owned()));
                    }
                }
                "exit" => std::process::exit(arg.parse().unwrap()),
                "eof" => {
                    std::fs::write(dir.join(format!("eof-{n}")), "").unwrap();
                    let mut rest = String::new();
                    while stdin.read_line(&mut rest).unwrap() > 0 {
                        if !is_probe(&rest) {
                            fail(&format!("expected stdin to close, received {rest}"));
                        }
                        rest.clear();
                    }
                    std::process::exit(0);
                }
                "respond" => respond::run(n, stdin, &mut stdout),
                "hang" => loop {
                    std::thread::sleep(Duration::from_secs(60));
                },
                // SAFETY: plain syscalls on this process.
                #[cfg(unix)]
                "ignore-term" => unsafe {
                    libc::signal(libc::SIGTERM, libc::SIG_IGN);
                },
                #[cfg(unix)]
                "close-stdin" => unsafe {
                    libc::close(0);
                },
                "split" => {
                    let (offsets, json) = arg.split_once(' ').unwrap();
                    let line = output(json, &ids, &uuids);
                    let mut start = 0;
                    for end in offsets.split(',').map(|n| n.parse::<usize>().unwrap()) {
                        if end <= start || end >= line.len() {
                            fail(&format!("split offset {end} out of order or past the line"));
                        }
                        stdout.write_all(&line[start..end]).unwrap();
                        stdout.flush().unwrap();
                        std::thread::sleep(Duration::from_millis(5));
                        start = end;
                    }
                    stdout.write_all(&line[start..]).unwrap();
                    stdout.flush().unwrap();
                }
                "raw" => {
                    let text: String = serde_json::from_str(arg).unwrap();
                    stdout.write_all(text.as_bytes()).unwrap();
                    stdout.flush().unwrap();
                }
                // SAFETY: signals this process.
                #[cfg(unix)]
                "kill" => {
                    unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
                    // SIGKILL can't be handled; wait for it to land.
                    loop {
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }
                "args" => {
                    let args: Vec<String> = std::env::args().skip(1).collect();
                    let wanted: Vec<&str> = arg.split(' ').collect();
                    if !args.windows(wanted.len()).any(|run| run == wanted) {
                        fail(&format!("expected arguments {arg}, received {args:?}"));
                    }
                }
                "big" => {
                    let pad = "x".repeat(arg.parse::<usize>().unwrap().saturating_sub(24));
                    writeln!(stdout, "{{\"type\":\"big\",\"pad\":\"{pad}\"}}").unwrap();
                    stdout.flush().unwrap();
                }
                "spawn-child" => {
                    // Left running on purpose: the agent must end it.
                    let child = std::process::Command::new("sleep")
                        .arg("600")
                        .spawn()
                        .unwrap();
                    std::fs::write(dir.join(format!("child-{n}")), child.id().to_string()).unwrap();
                    std::mem::forget(child);
                }
                #[cfg(unix)]
                "no-input" => {
                    let ms: i32 = arg.parse().unwrap();
                    let until = std::time::Instant::now() + Duration::from_millis(ms as u64);
                    loop {
                        let left = until.saturating_duration_since(std::time::Instant::now());
                        if !(!stdin.buffer().is_empty() || readable(left.as_millis() as i32)) {
                            break;
                        }
                        let mut line = String::new();
                        if stdin.read_line(&mut line).unwrap() == 0 {
                            break;
                        }
                        if !is_probe(&line) {
                            fail(&format!("expected no input, received {line}"));
                        }
                    }
                }
                "append" => {
                    let (path, line) = arg.split_once(' ').unwrap();
                    let path = resolve(&dir, path);
                    let line = map_uuids(line, &uuids);
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    let mut file = OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                        .unwrap();
                    writeln!(file, "{line}").unwrap();
                }
                "write" => {
                    let (path, text) = arg.split_once(' ').unwrap();
                    let text: String = serde_json::from_str(text).unwrap();
                    std::fs::write(resolve(&dir, path), text).unwrap();
                }
                other => fail(&format!("unknown directive {other}")),
            }
        } else {
            stdout.write_all(&output(step, &ids, &uuids)).unwrap();
            stdout.flush().unwrap();
        }
    }
}

/// The stdout line for a printed step. It keeps the script's text, so
/// `split` offsets and key order are as written, unless a control
/// response's `request_id` is rewritten through `ids`.
fn output(json: &str, ids: &HashMap<String, Value>, uuids: &[(String, String)]) -> Vec<u8> {
    let mut value: Value = serde_json::from_str(json).unwrap();
    let mut line = if value["type"] == "control_response"
        && let Some(Value::String(id)) = value["response"].get("request_id")
        && let Some(to) = ids.get(id)
    {
        value["response"]["request_id"] = to.clone();
        value.to_string()
    } else {
        json.to_owned()
    };
    line = map_uuids(&line, uuids);
    line.push('\n');
    line.into_bytes()
}

/// Replaces the script's user message uuids with the received ones.
fn map_uuids(line: &str, uuids: &[(String, String)]) -> String {
    uuids
        .iter()
        .fold(line.to_owned(), |line, (from, to)| line.replace(from, to))
}

fn resolve(dir: &Path, path: &str) -> PathBuf {
    match path.strip_prefix("$FAKE_CLAUDE_DIR/") {
        Some(relative) => dir.join(relative),
        None => PathBuf::from(path),
    }
}

/// Answers as a process started only to list commands does.
fn probe(dir: &Path) -> ! {
    let k = claim(dir, "probe-claimed").unwrap_or_else(|e| fail(&e));
    let record = json!({
        "args": std::env::args().skip(1).collect::<Vec<_>>(),
        "cwd": std::env::current_dir().unwrap(),
        "env": std::env::vars().collect::<HashMap<_, _>>(),
    });
    write_record(dir, &format!("probe-record-{k}"), &record);
    let script = std::fs::read_to_string(dir.join("probe-script")).unwrap_or_default();
    for step in script.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (word, arg) = step.split_once(' ').unwrap_or((step, ""));
        match word {
            "sleep" => std::thread::sleep(Duration::from_millis(arg.parse().unwrap())),
            "await" => {
                await_file(&resolve(dir, arg));
            }
            "exit" => std::process::exit(arg.parse().unwrap()),
            "hang" => loop {
                std::thread::sleep(Duration::from_secs(60));
            },
            _ => fail(&format!("unknown probe step {step:?}")),
        }
    }
    let mut stdout = std::io::stdout().lock();
    let mut model = respond::start_model();
    for line in std::io::stdin().lock().lines() {
        let request: Value =
            serde_json::from_str(&line.unwrap_or_else(|e| fail(&format!("reading stdin: {e}"))))
                .unwrap_or_default();
        let response = match request["request"]["subtype"].as_str() {
            Some("initialize") => respond::commands(),
            Some("set_model") => {
                model = respond::resolve(request["request"]["model"].as_str().unwrap_or_default());
                json!({"model": model})
            }
            Some("get_settings") => respond::settings_answer(&model, None),
            _ => continue,
        };
        let answer = json!({"type": "control_response", "response": {
            "subtype": "success",
            "request_id": request["request_id"],
            "response": response,
        }});
        writeln!(stdout, "{answer}").unwrap();
        stdout.flush().unwrap();
    }
    std::process::exit(0)
}

/// Whether stdin becomes readable within `ms`.
#[cfg(unix)]
fn readable(ms: i32) -> bool {
    let mut fd = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: polls one valid pollfd.
    unsafe { libc::poll(&mut fd, 1, ms) > 0 }
}

/// Blocks until `path` exists, failing if it never does.
fn await_file(path: &Path) {
    let deadline = std::time::Instant::now() + chasm_fake::scenario::WAIT_DEADLINE;
    while !path.exists() {
        if std::time::Instant::now() >= deadline {
            fail(&format!("timed out waiting for {}", path.display()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn fail(message: &str) -> ! {
    eprintln!("fake-claude: {message}");
    std::process::exit(99);
}
