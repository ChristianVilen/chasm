//! Daemon lifecycle (`start`/`stop`/`restart`/`upgrade`/`status`/`crashes`)
//! and `chasmd` control-socket client helpers.

use std::io::{self, Write};
use std::process::{Child, ExitCode};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chasm_client::ctl::{self, Phase, Response};
use chasm_client::{Config, Incompatible, Replace, Upgrade};
use chasm_core::channel::ChannelPaths;
use chasm_core::daemon::{self, ALREADY_RUNNING};
use chasm_protocol::{ClientKind, Refusal};

const START_TIMEOUT: Duration = Duration::from_secs(30);
/// How often `tail --follow` asks for new lines.
const TAIL_POLL: Duration = Duration::from_millis(200);

pub(crate) fn request(paths: &ChannelPaths, request: ctl::Request) -> Result<Response> {
    respond(paths, ctl::request(paths, &request))
}

/// Sends a request that changes nothing on `session`, connecting it first
/// if it is `None` and keeping it for the next request if it answered,
/// failing on its `Error`.
pub(crate) fn ask(
    paths: &ChannelPaths,
    session: &mut Option<ctl::Session>,
    request: &ctl::Request,
) -> Result<Response> {
    let mut result = exchange(paths, session, request);
    // chasmd can drop a connection, as one exiting does: the request, which
    // changes nothing, goes again on a new one.
    if result.as_ref().is_err_and(gone) {
        result = exchange(paths, session, request);
    }
    respond(paths, result)
}

/// One request on `session`, connected first if it is `None`; the session
/// stays only if it answered.
fn exchange(
    paths: &ChannelPaths,
    session: &mut Option<ctl::Session>,
    request: &ctl::Request,
) -> io::Result<Response> {
    let mut connected = match session.take() {
        Some(connected) => connected,
        None => ctl::Session::connect(paths)?,
    };
    let response = connected.request(request)?;
    *session = Some(connected);
    Ok(response)
}

/// chasmd's response, or its `Error`, or why it couldn't answer.
pub(crate) fn respond(paths: &ChannelPaths, result: io::Result<Response>) -> Result<Response> {
    match result {
        Ok(Response::Error(e)) => bail!("{e}"),
        Ok(response) => Ok(response),
        Err(e) if not_running(&e) => bail!("chasmd is not running on channel {}", paths.channel),
        Err(e) => Err(e).context("cannot reach chasmd"),
    }
}

/// Prints the current run's lines from `from` on, raw; with `follow`,
/// until that run has ended and every line is out, even if the session
/// goes on in another.
pub(crate) fn tail(
    paths: &ChannelPaths,
    session: &str,
    follow: bool,
    mut from: u64,
) -> Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let mut conn = None;
    let mut run = None;
    loop {
        let request = ctl::Request::Tail {
            session_id: session.to_owned(),
            from_offset: from,
            run_id: run.clone(),
        };
        let Response::Tail(tail) = ask(paths, &mut conn, &request)? else {
            bail!("unexpected response");
        };
        // In offset order, a skipped line's note where it would be.
        let mut skipped = tail.skipped.iter().peekable();
        for line in &tail.lines {
            while let Some(s) = skipped.next_if(|s| s.offset < line.offset) {
                stdout.flush()?;
                eprintln!("chasm: skipped a {}-byte line at {}", s.len, s.offset);
            }
            stdout.write_all(&line.bytes)?;
        }
        stdout.flush()?;
        for s in skipped {
            eprintln!("chasm: skipped a {}-byte line at {}", s.len, s.offset);
        }
        let more = tail.next_offset > from;
        from = tail.next_offset;
        run = Some(tail.run_id.clone());
        if let Some(ended) = &tail.ended {
            eprintln!("chasm: run {} ended: {ended:?}", tail.run_id);
            return Ok(ExitCode::SUCCESS);
        }
        if !follow {
            return Ok(ExitCode::SUCCESS);
        }
        if !more {
            std::thread::sleep(TAIL_POLL);
        }
    }
}

/// The running chasmd's status, or `None` if none answers.
pub(crate) fn status(paths: &ChannelPaths) -> Result<Option<ctl::Status>> {
    match probe(paths)? {
        Probe::Running(status) => Ok(Some(*status)),
        Probe::NotRunning => Ok(None),
        Probe::OtherProtocol(e) => Err(e).context("cannot reach chasmd"),
    }
}

/// Prints each outbox row, a page at a time.
pub(crate) fn print_outbox(paths: &ChannelPaths) -> Result<()> {
    let mut session = ctl::Session::connect(paths).context("cannot reach chasmd")?;
    let mut after = 0;
    loop {
        let request = ctl::Request::Outbox {
            after,
            limit: ctl::OUTBOX_PAGE,
        };
        let page = match session.request(&request).context("cannot reach chasmd")? {
            Response::Outbox(page) => page,
            other => bail!(crate::unexpected("response", other)),
        };
        for entry in &page.entries {
            print!("{}", entry.to_line());
        }
        match page.next {
            Some(next) => after = next,
            None => return Ok(()),
        }
    }
}

/// What answers on the channel's socket.
enum Probe {
    Running(Box<ctl::Status>),
    NotRunning,
    /// A chasmd that refuses this build's protocol.
    OtherProtocol(io::Error),
}

fn probe(paths: &ChannelPaths) -> Result<Probe> {
    probe_result(ctl::request(paths, &ctl::Request::Status))
}

fn probe_result(result: io::Result<Response>) -> Result<Probe> {
    match result {
        Ok(Response::Status(status)) => Ok(Probe::Running(Box::new(status))),
        // The socket can still accept a status request after the worker
        // pool has closed. Start and stop still wait for the channel lock.
        Ok(Response::Error(message)) if message == "chasmd is shutting down" => {
            Ok(Probe::NotRunning)
        }
        Ok(other) => bail!(crate::unexpected("response", other)),
        Err(e) if gone(&e) => Ok(Probe::NotRunning),
        Err(e) if matches!(ctl::Refused::of(&e), Some(Refusal::Protocol { .. })) => {
            Ok(Probe::OtherProtocol(e))
        }
        Err(e) => Err(e).context("cannot reach chasmd"),
    }
}

/// This build as a client of chasmd.
pub(crate) fn config(paths: &ChannelPaths) -> Config {
    Config {
        channel: paths.channel.to_string(),
        kind: ClientKind::Ctl,
        build_id: chasm_build::BUILD_ID.to_owned(),
        build_seq: chasm_build::BUILD_SEQ,
    }
}

/// The error for a reply of a kind the request can't produce.
pub(crate) fn unexpected(what: &str, got: impl std::fmt::Debug) -> anyhow::Error {
    anyhow::anyhow!("unexpected {what} {got:?}")
}

/// Handles the connection events every command treats alike: reports a
/// failed connection attempt and fails when chasmd won't serve this build.
pub(crate) fn connection_event(event: &chasm_client::Event) -> Result<()> {
    match event {
        chasm_client::Event::ConnectFailed(e) => eprintln!("chasm: cannot connect: {e}"),
        chasm_client::Event::State(chasm_client::ConnState::Incompatible(why)) => {
            bail!(incompatible(why))
        }
        _ => {}
    }
    Ok(())
}

/// Maps a failed fetch to an error naming what was fetched.
pub(crate) fn fetch_failed(what: &str, error: chasm_protocol::FetchError) -> anyhow::Error {
    use chasm_protocol::FetchError;
    match error {
        FetchError::Internal { message } => anyhow::anyhow!("{what} failed: {message}"),
        FetchError::Superseded {} => anyhow::anyhow!("{what} superseded"),
        other => anyhow::anyhow!("{what} failed: {other:?}"),
    }
}

/// Why chasmd won't serve this build, for an error.
pub(crate) fn incompatible(why: &Incompatible) -> String {
    match why {
        Incompatible::Refused(reason) => ctl::Refused(reason.clone()).to_string(),
        Incompatible::Protocol(protocol) => {
            format!("chasmd answered with protocol {protocol}, which this chasm doesn't speak")
        }
    }
}

/// Asks a chasmd that refuses this build's protocol to exit for it, as a
/// newer client replaces an older chasmd. Fails if chasmd refuses, being
/// newer.
fn replace_older(paths: &ChannelPaths) -> Result<()> {
    match chasm_client::shutdown_older(paths, &config(paths).hello()) {
        Ok(Upgrade::Welcomed | Upgrade::Asked) => Ok(()),
        Ok(Upgrade::Refused(reason)) => bail!("chasmd refused to stop for this build: {reason:?}"),
        Err(e) if gone(&e) => Ok(()),
        Err(e) => Err(e).context("cannot reach chasmd"),
    }
}

/// Whether no chasmd listens on the channel's socket.
fn not_running(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Whether no chasmd answers: none listens, or the one there dropped the
/// connection, as one that is exiting does. Only for requests that change
/// nothing or that waiting on the lock confirms.
fn gone(e: &io::Error) -> bool {
    not_running(e)
        || matches!(
            e.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::NotConnected
        )
}

/// Asks chasmd to stop and waits until it has released the channel's lock,
/// so a `start` right after finds the channel free. A chasmd that holds
/// the lock but doesn't answer yet is asked once it does.
///
/// A chasmd that refuses this build's protocol is asked once to exit for it
/// with `ShutdownForUpgrade`.
pub(crate) fn stop(paths: &ChannelPaths) -> Result<()> {
    let stopped = stop_with(paths, || std::thread::sleep(Duration::from_millis(20)))?;
    println!("{}", if stopped { "stopped" } else { "not running" });
    Ok(())
}

/// [`stop`]'s loop, calling `between_polls` before each poll after the
/// first. Returns whether a chasmd was there to stop.
fn stop_with(paths: &ChannelPaths, mut between_polls: impl FnMut()) -> Result<bool> {
    let deadline = Instant::now() + START_TIMEOUT;
    let mut first = true;
    let mut asked = false;
    loop {
        let current = match probe(paths)? {
            Probe::Running(status) => Some(status),
            Probe::NotRunning => None,
            Probe::OtherProtocol(_) => {
                if !asked {
                    replace_older(paths)?;
                    asked = true;
                }
                first = false;
                None
            }
        };
        if current.is_none() && lock_free(paths)? {
            return Ok(!first);
        }
        first = false;
        if current.is_some_and(|s| !s.stopping) {
            match ctl::request(paths, &ctl::Request::Shutdown) {
                Ok(_) => {}
                Err(e) if gone(&e) => {}
                Err(e) => return Err(e).context("cannot reach chasmd"),
            }
        }
        if Instant::now() >= deadline {
            bail!("chasmd did not exit");
        }
        between_polls();
    }
}

/// Stops the chasmd that answers now, waits until it has let go of the
/// channel, and starts one as [`start`] does: under the LaunchAgent if one
/// is loaded. Only the chasmd first asked is stopped; one that took its
/// place meanwhile is the restart.
pub(crate) fn restart(paths: &ChannelPaths) -> Result<()> {
    let deadline = Instant::now() + START_TIMEOUT;
    let epoch = match probe(paths)? {
        Probe::Running(status) => Some(status.epoch),
        // `start` replaces one of another protocol.
        Probe::NotRunning | Probe::OtherProtocol(_) => None,
    };
    if let Some(epoch) = epoch {
        loop {
            // The old one is gone once the lock is free, or another
            // answers; it is asked until it says it is stopping.
            let asking = match probe(paths)? {
                Probe::Running(status) if status.epoch == epoch => !status.stopping,
                Probe::Running(_) | Probe::OtherProtocol(_) => break,
                Probe::NotRunning if lock_free(paths)? => break,
                Probe::NotRunning => false,
            };
            if asking {
                shutdown_epoch(paths, epoch)?;
            }
            if Instant::now() >= deadline {
                bail!("chasmd did not exit");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    start(paths)
}

/// Replaces a chasmd of an older build than this one, of this protocol or
/// another, with this build's, as an update's new CLI does: asks it to exit
/// (`ShutdownForUpgrade`), then starts this build's chasmd as [`start`] does
/// and waits until it serves ([`wait_serving`]). Shims keep running. With
/// `start_none`, also starts chasmd if none runs.
pub(crate) fn upgrade(paths: &ChannelPaths, start_none: bool) -> Result<()> {
    let ours = chasm_build::BUILD_ID;
    let old = match chasm_client::replace_older_build(paths, &config(paths).hello()) {
        Ok(Replace::Current {
            build_id,
            build_seq,
            phase,
        }) => {
            if build_seq > chasm_build::BUILD_SEQ {
                println!("chasmd runs {build_id}, newer than this build ({ours}); left running");
                return Ok(());
            }
            // A chasmd of this build that welcomed us must serve; one that
            // refused this build's protocol can't be this build.
            if phase.is_some() {
                wait_serving(paths)?;
            }
            println!("chasmd already runs {build_id}");
            return Ok(());
        }
        Ok(Replace::Asked { build_id }) => Some(build_id),
        Ok(Replace::Refused(reason)) => {
            bail!(
                "chasmd refused to stop for this build: {}",
                ctl::Refused(reason)
            )
        }
        Err(e) if gone(&e) && start_none => None,
        Err(e) if gone(&e) => {
            println!("not running");
            return Ok(());
        }
        Err(e) => return Err(e).context("cannot reach chasmd"),
    };
    start_with(paths, false)?;
    wait_serving(paths)?;
    let Probe::Running(status) = probe(paths)? else {
        bail!("chasmd stopped after starting");
    };
    match old {
        Some(old) => println!("replaced chasmd {old} with {ours} (pid {})", status.pid),
        None => println!("started chasmd {ours} (pid {})", status.pid),
    }
    Ok(())
}

/// Waits until the channel's chasmd is this build, by its build sequence,
/// and ready, for up to [`START_TIMEOUT`]. Fails at once for a chasmd of
/// another build or one that failed.
fn wait_serving(paths: &ChannelPaths) -> Result<()> {
    use chasm_protocol::{DaemonPhase, ServerMsg};
    let ours = chasm_build::BUILD_SEQ;
    let hello = config(paths).hello();
    let deadline = Instant::now() + START_TIMEOUT;
    loop {
        let waiting = match chasm_client::greet(paths, &hello) {
            Ok(ServerMsg::Welcome {
                build_id,
                build_seq,
                phase,
                ..
            }) => match phase {
                _ if build_seq != ours => bail!(
                    "the chasmd that runs is {build_id}, not this build ({}); \
                     is the LaunchAgent another installation's? See `chasm ctl launch-agent`",
                    chasm_build::BUILD_ID
                ),
                DaemonPhase::Ready {} => return Ok(()),
                DaemonPhase::Failed { errors } => {
                    bail!("chasmd {build_id} failed:\n  {}", errors.join("\n  "))
                }
                phase => format!("chasmd is {phase:?}"),
            },
            Ok(ServerMsg::Refused { reason }) => {
                format!("chasmd refused: {}", ctl::Refused(reason))
            }
            Ok(other) => format!("chasmd answered {other:?}"),
            Err(e) => e.to_string(),
        };
        if Instant::now() >= deadline {
            bail!("chasmd didn't become ready in {START_TIMEOUT:?}: {waiting}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Asks the chasmd of `epoch` to stop; one that answers for another epoch
/// stays.
fn shutdown_epoch(paths: &ChannelPaths, epoch: u64) -> Result<()> {
    match ctl::request(paths, &ctl::Request::ShutdownEpoch { epoch }) {
        Ok(_) => Ok(()),
        Err(e) if gone(&e) => Ok(()),
        Err(e) => Err(e).context("cannot reach chasmd"),
    }
}

fn lock_free(paths: &ChannelPaths) -> Result<bool> {
    daemon::lock_free(paths).context("cannot check chasmd.lock")
}

/// Prints `chasm ctl crashes`.
pub(crate) fn crashes(paths: &ChannelPaths) -> Result<()> {
    let dir = paths.crashes_dir();
    let reports = chasm_core::crash::reports(&dir);
    if reports.is_empty() {
        println!("no panic reports in {}", dir.display());
    }
    for report in &reports {
        println!(
            "{}  {}  {}\n    {}",
            report.time,
            report.binary,
            report.first_line(),
            report.path.display()
        );
    }
    let home = std::env::home_dir().context("no home directory")?;
    let macos = chasm_core::crash::macos_reports(&home);
    if !macos.is_empty() {
        println!(
            "\nmacOS crash reports, all channels ({}):",
            home.join(chasm_core::crash::MACOS_REPORTS_DIR).display()
        );
    }
    for path in macos {
        println!("    {}", path.display());
    }
    Ok(())
}

/// Waits until a chasmd serving the channel has finished recovery, starting
/// one whenever nobody answers and the channel's lock is free: at first,
/// and again if the chasmd it was waiting for exits. A loaded LaunchAgent
/// starts it instead, asked again each [`KICK_AGAIN`] while nobody answers,
/// as launchd may not have seen a chasmd that just exited end. A chasmd that
/// refuses this build's protocol is asked once to exit for it, and
/// replaced.
pub(crate) fn start(paths: &ChannelPaths) -> Result<()> {
    start_with(paths, true)
}

/// [`start`], quietly.
pub(crate) fn ensure_started(paths: &ChannelPaths) -> Result<()> {
    start_with(paths, false)
}

/// [`start`], printing chasmd's status at the end if `report`.
fn start_with(paths: &ChannelPaths, report: bool) -> Result<()> {
    let deadline = Instant::now() + START_TIMEOUT;
    let log_path = paths.data_dir.join(daemon::LOG_FILE);
    let mut child: Option<Child> = None;
    let mut asked = false;
    // When the LaunchAgent was last asked to start chasmd.
    let mut kicked: Option<Instant> = None;
    loop {
        if let Some(chasmd) = &mut child
            && let Some(exit) = chasmd.try_wait()?
        {
            // Another chasmd holds the channel, starting or stopping.
            if exit.code() != Some(ALREADY_RUNNING) {
                bail!("chasmd exited with {exit}; see {}", log_path.display());
            }
            child = None;
        }
        // A stopping chasmd is about to let go of the channel.
        let current = match probe(paths)? {
            Probe::Running(status) => Some(*status).filter(|s| !s.stopping),
            Probe::NotRunning => None,
            Probe::OtherProtocol(e) => {
                // A chasmd this start spawned that refuses is no older build.
                if child.is_some() {
                    return Err(e).context("the chasmd started speaks another protocol");
                }
                // Nor is one the LaunchAgent started once the channel was
                // free: its plist names another build's chasmd.
                if kicked.is_some() {
                    return Err(e).context(
                        "the LaunchAgent's chasmd speaks another protocol; \
                         reinstall it with `chasm ctl launch-agent install`",
                    );
                }
                if !asked {
                    replace_older(paths)?;
                    asked = true;
                }
                if Instant::now() >= deadline {
                    return Err(e).context("the chasmd of another protocol did not stop");
                }
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        match &current {
            Some(status) if recovered(status) => {
                if report {
                    // One the LaunchAgent started was asked for.
                    if kicked.is_none() && child.as_ref().is_none_or(|c| c.id() != status.pid) {
                        println!("already running");
                    }
                    print!("{}", status.to_lines());
                }
                return Ok(());
            }
            Some(_) => {}
            None if child.is_none()
                && kicked.is_none_or(|at| at.elapsed() >= KICK_AGAIN)
                && lock_free(paths)? =>
            {
                // A loaded LaunchAgent starts chasmd under launchd.
                if daemon::kickstart_launch_agent(paths)? {
                    kicked = Some(Instant::now());
                } else {
                    child = Some(daemon::spawn_chasmd(paths)?);
                }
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

/// How long [`start`] waits on a LaunchAgent it asked to start chasmd
/// before asking again.
const KICK_AGAIN: Duration = Duration::from_secs(1);

/// chasmd has finished recovery. A blocked run holds up only its own session
/// and may stay blocked for good, so it doesn't keep `start` waiting; the
/// printed status lists it as a blocker.
fn recovered(status: &ctl::Status) -> bool {
    status.phase == Phase::Ready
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

#[cfg(test)]
mod tests {
    use chasm_core::ipc::IpcListener;

    use chasm_core::channel::Channel;
    use chasm_core::daemon::DaemonLock;

    use super::*;

    #[test]
    fn a_closed_status_pool_is_like_a_closed_socket() {
        let error = |message: &str| probe_result(Ok(Response::Error(message.into())));
        assert!(matches!(
            error("chasmd is shutting down"),
            Ok(Probe::NotRunning)
        ));
        assert!(error("chasmd is busy; try again").is_err());
        assert!(error("chasmd cannot start a worker").is_err());
    }

    #[test]
    fn a_blocked_run_doesnt_hold_up_start() {
        let mut status = ctl::Status {
            pid: 1,
            channel: "test".into(),
            epoch: 1,
            store_id: String::new(),
            instance: None,
            protocol: 0,
            build_seq: 0,
            phase: Phase::Recovering,
            scheduler_enabled: false,
            build_id: None,
            blockers: vec!["recovering".into()],
            blocked_sessions: Vec::new(),
            stopping: false,
            keeping_awake: false,
            path: None,
            runs: Vec::new(),
            outbox: ctl::OutboxCounts::default(),
        };
        assert!(!recovered(&status));
        // Recovery done, one run blocked.
        status.phase = Phase::Ready;
        status.scheduler_enabled = true;
        status.blockers = vec!["run s/r is blocked".into()];
        status.blocked_sessions = vec!["s".into()];
        assert!(recovered(&status));
    }

    #[test]
    fn stop_waits_for_a_chasmd_that_holds_the_lock() {
        let home = tempfile::tempdir().unwrap();
        let mut paths = ChannelPaths::new(Channel::parse("test").unwrap(), home.path(), 0);
        paths.runtime_dir = home.path().join("run");
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        std::fs::create_dir_all(&paths.runtime_dir).unwrap();
        // A chasmd that is exiting drops its listener before the lock.
        let mut lock = Some(DaemonLock::try_acquire(&paths.data_dir).unwrap().unwrap());
        let socket = paths.socket_path(daemon::SOCKET).unwrap();
        let listener = IpcListener::bind(&socket).unwrap();
        let mut exiting = Some(std::thread::spawn(move || drop(listener.accept())));
        let mut polls = 0;
        let stopped = stop_with(&paths, || {
            polls += 1;
            assert!(lock.is_some(), "stop polled on after the lock was free");
            if let Some(exiting) = exiting.take() {
                exiting.join().unwrap();
                #[cfg(unix)]
                std::fs::remove_file(&socket).unwrap();
            }
            // Released only after stop has seen it held twice.
            if polls == 2 {
                lock = None;
            }
        })
        .unwrap();
        assert!(stopped);
        assert_eq!(polls, 2);
    }
}
