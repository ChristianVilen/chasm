//! `chasmd`: the controller daemon for the channel in `CHASM_CHANNEL` or the
//! build's default. `chasm ctl start` runs it detached.
//!
//! Exits 0 after a `Shutdown` request, SIGTERM or SIGINT, and 3 if another
//! chasmd already runs on the channel, or 0 then too, after a short wait for
//! it, when started for the LaunchAgent ([`LAUNCH_AGENT_ENV`]). On a
//! `demo-*` channel it also ends its runs and exits 0 once no app has been
//! connected and no real agent has run for ten minutes, or
//! [`DEMO_IDLE_ENV`] seconds.

#[macro_use]
#[path = "../stderr.rs"]
mod stderr;

use std::process::ExitCode;
use std::sync::mpsc;
#[cfg(unix)]
use std::thread;
use std::time::{Duration, Instant};

use chasm_core::channel::ChannelPaths;
use chasm_core::daemon::{LAUNCH_AGENT_ENV, LAUNCH_AGENT_WAIT};
use chasm_daemon::{Daemon, StartError};

const ALREADY_RUNNING: u8 = 3;
/// The directory of chasmd's temporary files.
const SCRATCH_DIR: &str = "tmp";
/// Overrides a `demo-*` chasmd's idle timeout, in seconds.
const DEMO_IDLE_ENV: &str = "CHASM_DEMO_IDLE_SECS";

fn main() -> ExitCode {
    #[cfg(windows)]
    if std::env::var_os("HOME").is_none()
        && let Some(home) = std::env::var_os("USERPROFILE")
    {
        // SAFETY: startup is single-threaded.
        unsafe { std::env::set_var("HOME", home) };
    }
    let started = std::time::Instant::now();
    let stage = |what: &str| {
        eprintln!(
            "chasmd: startup: {what} +{} ms",
            started.elapsed().as_millis()
        );
    };
    chasm_core::startup("chasmd", chasm_build::BUILD_ID);
    // A desktop session's or launchd's PATH often lacks what the user's
    // shell adds.
    #[cfg(unix)]
    if chasm_daemon::shell_env::wanted() {
        // SAFETY: no other thread has started yet.
        unsafe { chasm_daemon::shell_env::adopt() };
    }
    // Block the stop signals in every thread, so the waiter below is the
    // only one to receive them and shutdown runs `Daemon`'s cleanup.
    // SAFETY: `set` is initialized by sigemptyset before use.
    #[cfg(unix)]
    let set = unsafe {
        let mut set = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    stage("environment");
    chasm_core::fds::raise_limit_logged("chasmd");
    let paths = match ChannelPaths::current() {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("chasmd: {e}");
            return ExitCode::FAILURE;
        }
    };
    let channel = paths.channel.clone();
    // Titles read this channel's session links as mentions.
    chasm_model::link::set_scheme(chasm_model::link::scheme_for_channel(channel.as_str()));
    let scratch = if cfg!(target_os = "linux") {
        &paths.runtime_dir
    } else {
        &paths.data_dir
    }
    .join(SCRATCH_DIR);
    let launchd = std::env::var_os(LAUNCH_AGENT_ENV).is_some_and(|v| v == "1");
    let deadline = Instant::now() + LAUNCH_AGENT_WAIT;
    let start = loop {
        match Daemon::start(paths.clone()) {
            Err(StartError::AlreadyRunning) if launchd && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => break result,
        }
    };
    let daemon = match start {
        Ok(daemon) => daemon,
        Err(e @ StartError::AlreadyRunning) => {
            eprintln!("chasmd: {e} ({channel})");
            if launchd {
                return ExitCode::SUCCESS;
            }
            return ExitCode::from(ALREADY_RUNNING);
        }
        Err(e) => {
            eprintln!("chasmd: {e}");
            return ExitCode::FAILURE;
        }
    };
    use_scratch(&scratch);
    eprintln!(
        "chasmd: pid {} channel {channel} epoch {}",
        std::process::id(),
        daemon.epoch()
    );
    let (stop_tx, stop_rx) = mpsc::channel();
    #[cfg(windows)]
    static STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler,
        };
        static STOP: std::sync::OnceLock<mpsc::Sender<()>> = std::sync::OnceLock::new();
        unsafe extern "system" fn stop(event: u32) -> i32 {
            if !STOP.get().is_some_and(|tx| tx.send(()).is_ok()) {
                return 0;
            }
            // On close, Windows tears down the process when this handler returns.
            if !matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
                let deadline = std::time::Instant::now() + Duration::from_secs(4);
                while !STOPPED.load(std::sync::atomic::Ordering::Acquire)
                    && std::time::Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            1
        }
        let _ = STOP.set(stop_tx.clone());
        // SAFETY: the handler and sender live for the process lifetime.
        if unsafe { SetConsoleCtrlHandler(Some(stop), 1) } == 0 {
            eprintln!(
                "chasmd: console handler: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    #[cfg(unix)]
    thread::spawn({
        let stop_tx = stop_tx.clone();
        move || {
            let mut sig = 0;
            // SAFETY: `set` and `sig` are valid.
            unsafe { libc::sigwait(&set, &mut sig) };
            let _ = stop_tx.send(());
        }
    });
    if let Err(e) = daemon.serve(stop_tx.clone()) {
        eprintln!("chasmd: cannot serve chasmd.sock: {e}");
        return ExitCode::FAILURE;
    }
    stage("serving");
    let blockers = daemon.recover();
    stage("recovered");
    if blockers.is_empty() {
        eprintln!("chasmd: recovered; the scheduler is enabled");
    } else {
        eprintln!("chasmd: recovered; the scheduler stays off until chasmd restarts");
    }
    eprintln!("{}", daemon.status().to_lines().trim_end());
    // Once recovery has found the runs it may have to wait for.
    if channel.as_str().starts_with("demo-") {
        daemon.exit_when_idle(demo_idle_timeout(), stop_tx);
    }
    let _ = stop_rx.recv();
    eprintln!("chasmd: shutting down");
    drop(daemon);
    #[cfg(windows)]
    STOPPED.store(true, std::sync::atomic::Ordering::Release);
    ExitCode::SUCCESS
}

/// How long a `demo-*` chasmd stays up with no app connected and no real
/// agent running: [`DEMO_IDLE_ENV`] seconds if set, else ten minutes.
fn demo_idle_timeout() -> Duration {
    std::env::var(DEMO_IDLE_ENV)
        .ok()
        .and_then(|secs| secs.parse().ok())
        .map_or(Duration::from_secs(600), Duration::from_secs)
}

/// Keeps chasmd's temporary files in `dir`, emptied first: a temporary
/// file outlives a chasmd that ends without unwinding the thread holding
/// it, as one killed does, and the next chasmd of the channel removes it.
/// Its children's `TMPDIR` stays as it was. Called once the channel's lock
/// is held, so no other chasmd uses `dir`.
fn use_scratch(dir: &std::path::Path) {
    let _ = std::fs::remove_dir_all(dir);
    match std::fs::create_dir_all(dir) {
        Ok(()) => {
            let _ = tempfile::env::override_temp_dir(dir);
        }
        Err(e) => eprintln!(
            "chasmd: cannot make {}: {e}; using the system's",
            dir.display()
        ),
    }
}
