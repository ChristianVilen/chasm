use std::fs::OpenOptions;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use chasm_core::channel::{CHANNEL_ENV, ChannelPaths};
use chasm_daemon::ctl::{self, Phase, Response};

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

/// Asks chasmd to stop and waits until its process has exited, so a `start`
/// right after doesn't find it still holding the channel.
fn stop(paths: &ChannelPaths) -> Result<()> {
    let Some(pid) = status(paths)?.map(|s| s.pid) else {
        println!("not running");
        return Ok(());
    };
    match ctl::request(paths, &ctl::Request::Shutdown) {
        Ok(_) => {}
        Err(e) if not_running(&e) => {}
        Err(e) => return Err(e).context("cannot reach chasmd"),
    }
    let deadline = Instant::now() + START_TIMEOUT;
    // SAFETY: signal 0 only checks that the process exists.
    while unsafe { libc::kill(pid as i32, 0) } == 0 {
        if Instant::now() >= deadline {
            bail!("chasmd {pid} did not exit");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("stopped");
    Ok(())
}

/// Starts chasmd unless one is running, then waits until whichever chasmd
/// serves the channel has finished recovery.
fn start(paths: &ChannelPaths) -> Result<()> {
    let deadline = Instant::now() + START_TIMEOUT;
    if status(paths)?.is_some() {
        println!("already running");
        print!("{}", wait_ready(paths, deadline)?.to_lines());
        return Ok(());
    }
    let chasmd = match std::env::var_os(CHASMD_BIN_ENV) {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()?.with_file_name("chasmd"),
    };
    std::fs::create_dir_all(&paths.data_dir)?;
    let log_path = paths.data_dir.join(CHASMD_LOG);
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("cannot open {}", log_path.display()))?;
    let mut command = Command::new(&chasmd);
    command
        .env(CHANNEL_ENV, paths.channel.as_str())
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
    let mut child = command
        .spawn()
        .with_context(|| format!("cannot start {}", chasmd.display()))?;
    loop {
        if let Some(exit) = child.try_wait()? {
            // Lost a race with another chasmd starting on the channel.
            if exit.code() == Some(3) {
                println!("already running");
                print!("{}", wait_ready(paths, deadline)?.to_lines());
                return Ok(());
            }
            bail!("chasmd exited with {exit}; see {}", log_path.display());
        }
        let current = status(paths)?.filter(|s| s.pid == child.id());
        if let Some(status) = &current
            && status.phase == Phase::Ready
        {
            print!("{}", status.to_lines());
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!(
                "chasmd did not finish recovery{}; see {}",
                blockers(current.as_ref()),
                log_path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Polls until the channel's chasmd has finished recovery.
fn wait_ready(paths: &ChannelPaths, deadline: Instant) -> Result<ctl::Status> {
    loop {
        let current = status(paths)?;
        if let Some(status) = &current
            && status.phase == Phase::Ready
        {
            return Ok(current.unwrap());
        }
        if Instant::now() >= deadline {
            bail!(
                "chasmd did not finish recovery on channel {}{}",
                paths.channel,
                blockers(current.as_ref())
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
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
