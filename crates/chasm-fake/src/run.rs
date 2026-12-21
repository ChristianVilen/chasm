//! The process every scripted fake agent (`fake-agy`, `fake-codex`,
//! `fake-pi`) is: it claims a script, records how it was started, and plays
//! the script against the client over stdio, with only what the agent's
//! protocol decides left to its [`Dialect`].
//!
//! `<dir_env>` names a directory holding `script-<n>` for the n-th process
//! started with it (the format is documented in [`crate::scenario`]), or
//! `script-default` for every process without its own. The pid, arguments,
//! cwd and environment are written to `record-<n>` first, and each line
//! read from the client is appended to `received-<n>`, so a test can count
//! what reached the agent. A step the client doesn't match prints to stderr
//! and exits 99.
//!
//! A process started with `CHASM_COMMAND_PROBE` set, as chasmd starts one
//! only to list commands or models, takes no script number: it writes its
//! record to `probe-record-<k>` for the k-th probe and answers as the
//! dialect's [`Dialect::probe`] does.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::scenario::{Step, claim, contains, parse, wait_for};

/// What differs between the fake agents.
pub struct Dialect {
    /// The binary's name, which prefixes its errors.
    pub name: &'static str,
    /// The environment variable naming the fake's directory.
    pub dir_env: &'static str,
    /// Whether the client's message `received` is the one the script
    /// expects, `expected`.
    pub matches: fn(expected: &Value, received: &Value) -> Result<(), String>,
    /// Whether a script's `in` message is a request of the client's, whose
    /// ID the script's replies then answer.
    pub is_request: fn(&Value) -> bool,
    /// Whether a script's `out` message answers a request of the client's.
    pub is_reply: fn(&Value) -> bool,
    /// Answers a probe's stdin and stdout, then returns to exit.
    pub probe: fn(),
    /// What the agent's status command says when signed out.
    pub signed_out: &'static str,
}

/// The file in a fake's directory whose presence signs it out.
pub const SIGNED_OUT: &str = "signed-out";

/// Answers the agent's sign-in status check (run with
/// `CHASM_SIGN_IN_CHECK`) and its `login` and `auth login` commands, which
/// sign it in; `None` for anything else. Neither claims a script.
fn auth(dialect: &Dialect, dir: &Path) -> Option<i32> {
    let marker = dir.join(SIGNED_OUT);
    if std::env::var_os("CHASM_SIGN_IN_CHECK").is_some() {
        if marker.exists() {
            eprintln!("{}", dialect.signed_out);
            return Some(1);
        }
        println!("Signed in");
        return Some(0);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["login", ..] | ["auth", "login", ..] => {
            println!("Opening browser to sign in…");
            std::thread::sleep(Duration::from_millis(1500));
            let _ = std::fs::remove_file(&marker);
            println!("Signed in.");
            Some(0)
        }
        _ => None,
    }
}

/// Plays the process's script as `dialect`'s agent, and exits.
pub fn main(dialect: &Dialect) -> ! {
    let dir = PathBuf::from(
        std::env::var_os(dialect.dir_env).unwrap_or_else(|| fail(dialect, "no directory set")),
    );
    if let Some(code) = auth(dialect, &dir) {
        std::process::exit(code);
    }
    if std::env::var_os("CHASM_COMMAND_PROBE").is_some() {
        let k = claim(&dir, "probe-claimed").unwrap_or_else(|e| fail(dialect, &e));
        write_record(&dir, &format!("probe-record-{k}"), &record(false));
        (dialect.probe)();
        std::process::exit(0)
    }
    let n = claim(&dir, "claimed").unwrap_or_else(|e| fail(dialect, &e));
    write_record(&dir, &format!("record-{n}"), &record(true));
    let own = dir.join(format!("script-{n}"));
    let path = if own.exists() {
        own
    } else {
        dir.join("script-default")
    };
    let script = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| fail(dialect, &format!("reading {}: {e}", path.display())));
    let steps = parse(&script).unwrap_or_else(|e| fail(dialect, &e));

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
                respond,
            } => {
                let received = loop {
                    let mut line = String::new();
                    if stdin.read_line(&mut line).unwrap() == 0 {
                        fail(dialect, &format!("{at}: stdin closed, expected {msg}"));
                    }
                    let received: Value = serde_json::from_str(&line).unwrap_or_else(|e| {
                        fail(dialect, &format!("{at}: not JSON ({e}): {line}"))
                    });
                    if let Some(method) = received["method"].as_str()
                        && let Some(result) = respond.get(method)
                        && let Some(id) = received.get("id")
                        && (id.is_string() || id.is_number())
                    {
                        let reply = json!({"id": id, "result": result});
                        writeln!(stdout, "{reply}").unwrap();
                        stdout.flush().unwrap();
                        continue;
                    }
                    break received;
                };
                if let Err(why) = (dialect.matches)(&msg, &received) {
                    fail(
                        dialect,
                        &format!("{at}: {why}\nexpected {msg}\nreceived {received}"),
                    );
                }
                if let Some(pattern) = pattern
                    && !contains(&received, &pattern)
                {
                    fail(
                        dialect,
                        &format!("{at}: expected it to contain {pattern}\nreceived {received}"),
                    );
                }
                if (dialect.is_request)(&msg)
                    && let (Some(from), Some(to)) = (msg.get("id"), received.get("id"))
                {
                    ids.insert(from.to_string(), to.clone());
                }
            }
            Step::Emit(mut msg) => {
                if (dialect.is_reply)(&msg)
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
            Step::Wait(name) => wait_for(&dir, &name),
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
        fail(
            dialect,
            &format!("expected stdin to close, received {rest}"),
        );
    }
    std::process::exit(0)
}

/// How this process was started; a script's own also has its pid.
fn record(own: bool) -> Value {
    let mut record = json!({
        "args": std::env::args().skip(1).collect::<Vec<_>>(),
        "cwd": std::env::current_dir().unwrap(),
        "env": std::env::vars().collect::<HashMap<_, _>>(),
    });
    if own {
        record["pid"] = std::process::id().into();
    }
    record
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

fn fail(dialect: &Dialect, message: &str) -> ! {
    eprintln!("{}: {message}", dialect.name);
    std::process::exit(99);
}

/// Writes `record` to `name` in `dir` whole: a test that sees the file
/// can read it at once.
pub fn write_record(dir: &Path, name: &str, record: &Value) {
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, record.to_string()).unwrap();
    std::fs::rename(tmp, dir.join(name)).unwrap();
}
