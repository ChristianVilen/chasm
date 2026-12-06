//! `chasmd`: the controller daemon for the channel in `CHASM_CHANNEL` or the
//! build's default. `chasm ctl start` runs it detached.
//!
//! Exits 0 after a `Shutdown` request, SIGTERM or SIGINT, and 3 if another
//! chasmd already runs on the channel, or 0 then too when started for the
//! LaunchAgent ([`LAUNCH_AGENT_ENV`]).

use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;

use chasm_core::channel::ChannelPaths;
use chasm_core::daemon::LAUNCH_AGENT_ENV;
use chasm_daemon::{Daemon, StartError};

const ALREADY_RUNNING: u8 = 3;

fn main() -> ExitCode {
    // Block the stop signals in every thread, so the waiter below is the
    // only one to receive them and shutdown runs `Daemon`'s cleanup.
    // SAFETY: `set` is initialized by sigemptyset before use.
    let set = unsafe {
        let mut set = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    let paths = match ChannelPaths::current() {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("chasmd: {e}");
            return ExitCode::FAILURE;
        }
    };
    let channel = paths.channel.clone();
    let daemon = match Daemon::start(paths) {
        Ok(daemon) => daemon,
        Err(e @ StartError::AlreadyRunning) => {
            eprintln!("chasmd: {e} ({channel})");
            if std::env::var_os(LAUNCH_AGENT_ENV).is_some_and(|v| v == "1") {
                return ExitCode::SUCCESS;
            }
            return ExitCode::from(ALREADY_RUNNING);
        }
        Err(e) => {
            eprintln!("chasmd: {e}");
            return ExitCode::FAILURE;
        }
    };
    eprintln!(
        "chasmd: pid {} channel {channel} epoch {}",
        std::process::id(),
        daemon.epoch()
    );
    let (stop_tx, stop_rx) = mpsc::channel();
    thread::spawn({
        let stop_tx = stop_tx.clone();
        move || {
            let mut sig = 0;
            // SAFETY: `set` and `sig` are valid.
            unsafe { libc::sigwait(&set, &mut sig) };
            let _ = stop_tx.send(());
        }
    });
    if let Err(e) = daemon.serve(stop_tx) {
        eprintln!("chasmd: cannot serve chasmd.sock: {e}");
        return ExitCode::FAILURE;
    }
    let blockers = daemon.recover();
    if blockers.is_empty() {
        eprintln!("chasmd: recovered; the scheduler is enabled");
    } else {
        eprintln!("chasmd: recovered; the scheduler stays off until blockers clear");
    }
    eprint!("{}", daemon.status().to_lines());
    let _ = stop_rx.recv();
    eprintln!("chasmd: shutting down");
    drop(daemon);
    ExitCode::SUCCESS
}
