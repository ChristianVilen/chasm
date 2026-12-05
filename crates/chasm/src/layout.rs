//! `chasm ctl layout`: prints the `Workspace` topic's snapshot, and edits
//! window layouts with layout actions, printing each result as `chasm ctl
//! act` does.
//!
//! An edit names the revision of the record it expects with `--rev`
//! (`none` for a worktree without a layout or a channel without a
//! selection). Without it the current revision is read first, which a
//! retry under the same `--action-id` can't reproduce, so the two don't go
//! together.

use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use chasm_client::{ChannelConnector, Client, ConnState, Event};
use chasm_core::channel::ChannelPaths;
use chasm_model::{ActionId, DividerId, PaneId, SessionId, TerminalId, WindowId};
use chasm_protocol::layout::{
    Axis, Binding, LayoutAction, LayoutRev, LayoutTarget, PlaceResource, Placement, Ratio, Side,
};
use chasm_protocol::{Action, Row, ServerMsg, Topic, TopicSnapshot, WorktreeRef};

use crate::act::{self, WorktreeArgs};

/// How long to wait for the `Workspace` snapshot.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Args)]
pub struct Layout {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Edit {
    #[command(flatten)]
    worktree: WorktreeArgs,
    /// The record's expected revision, or `none`; read first by default
    #[arg(long)]
    rev: Option<String>,
    /// The action's ID, for retrying one; needs --rev
    #[arg(long)]
    action_id: Option<ActionId>,
}

#[derive(Args)]
struct Resource {
    #[command(flatten)]
    kind: ResourceKind,
    /// Where the new shell or session starts, inside the worktree; its
    /// root by default
    #[arg(long, conflicts_with_all = ["terminal", "agent"])]
    cwd: Option<std::path::PathBuf>,
}

#[derive(Args)]
#[group(required = true, multiple = false)]
struct ResourceKind {
    /// An open shell of the worktree
    #[arg(long)]
    terminal: Option<TerminalId>,
    /// A session in the worktree
    #[arg(long)]
    agent: Option<SessionId>,
    /// A new shell
    #[arg(long)]
    new_shell: bool,
    /// A new agent session; its first run starts on its first send
    #[arg(long)]
    new_agent: bool,
}

impl Resource {
    fn resource(self) -> Result<PlaceResource> {
        let cwd = match self.cwd {
            Some(cwd) => Some(
                std::path::absolute(cwd)?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("the path is not UTF-8"))?,
            ),
            None => None,
        };
        let k = self.kind;
        Ok(match (k.terminal, k.agent) {
            (Some(terminal), _) => PlaceResource::Existing {
                binding: Binding::Terminal { terminal },
            },
            (None, Some(session)) => PlaceResource::Existing {
                binding: Binding::Agent { session },
            },
            (None, None) if k.new_shell => PlaceResource::Shell { cwd },
            (None, None) => PlaceResource::Agent { cwd },
        })
    }
}

#[derive(Subcommand)]
enum Command {
    /// Print the Workspace topic's snapshot as JSON
    Show,
    /// Show a new or existing shell or session in a new tab
    Place {
        #[command(flatten)]
        edit: Edit,
        #[command(flatten)]
        resource: Resource,
        #[arg(long)]
        name: Option<String>,
        /// Make it the worktree's active tab
        #[arg(long)]
        activate: bool,
    },
    /// Show a new or existing shell or session beside a pane
    Split {
        #[command(flatten)]
        edit: Edit,
        #[command(flatten)]
        resource: Resource,
        #[arg(long)]
        window: WindowId,
        #[arg(long)]
        pane: PaneId,
        /// Below the pane instead of right of it
        #[arg(long)]
        down: bool,
        /// Left of or above the pane
        #[arg(long)]
        before: bool,
    },
    /// Close a tab, or one pane of it: the shells shown end, sessions
    /// keep running in no pane
    Close {
        #[command(flatten)]
        edit: Edit,
        #[arg(long)]
        window: WindowId,
        #[arg(long)]
        pane: Option<PaneId>,
    },
    /// Select the worktree, or a tab or pane of it
    Select {
        #[command(flatten)]
        edit: Edit,
        #[arg(long)]
        window: Option<WindowId>,
        #[arg(long, requires = "window")]
        pane: Option<PaneId>,
    },
    /// Zoom a tab's selected pane, or unzoom it
    Zoom {
        #[command(flatten)]
        edit: Edit,
        #[arg(long)]
        window: WindowId,
        #[arg(long)]
        off: bool,
    },
    /// Set the first side's share of a split, in permille (100..=900)
    Ratio {
        #[command(flatten)]
        edit: Edit,
        #[arg(long)]
        window: WindowId,
        #[arg(long)]
        divider: DividerId,
        permille: u16,
    },
    /// Name a tab; without a name it goes back to its automatic one
    Rename {
        #[command(flatten)]
        edit: Edit,
        #[arg(long)]
        window: WindowId,
        name: Option<String>,
    },
    /// Move a tab in front of another, or to the end
    Move {
        #[command(flatten)]
        edit: Edit,
        #[arg(long)]
        window: WindowId,
        #[arg(long)]
        before: Option<WindowId>,
    },
}

/// Runs the command; `false` if an edit was rejected.
pub fn run(paths: &ChannelPaths, layout: Layout) -> Result<bool> {
    // Selecting the worktree compares the selection's revision.
    let selects_worktree = matches!(layout.command, Command::Select { window: None, .. });
    let (edit, make): (Edit, Box<dyn FnOnce(LayoutTarget) -> Result<LayoutAction>>) =
        match layout.command {
            Command::Show => {
                let (ui_state, rows) = snapshot(paths)?;
                let json = serde_json::json!({ "ui_state": ui_state, "rows": rows });
                println!("{}", serde_json::to_string_pretty(&json)?);
                return Ok(true);
            }
            Command::Place {
                edit,
                resource,
                name,
                activate,
            } => (
                edit,
                Box::new(move |target| {
                    Ok(LayoutAction::Place {
                        target,
                        resource: resource.resource()?,
                        at: Placement::NewTab { name, activate },
                    })
                }),
            ),
            Command::Split {
                edit,
                resource,
                window,
                pane,
                down,
                before,
            } => (
                edit,
                Box::new(move |target| {
                    Ok(LayoutAction::Place {
                        target,
                        resource: resource.resource()?,
                        at: Placement::Split {
                            window,
                            pane,
                            axis: if down {
                                Axis::TopBottom
                            } else {
                                Axis::LeftRight
                            },
                            side: if before { Side::Before } else { Side::After },
                        },
                    })
                }),
            ),
            Command::Close { edit, window, pane } => (
                edit,
                Box::new(move |target| {
                    Ok(match pane {
                        Some(pane) => LayoutAction::ClosePane {
                            target,
                            window,
                            pane,
                        },
                        None => LayoutAction::CloseTab { target, window },
                    })
                }),
            ),
            Command::Select { edit, window, pane } => (
                edit,
                Box::new(move |target| {
                    Ok(match (window, pane) {
                        (Some(window), Some(pane)) => LayoutAction::SelectPane {
                            target,
                            window,
                            pane,
                        },
                        (Some(window), None) => LayoutAction::SelectTab { target, window },
                        (None, _) => LayoutAction::SelectWorktree {
                            worktree: target.worktree,
                            base_rev: target.base_rev,
                        },
                    })
                }),
            ),
            Command::Zoom { edit, window, off } => (
                edit,
                Box::new(move |target| {
                    Ok(LayoutAction::SetZoom {
                        target,
                        window,
                        zoomed: !off,
                    })
                }),
            ),
            Command::Ratio {
                edit,
                window,
                divider,
                permille,
            } => (
                edit,
                Box::new(move |target| {
                    let Some(ratio) = Ratio::new(permille) else {
                        bail!("the ratio {permille} is outside 100..=900");
                    };
                    Ok(LayoutAction::SetRatio {
                        target,
                        window,
                        divider,
                        ratio,
                    })
                }),
            ),
            Command::Rename { edit, window, name } => (
                edit,
                Box::new(move |target| {
                    Ok(LayoutAction::RenameTab {
                        target,
                        window,
                        name,
                    })
                }),
            ),
            Command::Move {
                edit,
                window,
                before,
            } => (
                edit,
                Box::new(move |target| {
                    Ok(LayoutAction::MoveTab {
                        target,
                        window,
                        before,
                    })
                }),
            ),
        };
    let worktree = act::worktree(paths, edit.worktree)?;
    let base_rev = match (edit.rev.as_deref(), edit.action_id) {
        (Some("none"), _) => None,
        (Some(rev), _) => Some(LayoutRev(rev.parse()?)),
        (None, Some(_)) => bail!("--action-id needs --rev"),
        (None, None) => current_rev(paths, &worktree, selects_worktree)?,
    };
    let action = make(LayoutTarget { worktree, base_rev })?;
    let id = edit.action_id.unwrap_or_else(chasm_client::new_action_id);
    act::send(paths, id, Action::Layout(action))
}

/// The current revision of `worktree`'s layout, or of the selection.
fn current_rev(
    paths: &ChannelPaths,
    worktree: &WorktreeRef,
    selection: bool,
) -> Result<Option<LayoutRev>> {
    let (_, rows) = snapshot(paths)?;
    Ok(rows.into_iter().find_map(|row| match row {
        Row::WorkspaceSelection(s) if selection => Some(s.rev),
        Row::WorktreeLayout(l) if !selection && l.worktree == *worktree => Some(l.rev),
        _ => None,
    }))
}

/// The `Workspace` topic's first full snapshot.
fn snapshot(paths: &ChannelPaths) -> Result<(Option<String>, Vec<Row>)> {
    match first_snapshot(paths, Topic::Workspace {})? {
        TopicSnapshot::Workspace { ui_state, rows } => Ok((ui_state, rows)),
        other => bail!("unexpected Workspace snapshot {other:?}"),
    }
}

/// The first full snapshot of `topic`.
pub(crate) fn first_snapshot(paths: &ChannelPaths, topic: Topic) -> Result<TopicSnapshot> {
    let config = crate::config(paths);
    let (client, events) = Client::start(config, ChannelConnector::new(paths.clone(), false));
    client.subscribe(topic.clone());
    let deadline = Instant::now() + SNAPSHOT_TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(event) = events.recv_timeout(left) else {
            bail!(
                "no {topic:?} snapshot from chasmd on channel {}",
                paths.channel
            );
        };
        match event {
            Event::Topic {
                msg: ServerMsg::Snapshot { body, .. },
                ..
            } if !matches!(body, TopicSnapshot::Building { .. }) => return Ok(body),
            Event::ConnectFailed(e) => eprintln!("chasm: cannot connect: {e}"),
            Event::State(ConnState::Incompatible(why)) => bail!("{}", crate::incompatible(&why)),
            _ => {}
        }
    }
}
