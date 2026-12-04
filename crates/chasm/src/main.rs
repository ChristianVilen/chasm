use std::fs::OpenOptions;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use chasm_core::channel::{CHANNEL_ENV, ChannelPaths};
use chasm_daemon::ctl::{self, Phase, Response};
use chasm_daemon::singleton::DaemonLock;
use chasm_run::session_dir::RUN_TOKEN_ENV;

/// Overrides where `chasm ctl start` finds `chasmd`; by default it is the
/// `chasmd` next to this executable.
const CHASMD_BIN_ENV: &str = "CHASMD_BIN";
const CHASMD_LOG: &str = "chasmd.log";
const START_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Parser)]
#[command(name = "chasm", about = "Agent session manager")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Inspect and control chasm from scripts, agents and tests
    #[command(subcommand)]
    Ctl(Ctl),
}

#[derive(Subcommand)]
enum Ctl {
    /// Print the resolved channel and its directories
    Channel,
    /// Start the channel's chasmd detached and wait until it has recovered
    Start,
    /// Print the running chasmd's recovery state
    Status,
    /// Stop the channel's chasmd, leaving its shims running
    Stop,
}

fn main() -> Result<ExitCode> {
    let Commands::Ctl(ctl) = Cli::parse().command;
    let paths = ChannelPaths::current()?;
    match ctl {
        Ctl::Channel => {
            println!("channel={}", paths.channel);
            println!("data_dir={}", paths.data_dir.display());
            println!("runtime_dir={}", paths.runtime_dir.display());
        }
        Ctl::Start => start(&paths)?,
        Ctl::Status => match status(&paths)? {
            Some(status) => print!("{}", status.to_lines()),
            None => {
                eprintln!("chasmd is not running on channel {}", paths.channel);
                return Ok(ExitCode::FAILURE);
            }
        },
        Ctl::Stop => stop(&paths)?,
    }
    Ok(ExitCode::SUCCESS)
}

/// The running chasmd's status, or `None` if none answers.
fn status(paths: &ChannelPaths) -> Result<Option<ctl::Status>> {
    match ctl::request(paths, &ctl::Request::Status) {
        Ok(Response::Status(status)) => Ok(Some(status)),
        Ok(other) => bail!("unexpected response {other:?}"),
        Err(e) if not_running(&e) => Ok(None),
        Err(e) => Err(e).context("cannot reach chasmd"),
    }
}

fn not_running(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Asks chasmd to stop and waits until it has released the channel's lock,
/// so a `start` right after finds the channel free. A chasmd that holds
/// the lock but doesn't answer yet is asked once it does.
fn stop(paths: &ChannelPaths) -> Result<()> {
    let deadline = Instant::now() + START_TIMEOUT;
    let mut first = true;
    loop {
        let current = status(paths)?;
        if current.is_none() && lock_free(paths)? {
            println!("{}", if first { "not running" } else { "stopped" });
            return Ok(());
        }
        first = false;
        if current.is_some_and(|s| !s.stopping) {
            match ctl::request(paths, &ctl::Request::Shutdown) {
                Ok(_) => {}
                Err(e) if not_running(&e) => {}
                Err(e) => return Err(e).context("cannot reach chasmd"),
            }
        }
        if Instant::now() >= deadline {
            bail!("chasmd did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether no chasmd holds the channel's lock. Taken and released at once.
fn lock_free(paths: &ChannelPaths) -> Result<bool> {
    if !paths.data_dir.exists() {
        return Ok(true);
    }
    let lock = DaemonLock::try_acquire(&paths.data_dir).context("cannot check chasmd.lock")?;
    Ok(lock.is_some())
}

/// Waits until a chasmd serving the channel has finished recovery, starting
/// one whenever nobody answers and the channel's lock is free: at first,
/// and again if the chasmd it was waiting for exits.
fn start(paths: &ChannelPaths) -> Result<()> {
    let deadline = Instant::now() + START_TIMEOUT;
    let log_path = paths.data_dir.join(CHASMD_LOG);
    let mut child: Option<Child> = None;
    loop {
        if let Some(chasmd) = &mut child
            && let Some(exit) = chasmd.try_wait()?
        {
            // 3: another chasmd holds the channel, starting or stopping.
            if exit.code() != Some(3) {
                bail!("chasmd exited with {exit}; see {}", log_path.display());
            }
            child = None;
        }
        // A stopping chasmd is about to let go of the channel.
        let current = status(paths)?.filter(|s| !s.stopping);
        match &current {
            Some(status) if status.phase == Phase::Ready => {
                if child.as_ref().is_none_or(|c| c.id() != status.pid) {
                    println!("already running");
                }
                print!("{}", status.to_lines());
                return Ok(());
            }
            Some(_) => {}
            None if child.is_none() && lock_free(paths)? => {
                std::fs::create_dir_all(&paths.data_dir)?;
                child = Some(spawn_chasmd(paths, &log_path)?);
            }
            None => {}
        }
        if Instant::now() >= deadline {
            bail!(
                "chasmd did not finish recovery on channel {}{}; see {}",
                paths.channel,
                blockers(current.as_ref()),
                log_path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Runs chasmd detached, logging to `log_path`.
fn spawn_chasmd(paths: &ChannelPaths, log_path: &Path) -> Result<Child> {
    let chasmd = match std::env::var_os(CHASMD_BIN_ENV) {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()?.with_file_name("chasmd"),
    };
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .with_context(|| format!("cannot open {}", log_path.display()))?;
    let mut command = Command::new(&chasmd);
    command
        .env(CHANNEL_ENV, paths.channel.as_str())
        // Started from a chasm terminal, chasmd would otherwise carry that
        // run's token and be ended with the run's leftovers.
        .env_remove(RUN_TOKEN_ENV)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // SAFETY: setsid is async-signal-safe. chasmd leaves this terminal's
    // session, so closing the terminal doesn't end it.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command
        .spawn()
        .with_context(|| format!("cannot start {}", chasmd.display()))
}

/// What a chasmd that isn't ready reports as keeping its scheduler off, as
/// a suffix for an error.
fn blockers(status: Option<&ctl::Status>) -> String {
    match status {
        Some(status) if !status.blockers.is_empty() => {
            format!(":\n  {}", status.blockers.join("\n  "))
        }
        _ => String::new(),
    }
}
