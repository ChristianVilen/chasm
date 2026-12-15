//! `chasm terminal`: starts commands in new tabs or beside the calling
//! agent, and lists, reads and closes terminals.
//!
//! The target worktree is `--worktree`, else `CHASM_WORKTREE`, which chasmd
//! sets for the agents it runs to the worktree that owns the session, else
//! the deepest registered worktree holding the current directory. The
//! command starts in `--cwd`, else in the current directory if that belongs
//! to the target, else at the target's root. chasmd resolves the target
//! before anything is created, and an unknown or ambiguous one is an error.

use std::io::{ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use chasm_client::View;
use chasm_client::ctl::{self, Response};
use chasm_core::channel::ChannelPaths;
use chasm_model::TerminalId;
use chasm_protocol::layout::{
    LayoutAction, LayoutRev, LayoutTarget, PlaceResource, Placed, Placement,
};
use chasm_protocol::{
    ActResult, Action, Created, Key, Rejection, Row, TerminalRow, Topic, TopicSnapshot, WorktreeRef,
};

use crate::agent::parse_duration;
use crate::chasmd::Chasmd;
use crate::layout::first_snapshot;
use crate::{Split, act};

/// The environment variable naming the worktree an agent's terminals go
/// to.
const WORKTREE_ENV: &str = chasm_core::WORKTREE_ENV;
/// The exit code of `create --wait` when `--timeout` ran out.
const EXIT_TIMEOUT: u8 = 124;
/// The exit code of `create --wait` when it couldn't run the command to its
/// end, learn how it ended, or capture all of its output.
const EXIT_UNKNOWN: u8 = 125;
/// How often a create retries when another edit moved the layout on.
pub(crate) const CONFLICT_RETRIES: usize = 5;
/// Scrollback rows `read` includes above the visible screen by default.
const DEFAULT_READ_LINES: u64 = 200;

#[derive(Args)]
pub struct Terminal {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Target {
    /// The worktree, by its directory; by default the agent's worktree, or
    /// the one holding the current directory
    #[arg(long)]
    worktree: Option<PathBuf>,
}

#[derive(Args)]
struct Destination {
    /// Name the terminal and, for a new tab, the tab
    #[arg(long)]
    name: Option<String>,
    /// Split the calling agent's chat pane (CHASM_SESSION) in this worktree
    /// without changing focus or zoom. For example, chasm terminal create
    /// --split right --command 'exec npm run dev'
    #[arg(long, value_enum)]
    split: Option<Split>,
}

impl Destination {
    fn placement(self) -> Result<Placement> {
        let name = self.name;
        let Some(split) = self.split else {
            return Ok(Placement::NewTab {
                name,
                activate: false,
            });
        };
        let session = crate::agent::me()
            .context("--split requires a valid CHASM_SESSION from a chasm agent")?;
        let (axis, side) = split.parts();
        Ok(Placement::BesideAgent {
            session,
            axis,
            side,
            name,
        })
    }
}

#[derive(Subcommand)]
enum Command {
    /// Run a command in a new background tab or split beside your chat
    /// and print its IDs. By default the tab opens at the end of the
    /// worktree's tabs. The command keeps running after the agent, the
    /// app and chasmd stop. Its pane closes once it ends, unless it fails
    /// as it starts or
    /// `--remain-on-exit` keeps it showing its exit status. With `--wait`,
    /// it waits for the command to end, prints its output and exits with its
    /// exit code (128 plus the signal if one ended it); 124 if `--timeout`
    /// ran out, leaving it running, and 125 if chasm couldn't tell how it
    /// ended or lost some of its output. Its pane stays, showing its exit
    /// status. The command's input
    /// is the terminal's; its output is captured as written to a pipe, and
    /// standard error is merged into it.
    Create {
        /// The command, run as one `-c` argument to the user's shell
        #[arg(long)]
        command: String,
        #[command(flatten)]
        destination: Destination,
        #[command(flatten)]
        target: Target,
        /// Where the command starts, inside the worktree; by default the
        /// current directory if it is in the worktree, else its root
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Keep the pane once the command ends, showing its exit status
        #[arg(long)]
        remain_on_exit: bool,
        /// Print the IDs as one JSON object
        #[arg(long, conflicts_with = "wait")]
        json: bool,
        /// Wait for the command to end, print its output and exit with its
        /// exit code
        #[arg(long)]
        wait: bool,
        /// How long `--wait` waits, such as 90s, 10m or 1h; 0 waits for
        /// good, as does leaving it out
        #[arg(long, requires = "wait", value_parser = parse_duration)]
        timeout: Option<Duration>,
    },
    /// List the worktree's open terminals, with how each runs
    List {
        #[command(flatten)]
        target: Target,
        /// Every worktree's terminals
        #[arg(long, conflicts_with = "worktree")]
        all: bool,
        /// Print one JSON object per terminal
        #[arg(long)]
        json: bool,
    },
    /// Print a terminal's visible screen and recent scrollback as plain text
    /// without resizing or disturbing it
    Read {
        terminal: TerminalId,
        /// Scrollback lines above the visible screen to include (0 for the
        /// screen alone)
        #[arg(long, default_value_t = DEFAULT_READ_LINES)]
        lines: u64,
        /// Print the screen, scrollback counts, size, title and text as one
        /// JSON object
        #[arg(long)]
        json: bool,
    },
    /// End a terminal's run and close its pane
    Close { terminal: TerminalId },
}

/// Runs the command; the exit code is failure if chasmd refused it, and for
/// `create --wait` the command's own.
pub fn run(paths: &ChannelPaths, terminal: Terminal) -> Result<ExitCode> {
    if let Command::Create {
        command,
        destination,
        target,
        cwd,
        wait: true,
        timeout,
        ..
    } = terminal.command
    {
        return Ok(
            match create_wait(paths, command, destination, target, cwd, timeout) {
                Ok(code) => code,
                Err(e) => {
                    crate::closed_stdout::check(&e);
                    eprintln!("chasm: {e:#}");
                    ExitCode::from(EXIT_UNKNOWN)
                }
            },
        );
    }
    let ok = run_plain(paths, terminal)?;
    Ok(match ok {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    })
}

fn run_plain(paths: &ChannelPaths, terminal: Terminal) -> Result<bool> {
    match terminal.command {
        Command::Create {
            command,
            destination,
            target,
            cwd,
            remain_on_exit,
            json,
            wait: _,
            timeout: _,
        } => create(
            paths,
            command,
            destination,
            target,
            cwd,
            remain_on_exit,
            json,
        ),
        Command::List { target, all, json } => list(paths, target, all, json),
        Command::Read {
            terminal,
            lines,
            json,
        } => read(paths, terminal, lines, json),
        Command::Close { terminal } => {
            let id = chasm_client::new_action_id();
            match act::ack(paths, id, Action::CloseTerminal { terminal })? {
                ActResult::Done { .. } => Ok(true),
                ActResult::Rejected { reason } => {
                    eprintln!("chasm: cannot close {terminal}: {}", reason_text(&reason));
                    Ok(false)
                }
            }
        }
    }
}

/// Where the target resolved to.
pub struct Resolved {
    pub worktree: WorktreeRef,
    pub cwd: Option<String>,
    pub layout_rev: Option<LayoutRev>,
}

/// Asks chasmd for the target worktree and the directory to start in.
fn resolve(paths: &ChannelPaths, target: Target, cwd: Option<PathBuf>) -> Result<Resolved> {
    let worktree = target.worktree.or_else(|| {
        std::env::var_os(WORKTREE_ENV)
            .filter(|w| !w.is_empty())
            .map(PathBuf::from)
    });
    resolve_in(
        paths,
        worktree.map(std::path::absolute).transpose()?,
        std::env::current_dir()?,
        cwd.map(std::path::absolute).transpose()?,
    )
}

/// Asks chasmd for the worktree `worktree` names, else the one holding
/// `caller`, and where in it `launch` starts.
pub fn resolve_in(
    paths: &ChannelPaths,
    worktree: Option<PathBuf>,
    caller: PathBuf,
    launch: Option<PathBuf>,
) -> Result<Resolved> {
    let request = ctl::Request::ResolveTarget {
        worktree,
        caller,
        launch,
    };
    match crate::request(paths, request)? {
        Response::TargetResolved {
            worktree,
            cwd,
            layout_rev,
        } => Ok(Resolved {
            worktree,
            cwd,
            layout_rev,
        }),
        other => bail!(crate::unexpected("response", other)),
    }
}

fn create(
    paths: &ChannelPaths,
    command: String,
    destination: Destination,
    target: Target,
    cwd: Option<PathBuf>,
    remain_on_exit: bool,
    json: bool,
) -> Result<bool> {
    let resolved = resolve(paths, target, cwd)?;
    let placed = match place(paths, &resolved, &command, destination, remain_on_exit)? {
        Ok(placed) => placed,
        Err(reason) => {
            eprintln!("chasm: cannot create the terminal: {}", reason_text(&reason));
            return Ok(false);
        }
    };
    let worktree = &resolved.worktree;
    if json {
        println!(
            "{}",
            serde_json::json!({
                "action_id": placed.action_id,
                "terminal": placed.terminal,
                "run": placed.run,
                "window": placed.window,
                "pane": placed.pane,
                "worktree": worktree,
            })
        );
    } else {
        println!("terminal={}", placed.terminal);
        println!("run={}", placed.run);
        println!("window={}", placed.window);
        println!("pane={}", placed.pane);
        println!("worktree={}", worktree.path);
    }
    Ok(true)
}

/// The script `create --wait` runs under `/bin/sh`: its arguments are the
/// command, the file for its output, the file for its status and the file
/// for `tee`'s. The command runs in the tab's shell, so it is the one the
/// user writes for; `tee` shows the output in the tab as it is captured,
/// and the script exits with the command's code, which the tab shows as
/// its status.
const WAIT_SCRIPT: &str = r#"{ "$SHELL" -c "$1"; echo $? 2>/dev/null >"$3"; } 2>&1 | tee -i "$2"
echo $? >"$4"; rc=$(cat "$3" 2>/dev/null); exit "${rc:-125}""#;

/// The files of a `create --wait` run, in its scratch directory.
struct Capture {
    out: PathBuf,
    status: PathBuf,
    tee: PathBuf,
}

impl Capture {
    fn new(dir: &Path) -> Self {
        Self {
            out: dir.join("out"),
            status: dir.join("status"),
            tee: dir.join("tee"),
        }
    }

    /// `command` wrapped in [`WAIT_SCRIPT`], capturing into these files.
    fn wrap(&self, command: &str) -> String {
        format!(
            "exec /bin/sh -c {} sh {} {} {} {}",
            quote(WAIT_SCRIPT),
            quote(command),
            quote(&self.out.to_string_lossy()),
            quote(&self.status.to_string_lossy()),
            quote(&self.tee.to_string_lossy()),
        )
    }
}

/// `s` as one word in the syntax of any shell that quotes with `'`.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// A private directory, removed on drop, for what `create --wait` captures.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir =
            std::env::temp_dir().join(format!("chasm-wait-{}-{nanos}-{n}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A tab name for `command`: its first line, cut to what a name may hold.
fn tab_name(command: &str) -> String {
    let line = command.lines().next().unwrap_or_default();
    let mut end = line.len().min(100);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_owned()
}

/// How a waited terminal ended.
enum Ended {
    Exited,
    Failed(String),
    Gone,
    TimedOut,
}

/// Waits until `terminal` leaves the starting and running states, or
/// `deadline`.
fn wait_ended(
    chasmd: &mut Chasmd<'_>,
    terminal: TerminalId,
    deadline: Option<Instant>,
) -> Result<Ended> {
    use chasm_protocol::TerminalLifecycle as L;
    let index = chasmd.follow(Topic::Index {});
    let key = Key::Terminal { id: terminal };
    let mut seen = false;
    loop {
        if let Some(View::Index(rows)) = chasmd.view(index) {
            let lifecycle = match rows.get(&key) {
                Some(Row::Terminal(t)) => Some(&t.lifecycle),
                _ => None,
            };
            match lifecycle {
                Some(L::Exited { .. }) => return Ok(Ended::Exited),
                Some(L::Failed { message }) => return Ok(Ended::Failed(message.clone())),
                Some(_) => seen = true,
                None if seen => return Ok(Ended::Gone),
                None => {}
            }
        }
        if !chasmd.changed(deadline)? {
            return Ok(Ended::TimedOut);
        }
    }
}

/// `create --wait`: runs the command in a pane that stays, and returns its
/// output and exit code.
fn create_wait(
    paths: &ChannelPaths,
    command: String,
    mut destination: Destination,
    target: Target,
    cwd: Option<PathBuf>,
    timeout: Option<Duration>,
) -> Result<ExitCode> {
    let scratch = Scratch::new()?;
    let capture = Capture::new(&scratch.0);
    let wrapped = capture.wrap(&command);
    let resolved = resolve(paths, target, cwd)?;
    destination.name.get_or_insert_with(|| tab_name(&command));
    let placed = match place(paths, &resolved, &wrapped, destination, true)? {
        Ok(placed) => placed,
        Err(reason) => {
            eprintln!("chasm: cannot create the terminal: {}", reason_text(&reason));
            return Ok(ExitCode::from(EXIT_UNKNOWN));
        }
    };
    let deadline = crate::agent::deadline(timeout.unwrap_or_default())?;
    let mut chasmd = Chasmd::connect(paths)?;
    let ended = wait_ended(&mut chasmd, placed.terminal, deadline)?;
    if matches!(ended, Ended::TimedOut) {
        // The command goes on writing into the files; the system's own
        // cleanup of the temporary directory takes them.
        std::mem::forget(scratch);
    }
    let terminal = placed.terminal;
    let output = match std::fs::read(&capture.out) {
        Ok(output) => output,
        // It never started capturing; how it ended says why.
        Err(e) if e.kind() == ErrorKind::NotFound && !matches!(ended, Ended::Exited) => Vec::new(),
        Err(e) => return Err(e).with_context(|| format!("cannot read the output of {terminal}")),
    };
    let mut stdout = std::io::stdout().lock();
    (stdout.write_all(&output).and_then(|()| stdout.flush()))
        .with_context(|| format!("cannot print the output of {terminal}"))?;
    Ok(ExitCode::from(match ended {
        Ended::TimedOut => {
            eprintln!("chasm: timed out; {terminal} is still running");
            EXIT_TIMEOUT
        }
        Ended::Failed(message) => {
            eprintln!("chasm: {terminal} failed: {message}");
            EXIT_UNKNOWN
        }
        Ended::Gone => {
            eprintln!("chasm: {terminal} was closed before it ended");
            EXIT_UNKNOWN
        }
        Ended::Exited => match (read_status(&capture.status), read_status(&capture.tee)) {
            (Some(code), Some(0)) => code,
            (None, _) => {
                eprintln!("chasm: {terminal} ended without reporting its exit code");
                EXIT_UNKNOWN
            }
            (Some(_), _) => {
                eprintln!("chasm: some of {terminal}'s output was lost: capturing it failed");
                EXIT_UNKNOWN
            }
        },
    }))
}

/// The exit code the wrapper recorded in `file`.
fn read_status(file: &Path) -> Option<u8> {
    let code: u32 = std::fs::read_to_string(file).ok()?.trim().parse().ok()?;
    Some(code.min(255) as u8)
}

/// A terminal [`place`] started.
pub struct PlacedTerminal {
    pub action_id: chasm_model::ActionId,
    pub terminal: TerminalId,
    pub run: chasm_model::RunSeq,
    pub window: chasm_model::WindowId,
    pub pane: chasm_model::PaneId,
}

/// Starts a command without taking focus, returning chasmd's rejection if refused.
fn place(
    paths: &ChannelPaths,
    resolved: &Resolved,
    command: &str,
    destination: Destination,
    remain_on_exit: bool,
) -> Result<std::result::Result<PlacedTerminal, Rejection>> {
    let at = destination.placement()?;
    let mut base_rev = resolved.layout_rev;
    let mut retries = CONFLICT_RETRIES;
    let mut id = chasm_client::new_action_id();
    loop {
        let action = Action::Layout(LayoutAction::Place {
            target: LayoutTarget {
                worktree: resolved.worktree.clone(),
                base_rev,
            },
            resource: PlaceResource::Command {
                command: command.to_owned(),
                cwd: resolved.cwd.clone(),
                remain_on_exit,
                env: Vec::new(),
            },
            at: at.clone(),
        });
        // A lost result is retried under the same ID, inside `ack`, so the
        // command never starts twice; only a stored rejection gets a new one.
        match act::ack(paths, id, action)? {
            ActResult::Done {
                created:
                    Some(Created::Placed {
                        window,
                        pane,
                        resource: Placed::Terminal { terminal, run },
                        ..
                    }),
                ..
            } => {
                return Ok(Ok(PlacedTerminal {
                    action_id: id,
                    terminal,
                    run,
                    window,
                    pane,
                }));
            }
            ActResult::Done { created, .. } => bail!(crate::unexpected("result", created)),
            ActResult::Rejected {
                reason: Rejection::LayoutConflict { current },
            } if retries > 0 => {
                retries -= 1;
                base_rev = current;
                id = chasm_client::new_action_id();
            }
            ActResult::Rejected {
                reason: Rejection::NotFound {} | Rejection::NotPlaceable {} | Rejection::Archived {},
            } if matches!(at, Placement::BesideAgent { .. }) => {
                bail!(
                    "--split requires both the calling agent's open chat pane and the command directory in {}",
                    resolved.worktree.path
                );
            }
            ActResult::Rejected { reason } => return Ok(Err(reason)),
        }
    }
}

pub fn reason_text(reason: &Rejection) -> String {
    match reason {
        Rejection::Internal { message } => message.clone(),
        Rejection::NotFound {} => "not found".to_owned(),
        Rejection::HarnessUnavailable { harness, reason } => {
            format!("{harness} unavailable: {reason}")
        }
        Rejection::ProfileRequired { path } => format!("choose a profile for {path} first"),
        Rejection::LayoutConflict { .. } => {
            "layout changed, check the current panes and retry".into()
        }
        Rejection::AlreadyPlaced {} => "already displayed in a pane".into(),
        Rejection::NotPlaceable {} => "cannot place this resource in the target worktree".into(),
        Rejection::LayoutLimit {} => "workspace layout limit reached".into(),
        Rejection::Archived {} => "session is archived".into(),
        other => format!("{other:?}"),
    }
}

fn list(paths: &ChannelPaths, target: Target, all: bool, json: bool) -> Result<bool> {
    let worktree = match all {
        true => None,
        false => Some(resolve(paths, target, None)?.worktree),
    };
    let TopicSnapshot::Index { rows } = first_snapshot(paths, Topic::Index {})? else {
        bail!("unexpected Index snapshot");
    };
    let terminals = rows.into_iter().filter_map(|row| match row {
        Row::Terminal(t) if worktree.as_ref().is_none_or(|w| t.worktree == *w) => Some(t),
        _ => None,
    });
    for t in terminals {
        if json {
            println!("{}", serde_json::to_string(&t)?);
        } else {
            println!("{}", line(&t));
        }
    }
    Ok(true)
}

fn read(paths: &ChannelPaths, terminal: TerminalId, lines: u64, json: bool) -> Result<bool> {
    let TopicSnapshot::Index { rows } = first_snapshot(paths, Topic::Index {})? else {
        bail!("unexpected Index snapshot");
    };
    let Some(row) = rows.into_iter().find_map(|row| match row {
        Row::Terminal(t) if t.id == terminal => Some(t),
        _ => None,
    }) else {
        bail!("no terminal {terminal}");
    };
    if let chasm_protocol::TerminalLifecycle::Failed { message } = &row.lifecycle {
        bail!("terminal {terminal} failed: {message}");
    }
    let snapshot = chasm_client::terminal::read(paths.clone(), row.id, row.run, lines)
        .with_context(|| format!("cannot read {terminal}"))?;
    let text = snapshot.plain_text();
    let mut stdout = std::io::stdout().lock();
    if json {
        writeln!(
            stdout,
            "{}",
            serde_json::json!({
                "terminal": row.id,
                "run": row.run,
                "lifecycle": row.lifecycle,
                "cols": snapshot.size.0,
                "rows": snapshot.size.1,
                "alt_screen": snapshot.alt_screen,
                "title": snapshot.title,
                "scrollback_total": snapshot.history_len,
                "scrollback_read": snapshot.scrollback.len(),
                "text": text,
            })
        )?;
    } else if !text.is_empty() {
        writeln!(stdout, "{text}")?;
    }
    stdout.flush()?;
    Ok(true)
}

/// A terminal as `list` prints it: its ID, state, worktree and what it
/// runs.
fn line(t: &TerminalRow) -> String {
    use chasm_protocol::TerminalLifecycle as L;
    let state = match &t.lifecycle {
        L::Starting {} => "starting".to_owned(),
        L::Running {} => "running".to_owned(),
        L::Exited {
            status: Some(status),
            ..
        } => format!("exited {status}"),
        L::Exited {
            signal: Some(signal),
            ..
        } => format!("killed by signal {signal}"),
        L::Exited { .. } => "exited".to_owned(),
        L::Failed { message } => format!("failed: {message}"),
        L::Blocked { message } => format!("unreachable: {message}"),
    };
    let what = match &t.command {
        Some(c) => match &c.name {
            Some(name) => format!("{name}: {}", c.command),
            None => c.command.clone(),
        },
        None => format!("{:?}", t.kind).to_lowercase(),
    };
    format!(
        "{}\t{}\t{}\t{}",
        t.id,
        printable(&state),
        printable(&t.worktree.path),
        printable(&what)
    )
}

/// `s` with its control characters escaped, so a field stays on its line
/// and nothing in it reaches the caller's terminal as a control sequence.
fn printable(s: &str) -> String {
    s.chars()
        .map(|c| match c.is_control() {
            true => c.escape_default().to_string(),
            false => c.to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `command` as `create --wait` wraps it, under `/bin/sh`, and
    /// returns what the wrapper printed, captured and recorded.
    fn wrapped(command: &str) -> (String, String, Option<u8>) {
        let scratch = Scratch::new().unwrap();
        let capture = Capture::new(&scratch.0);
        let ran = std::process::Command::new("/bin/sh")
            .args(["-c", &capture.wrap(command)])
            .env("SHELL", "/bin/sh")
            .output()
            .unwrap();
        assert!(
            ran.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&ran.stderr)
        );
        let captured = std::fs::read_to_string(&capture.out).unwrap();
        // The tab shows the command's own code as its status.
        assert_eq!(
            ran.status.code().map(|c| c as u8),
            read_status(&capture.status)
        );
        assert_eq!(read_status(&capture.tee), Some(0));
        (
            String::from_utf8(ran.stdout).unwrap(),
            captured,
            read_status(&capture.status),
        )
    }

    #[test]
    fn the_wrapper_captures_output_of_both_streams_and_the_exit_code() {
        let (shown, captured, code) = wrapped("echo out; echo err >&2; exit 7");
        assert_eq!(captured, "out\nerr\n");
        assert_eq!(shown, captured);
        assert_eq!(code, Some(7));
    }

    #[test]
    fn the_wrapper_passes_quotes_and_expansions_to_the_command() {
        let (_, captured, code) = wrapped(r#"echo "it's \$x" 'a b'"#);
        assert_eq!(captured, "it's $x a b\n");
        assert_eq!(code, Some(0));
    }

    #[test]
    fn a_killed_command_reports_its_signal_as_a_code() {
        let (_, _, code) = wrapped("kill -9 $$");
        assert_eq!(code, Some(137));
    }
}
