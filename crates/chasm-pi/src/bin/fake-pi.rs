//! A scripted stand-in for `pi --mode rpc`, for tests.
//!
//! `FAKE_PI_DIR` holds `script-<n>` for the n-th process started with it
//! (see `chasm_pi::scenario`, which documents the format and installs the
//! checked-in scenarios), or `script-default` for every process without
//! its own. The pid, arguments, cwd and environment are written to
//! `record-<n>` first. A step the client doesn't match prints to stderr and
//! exits 99.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_pi::scenario::{self, Step, contains};
use serde_json::{Value, json};

fn main() {
    let dir = PathBuf::from(std::env::var_os("FAKE_PI_DIR").expect("FAKE_PI_DIR is set"));
    let n = claim(&dir);
    let record = json!({
        "pid": std::process::id(),
        "args": std::env::args().skip(1).collect::<Vec<_>>(),
        "cwd": std::env::current_dir().unwrap(),
        "env": std::env::vars().collect::<HashMap<_, _>>(),
    });
    std::fs::write(dir.join(format!("record-{n}")), record.to_string()).unwrap();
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
    // The script's IDs of the client's commands, by the ones it used.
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
                if msg["type"] != "extension_ui_response"
                    && let (Some(from), Some(to)) = (msg.get("id"), received.get("id"))
                {
                    ids.insert(from.to_string(), to.clone());
                }
            }
            Step::Emit(mut msg) => {
                if msg["type"] == "response"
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

/// The lowest process number not yet taken in `dir`.
fn claim(dir: &Path) -> usize {
    (0..)
        .find(|n| {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dir.join(format!("claimed-{n}")))
            {
                Ok(_) => true,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(err) => fail(&format!("claiming a script in {}: {err}", dir.display())),
            }
        })
        .unwrap()
}

fn fail(message: &str) -> ! {
    eprintln!("fake-pi: {message}");
    std::process::exit(99);
}
