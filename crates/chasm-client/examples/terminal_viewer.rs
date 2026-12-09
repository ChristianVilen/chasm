//! A line-mode terminal viewer on a PTY shim, through
//! [`chasm_client::terminal::Viewer`].
//!
//! ```text
//! cargo run -p chasm-client --example terminal_viewer -- spawn [chasm-shim]
//! cargo run -p chasm-client --example terminal_viewer -- attach <terminal-id> [run]
//! ```
//!
//! `spawn` starts `chasm-shim --pty` running `$SHELL` (default
//! `target/debug/chasm-shim`; build it with `cargo build -p chasm-shim`) on
//! the current channel (`CHASM_CHANNEL`, `chasm ctl channel`) and attaches
//! to it; the shell keeps running after the example exits, until `exit`.
//! `attach` attaches to run `run` (default 1) of an existing terminal.
//!
//! Each line typed goes to the shell, followed by Enter. Lines starting
//! with `/` stay local: `/detach` closes the viewer, `/attach` opens a new
//! one on the same run, `/quit` exits. The screen is printed after each
//! batch of changes.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;

use chasm_client::terminal::{Status, Viewer};
use chasm_core::channel::ChannelPaths;
use chasm_model::{RunSeq, TerminalId};
use chasm_run::session_dir::{self, INTENT, Intent};
use chasm_shim_protocol::{InputEvent, Key, Mods, ShimKind};

type Result<T> = std::result::Result<T, String>;

fn main() {
    if let Err(e) = run() {
        eprintln!("terminal_viewer: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let paths = ChannelPaths::current().map_err(|e| e.to_string())?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (terminal, run) = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["spawn"] => (spawn(&paths, "target/debug/chasm-shim".into())?, RunSeq(1)),
        ["spawn", shim] => (spawn(&paths, shim.into())?, RunSeq(1)),
        ["attach", id] => (id.parse()?, RunSeq(1)),
        ["attach", id, run] => (
            id.parse()?,
            RunSeq(run.parse().map_err(|e| format!("run {run:?}: {e}"))?),
        ),
        _ => return Err("usage: terminal_viewer (spawn [chasm-shim] | attach <id> [run])".into()),
    };
    println!(
        "channel {}, terminal {terminal}, run {run}",
        paths.channel.as_str()
    );

    let (wake, woken) = mpsc::sync_channel(1);
    // The viewer, and how many have been opened, so the printer shows each
    // one's status afresh.
    let current: Arc<Mutex<(u64, Option<Viewer>)>> = Arc::default();
    let open = || {
        let wake: SyncSender<()> = wake.clone();
        Viewer::open(paths.clone(), terminal, run, move || {
            let _ = wake.try_send(());
        })
    };
    *current.lock().unwrap() = (1, Some(open()));

    let printer = current.clone();
    thread::spawn(move || {
        let mut last_status = None;
        while woken.recv().is_ok() {
            let guard = printer.lock().unwrap();
            let (opened, Some(viewer)) = &*guard else {
                continue;
            };
            let updates = viewer.take_updates();
            let status = (*opened, updates.status.clone());
            if last_status.as_ref() != Some(&status) {
                println!("-- {}", describe(&updates.status));
                last_status = Some(status);
            }
            for effect in &updates.effects {
                println!("-- effect: {effect:?}");
            }
            for refused in &updates.refusals {
                println!("-- refused: {refused}");
            }
            if updates.screen_changed {
                viewer.with_screen(|screen| {
                    let Some(screen) = screen else { return };
                    let text = screen.text();
                    let end = text
                        .iter()
                        .rposition(|r| !r.is_empty())
                        .map_or(0, |i| i + 1);
                    println!("-- screen {}x{}", screen.size.0, screen.size.1);
                    for row in &text[..end] {
                        println!("| {row}");
                    }
                });
            }
        }
    });

    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        match line.as_str() {
            "/quit" => break,
            "/detach" => {
                current.lock().unwrap().1.take();
                println!("-- detached");
            }
            "/attach" => {
                let mut guard = current.lock().unwrap();
                guard.1.take();
                *guard = (guard.0 + 1, Some(open()));
                println!("-- attaching");
            }
            _ => {
                let guard = current.lock().unwrap();
                let Some(viewer) = guard.1.as_ref() else {
                    println!("-- detached; /attach first");
                    continue;
                };
                if let Err(e) = viewer.input(InputEvent::Paste(line)) {
                    println!("-- not sent: {e}");
                } else if let Err(e) =
                    viewer.input(InputEvent::key(Key::Enter, Mods::default(), None))
                {
                    println!("-- line sent without Enter: {e}");
                }
            }
        }
        std::io::stdout().flush().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn describe(status: &Status) -> String {
    match status {
        Status::Connecting => "connecting".into(),
        Status::Ready(a) => format!(
            "attached: connection {}, child pid {}, shim build {}, features {:#x}",
            a.conn, a.child_pid, a.build_id, a.features.0
        ),
        Status::Exited { status, signal } => {
            format!("exited: status {status:?}, signal {signal:?}")
        }
        Status::Failed(failure) => format!("failed: {failure}"),
    }
}

/// Starts `chasm-shim --pty` running the user's shell as run 1 of a new
/// terminal, in a session directory under the system temp directory.
fn spawn(paths: &ChannelPaths, shim: PathBuf) -> Result<TerminalId> {
    let terminal = TerminalId(ulid::Ulid::generate());
    let dir = std::env::temp_dir().join(format!("chasm-terminal-viewer-{terminal}"));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let intent = Intent {
        session_id: terminal.to_string(),
        run_id: RunSeq(1).to_string(),
        kind: ShimKind::Pty,
        run_token: session_dir::new_run_token().map_err(|e| e.to_string())?,
        channel: paths.channel.as_str().to_owned(),
        argv: vec![shell],
        cwd: std::env::current_dir().ok(),
        env: [("TERM".to_owned(), "xterm-256color".to_owned())].into(),
        size: Some((80, 24)),
        sync_markers: Vec::new(),
        redact: Vec::new(),
        scrollback: None,
        direnv_keys: Vec::new(),
    };
    session_dir::write_json_atomic(&dir, INTENT, &intent).map_err(|e| e.to_string())?;
    paths.ensure_shim_socket_dir().map_err(|e| e.to_string())?;
    // The shim starts its own session, so it outlives this process. The
    // viewer retries while the shim binds its socket.
    Command::new(&shim)
        .arg("--pty")
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{}: {e}", shim.display()))?;
    println!("session directory {}", dir.display());
    Ok(terminal)
}
