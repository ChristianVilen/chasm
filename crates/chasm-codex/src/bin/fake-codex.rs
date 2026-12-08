//! A scripted stand-in for `codex app-server`, for tests.
//!
//! `FAKE_CODEX_DIR` holds `script-<n>` for the n-th process started with it
//! (see `chasm_codex::scenario`, which documents the format and installs the
//! checked-in scenarios), or `script-default` for every process without
//! its own. The pid, arguments, cwd and environment are written to
//! `record-<n>` first, and each line read is appended to `received-<n>`,
//! so a test can count what reached the agent. A step the client doesn't match prints to stderr and
//! exits 99.
//!
//! A process started with `CHASM_COMMAND_PROBE` set, as chasmd starts one
//! only to list commands, takes no script number: it writes its record to
//! `probe-record-<k>` for the k-th probe and answers `skills/list` with two
//! skills of the directory asked about, any other request with an empty
//! result, until stdin closes.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_codex::scenario::{self, Step, contains};
use serde_json::{Value, json};

fn main() {
    let dir = PathBuf::from(std::env::var_os("FAKE_CODEX_DIR").expect("FAKE_CODEX_DIR is set"));
    if std::env::var_os("CHASM_COMMAND_PROBE").is_some() {
        probe(&dir);
    }
    let n = claim(&dir, "claimed");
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

    let mut stdin = Logged {
        inner: std::io::stdin().lock(),
        log: dir.join(format!("received-{n}")),
    };
    let mut stdout = std::io::stdout().lock();
    // The client's IDs of its requests, by the script's.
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
                if let Err(why) = scenario::matches(&msg, &received) {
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

/// Stdin, each line read appended to `log`.
struct Logged<R> {
    inner: R,
    log: PathBuf,
}

impl<R: BufRead> Logged<R> {
    fn read_line(&mut self, line: &mut String) -> std::io::Result<usize> {
        let start = line.len();
        let n = self.inner.read_line(line)?;
        if n > 0 {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.log)?;
            writeln!(file, "{}", line[start..].trim_end())?;
        }
        Ok(n)
    }
}

/// Answers as a process started only to list commands does.
fn probe(dir: &Path) -> ! {
    let k = claim(dir, "probe-claimed");
    let record = json!({
        "args": std::env::args().skip(1).collect::<Vec<_>>(),
        "cwd": std::env::current_dir().unwrap(),
        "env": std::env::vars().collect::<HashMap<_, _>>(),
    });
    write_record(dir, &format!("probe-record-{k}"), &record);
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
            _ => json!({}),
        };
        writeln!(stdout, "{}", json!({"id": id, "result": result})).unwrap();
        stdout.flush().unwrap();
    }
    std::process::exit(0)
}

/// The lowest process number not yet taken in `dir`.
fn claim(dir: &Path, prefix: &str) -> usize {
    (0..)
        .find(|n| {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dir.join(format!("{prefix}-{n}")))
            {
                Ok(_) => true,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(err) => fail(&format!("claiming a script in {}: {err}", dir.display())),
            }
        })
        .unwrap()
}

fn fail(message: &str) -> ! {
    eprintln!("fake-codex: {message}");
    std::process::exit(99);
}

/// Writes `record` to `name` in `dir` whole: a test that sees the file
/// can read it at once.
fn write_record(dir: &Path, name: &str, record: &Value) {
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, record.to_string()).unwrap();
    std::fs::rename(tmp, dir.join(name)).unwrap();
}
