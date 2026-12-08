//! `chasm terminal`: starts a command in a terminal of its own, in a new
//! tab of a worktree, and lists and closes terminals.
//!
//! The target worktree is `--worktree`, else `CHASM_WORKTREE`, which chasmd
//! sets for the agents it runs to the worktree that owns the session, else
//! the deepest registered worktree holding the current directory. The
//! command starts in `--cwd`, else in the current directory if that belongs
//! to the target, else at the target's root. chasmd resolves the target
//! before anything is created, and an unknown or ambiguous one is an error.

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use chasm_core::channel::ChannelPaths;
use chasm_daemon::ctl::{self, Response};
use chasm_model::TerminalId;
use chasm_protocol::layout::{
    LayoutAction, LayoutRev, LayoutTarget, PlaceResource, Placed, Placement,
};
use chasm_protocol::{
    ActResult, Action, Created, Rejection, Row, TerminalRow, Topic, TopicSnapshot, WorktreeRef,
};

use crate::act;
use crate::layout::first_snapshot;

/// The environment variable naming the worktree an agent's terminals go
/// to.
const WORKTREE_ENV: &str = chasm_daemon::launch::WORKTREE_ENV;
/// How often a create retries when another edit moved the layout on.
const CONFLICT_RETRIES: usize = 5;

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

#[derive(Subcommand)]
enum Command {
    /// Run a command in a terminal of its own, in a new tab at the end of
    /// the worktree's tabs, without selecting it, and print its IDs. It
    /// keeps running after the agent, the app and chasmd stop. Its tab
    /// closes once it ends, unless it fails as it starts or
    /// `--remain-on-exit` keeps it showing its exit status.
    Create {
        /// The command, run as one `-c` argument to the user's shell
        #[arg(long)]
        command: String,
        /// The tab's name
        #[arg(long)]
        name: Option<String>,
        #[command(flatten)]
        target: Target,
        /// Where the command starts, inside the worktree; by default the
        /// current directory if it is in the worktree, else its root
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Keep the tab once the command ends, showing its exit status
        #[arg(long)]
        remain_on_exit: bool,
        /// Print the IDs as one JSON object
        #[arg(long)]
        json: bool,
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
    /// End a terminal's run and close its pane
    Close { terminal: TerminalId },
}

/// Runs the command; `false` if chasmd refused it.
pub fn run(paths: &ChannelPaths, terminal: Terminal) -> Result<bool> {
    match terminal.command {
        Command::Create {
            command,
            name,
            target,
            cwd,
            remain_on_exit,
            json,
        } => create(paths, command, name, target, cwd, remain_on_exit, json),
        Command::List { target, all, json } => list(paths, target, all, json),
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
    name: Option<String>,
    target: Target,
    cwd: Option<PathBuf>,
    remain_on_exit: bool,
    json: bool,
) -> Result<bool> {
    let resolved = resolve(paths, target, cwd)?;
    let placed = match place(paths, &resolved, &command, name.as_deref(), remain_on_exit)? {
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

/// A terminal [`place`] started.
pub struct PlacedTerminal {
    pub action_id: chasm_model::ActionId,
    pub terminal: TerminalId,
    pub run: chasm_model::RunSeq,
    pub window: chasm_model::WindowId,
    pub pane: chasm_model::PaneId,
}

/// Runs `command` in a terminal of its own, in a new tab at the end of the
/// target worktree's tabs, without selecting it, its tab remaining once it
/// ends if `remain_on_exit`; chasmd's rejection if it refused.
pub fn place(
    paths: &ChannelPaths,
    resolved: &Resolved,
    command: &str,
    name: Option<&str>,
    remain_on_exit: bool,
) -> Result<std::result::Result<PlacedTerminal, Rejection>> {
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
            },
            at: Placement::NewTab {
                name: name.map(str::to_owned),
                activate: false,
            },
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
            ActResult::Rejected { reason } => return Ok(Err(reason)),
        }
    }
}

pub fn reason_text(reason: &Rejection) -> String {
    match reason {
        Rejection::Internal { message } => message.clone(),
        Rejection::NotFound {} => "not found".to_owned(),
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
