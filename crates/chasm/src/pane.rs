//! Scripts use pane IDs. Only the CLI deals in layout and selection revisions.
use crate::{Split, terminal};
use anyhow::{Context, Result, bail, ensure};
use chasm_client::ctl::{Request, Response};
use chasm_core::channel::ChannelPaths;
use chasm_model::{Harness, PaneId, SessionId, TerminalId, WindowId};
use chasm_protocol::layout::{
    Axis, Beside, Binding, Direction, LayoutAction, LayoutTarget, PaneEdit, PlaceResource,
    Placement, Ratio, Side, WorktreeLayout,
};
#[cfg(unix)]
use chasm_protocol::pane::Token;
use chasm_protocol::pane::{Row, Snapshot};
use chasm_protocol::{ActResult, Action, Created, TerminalLifecycle as Life};
use clap::{Args, Subcommand};
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Args)]
pub struct Pane {
    /// Registered worktree root (defaults to CHASM_WORKTREE or the owner of the current directory)
    #[arg(long, global = true)]
    worktree: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Create {
    /// Name this pane independently of its tab
    #[arg(long, value_parser=name)]
    name: Option<String>,
    /// Run one shell command instead of opening an interactive shell
    #[arg(long, group = "resource")]
    command: Option<String>,
    #[arg(long, requires = "command")]
    remain_on_exit: bool,
    /// Open a blank chat
    #[arg(long, group = "resource")]
    new_agent: bool,
    #[arg(long, requires = "new_agent")]
    harness: Option<Harness>,
    /// Place an existing unplaced chat
    #[arg(long, group = "resource")]
    agent: Option<SessionId>,
    /// Place an existing unplaced terminal
    #[arg(long, group = "resource")]
    terminal: Option<TerminalId>,
    #[arg(long, conflicts_with_all=["agent","terminal"])]
    cwd: Option<PathBuf>,
    /// Activate the result, including its tab and worktree
    #[arg(long)]
    focus: bool,
    /// Print the committed pane as JSON instead of its ID
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Append a tab
    New(Create),
    /// Split a pane, defaulting to CHASM_PANE or the calling agent's pane
    Split {
        direction: Split,
        #[arg(long)]
        pane: Option<PaneId>,
        #[arg(long, value_parser=percent, default_value="50%")]
        size: Ratio,
        #[command(flatten)]
        create: Create,
    },
    /// Open a blank chat here and keep the calling shell in a background tab
    Replace {
        #[arg(long, required = true)]
        here: bool,
        #[arg(long, required = true)]
        new_agent: bool,
        #[arg(long)]
        harness: Option<Harness>,
        #[arg(long)]
        json: bool,
    },
    /// List panes in tab and tree order
    List {
        #[arg(long)]
        window: Option<WindowId>,
        #[arg(long)]
        json: bool,
    },
    /// Print one ID. Exit 3 if missing, 4 if ambiguous, 5 if blocked, 6 if ended
    Find {
        #[arg(long, value_parser=name)]
        name: String,
        #[arg(long, value_parser=["chat","command","shell"])]
        kind: Option<String>,
        #[arg(long)]
        window: Option<WindowId>,
        #[arg(long)]
        json: bool,
    },
    /// Return the adjacent pane, or exit 3 at an edge
    Neighbor {
        pane: PaneId,
        direction: Split,
        #[arg(long)]
        json: bool,
    },
    /// Move a pane beside another or to its own tab. A terminal's command
    /// keeps running. For example, chasm pane move <TERMINAL> --side down
    /// puts a terminal from a tab below your chat
    Move {
        /// The pane to move, by its ID or its terminal's
        pane: PaneId,
        /// The pane to put it beside, defaulting to CHASM_PANE or the calling
        /// agent's pane
        #[arg(long, requires = "side", conflicts_with = "new_tab")]
        beside: Option<PaneId>,
        /// Which side of that pane to put it on
        #[arg(long, required_unless_present = "new_tab", conflicts_with = "new_tab")]
        side: Option<Split>,
        /// The moved pane's share of the split, 10% through 90% [default: 50%]
        #[arg(long, requires="side", value_parser=percent)]
        size: Option<Ratio>,
        /// Move it to a new tab of its own instead
        #[arg(long)]
        new_tab: bool,
        /// Activate the moved pane, including its tab and worktree
        #[arg(long)]
        focus: bool,
    },
    Focus {
        pane: PaneId,
    },
    Zoom {
        pane: PaneId,
    },
    Unzoom {
        pane: PaneId,
    },
    Rename {
        pane: PaneId,
        #[arg(value_parser=name, required_unless_present="clear")]
        name: Option<String>,
        #[arg(long, conflicts_with = "name")]
        clear: bool,
    },
    /// Set this branch's share at the nearest matching divider, e.g. --width 40%
    Resize {
        pane: PaneId,
        #[arg(long, value_parser=percent, required_unless_present="height", conflicts_with="height")]
        width: Option<Ratio>,
        #[arg(long, value_parser=percent)]
        height: Option<Ratio>,
    },
    Swap {
        a: PaneId,
        b: PaneId,
    },
    Rotate {
        pane: PaneId,
        #[arg(long)]
        back: bool,
    },
    /// End a terminal or detach a chat
    Close {
        pane: PaneId,
    },
}

fn name(s: &str) -> Result<String, String> {
    chasm_protocol::layout::clean_name(Some(s.into()))
        .map_err(|e| e.to_string())?
        .ok_or("blank pane name".into())
}

fn percent(s: &str) -> Result<Ratio, String> {
    s.strip_suffix('%')
        .and_then(|v| v.parse::<u16>().ok())
        .and_then(|n| n.checked_mul(10))
        .and_then(Ratio::new)
        .ok_or("expected 10% through 90%".into())
}

impl Split {
    pub(crate) fn parts(self) -> (Axis, Side) {
        (
            Direction::from(self).axis(),
            match self {
                Self::Left | Self::Up => Side::Before,
                _ => Side::After,
            },
        )
    }
    fn beside(self, anchor: PaneId, share: Ratio) -> Beside {
        let (axis, side) = self.parts();
        Beside {
            anchor,
            axis,
            side,
            share,
        }
    }
}

#[test]
fn blocked_pane_is_neither_a_match_nor_a_miss() {
    use chasm_protocol::layout::{Focus, LayoutRev};
    use chasm_protocol::pane::Run;
    use chasm_protocol::{ProjectId, WorktreeRef};
    let mut layout = WorktreeLayout::new(
        WorktreeRef {
            project: ProjectId("project".into()),
            path: "/project".into(),
        },
        LayoutRev(1),
    );
    let pane = "01JEB6Q9X1Y2Z3A4B5C6D7E8F8".parse().unwrap();
    let terminal = "01JEB6Q9X1Y2Z3A4B5C6D7E8F6".parse().unwrap();
    layout
        .open_window(
            "01JEB6Q9X1Y2Z3A4B5C6D7E8F7".parse().unwrap(),
            pane,
            Binding::Terminal { terminal },
            None,
            true,
        )
        .unwrap();
    layout.name_pane(pane, Some("dev".into())).unwrap();
    let mut read = Snapshot {
        layout,
        focus: Focus {
            profile: "default".into(),
            rev: None,
        },
        active: true,
        terminals: vec![Run {
            terminal,
            run: chasm_model::RunSeq(1),
            command: true,
            lifecycle: Life::Blocked {
                message: "shim unreachable".into(),
            },
        }],
    };
    let find = |read: &Snapshot, kind: &str| {
        inspect(read, None, Some("dev".into()), Some(kind.into()), true).unwrap()
    };
    assert_eq!(find(&read, "command"), ExitCode::from(5));

    // A command that ended is no miss either.
    read.terminals[0].lifecycle = Life::Exited {
        status: Some(17),
        signal: None,
    };
    assert_eq!(find(&read, "command"), ExitCode::from(6));

    // Reopened, the same terminal is a shell.
    read.terminals[0].command = false;
    read.terminals[0].lifecycle = Life::Running {};
    assert_eq!(find(&read, "command"), ExitCode::from(3));
    assert_eq!(find(&read, "shell"), ExitCode::SUCCESS);
}

/// The pane `id` names, itself or as the ID of the terminal it shows.
fn pane_or_terminal(layout: &WorktreeLayout, id: PaneId) -> Result<PaneId> {
    if layout.containing(id).is_ok() {
        return Ok(id);
    }
    let terminal = TerminalId(id.0);
    let (_, pane) = layout
        .find(&Binding::Terminal { terminal })
        .with_context(|| format!("no pane or terminal {id} in this worktree"))?;
    Ok(pane)
}

/// The pane `id`, else the caller's own. `flag` is the option that gives `id`.
fn anchor(layout: &WorktreeLayout, id: Option<PaneId>, flag: &str) -> Result<PaneId> {
    if let Some(id) = id {
        return Ok(id);
    }
    if let Some(s) = std::env::var_os("CHASM_PANE") {
        return s
            .to_string_lossy()
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid CHASM_PANE"));
    }
    let session = crate::agent::me().with_context(|| {
        format!("no pane of your own to use: pass {flag}, or set CHASM_PANE or CHASM_SESSION")
    })?;
    Ok(layout
        .find(&Binding::Agent { session })
        .context("calling chat has no pane here")?
        .1)
}

pub fn run(paths: &ChannelPaths, args: Pane) -> Result<ExitCode> {
    use Command::*;
    let command = args.command;
    if let Replace { harness, json, .. } = command {
        if args.worktree.is_some() {
            eprintln!("chasm: replace --here cannot override the worktree");
            return Ok(2.into());
        }
        return replace(paths, harness, json);
    }
    let worktree = args
        .worktree
        .or_else(|| std::env::var_os(chasm_core::WORKTREE_ENV).map(PathBuf::from));
    ensure!(
        !worktree.as_ref().is_some_and(|p| p.as_os_str().is_empty()),
        "empty worktree"
    );
    let cwd = match &command {
        New(c) | Split { create: c, .. } => c.cwd.clone(),
        _ => None,
    };
    let resolved = terminal::resolve_in(
        paths,
        worktree.map(std::path::absolute).transpose()?,
        std::env::current_dir()?,
        cwd.map(std::path::absolute).transpose()?,
    )?;
    let Response::Panes(read) = crate::request(
        paths,
        Request::Panes {
            worktree: resolved.worktree.clone(),
        },
    )?
    else {
        bail!("missing pane snapshot")
    };
    let layout = &read.layout;
    let target = LayoutTarget {
        worktree: resolved.worktree,
        base_rev: (!layout.windows.is_empty()).then_some(layout.rev),
    };
    let window = |p| Ok::<_, anyhow::Error>(layout.containing(p)?.id);
    let change = |pane, edit| LayoutAction::Pane {
        target: target.clone(),
        pane,
        edit,
    };
    let action = match command {
        Replace { .. } => unreachable!(),
        New(create) => return place(paths, target, resolved.cwd, &read, create, None),
        Split {
            direction,
            pane,
            size,
            create,
        } => {
            let at = anchor(layout, pane, "--pane")?;
            layout.containing(at)?;
            return place(
                paths,
                target,
                resolved.cwd,
                &read,
                create,
                Some(direction.beside(at, size)),
            );
        }
        List { window, json } => return inspect(&read, window, None, None, json),
        Find {
            window,
            json,
            name,
            kind,
        } => return inspect(&read, window, Some(name), kind, json),
        Neighbor {
            pane,
            direction,
            json,
        } => {
            let Some(id) = layout
                .containing(pane)?
                .root
                .neighbour(pane, direction.into())
            else {
                return Ok(3.into());
            };
            return Ok(print_row(&row(&read, id)?, json));
        }
        Move {
            pane,
            beside,
            side,
            size,
            focus,
            ..
        } => {
            let pane = pane_or_terminal(layout, pane)?;
            let beside = match side {
                Some(side) => {
                    let at = anchor(layout, beside, "--beside")?;
                    Some(side.beside(at, size.unwrap_or(Ratio::HALF)))
                }
                None => None,
            };
            change(
                pane,
                PaneEdit::Move {
                    beside,
                    focus: focus.then(|| read.focus.clone()),
                },
            )
        }
        Rename { pane, name, .. } => change(pane, PaneEdit::Rename { name }),
        Focus { pane } | Zoom { pane } => change(
            pane,
            PaneEdit::Focus {
                expected: read.focus,
                zoom: matches!(command, Zoom { .. }),
            },
        ),
        Unzoom { pane } => LayoutAction::SetZoom {
            target,
            window: window(pane)?,
            zoomed: false,
        },
        Swap { a, b } => LayoutAction::SwapPanes {
            target,
            window: window(a)?,
            a,
            b,
        },
        Rotate { pane, back } => LayoutAction::RotatePanes {
            target,
            window: window(pane)?,
            forward: !back,
        },
        Close { pane } => LayoutAction::ClosePane {
            target,
            window: window(pane)?,
            pane,
        },
        Resize {
            pane,
            width,
            height,
        } => {
            let (axis, share) = match width {
                Some(n) => (Axis::LeftRight, n),
                None => (Axis::TopBottom, height.unwrap()),
            };
            let w = layout.containing(pane)?;
            let (divider, _) = w
                .root
                .resize_target(pane, axis)
                .context("no divider on that axis")?;
            let projected = row(&read, pane)?;
            let step = projected
                .path
                .iter()
                .rev()
                .find(|step| step.axis == axis)
                .context("missing divider")?;
            LayoutAction::SetRatio {
                target,
                window: w.id,
                divider,
                ratio: share.first(step.side),
            }
        }
    };
    submit(paths, action, false)
}

#[cfg(windows)]
fn replace(_: &ChannelPaths, _: Option<Harness>, _: bool) -> Result<ExitCode> {
    anyhow::bail!("pane replace is unsupported on Windows")
}
#[cfg(unix)]
fn replace(paths: &ChannelPaths, harness: Option<Harness>, json: bool) -> Result<ExitCode> {
    use std::os::fd::AsRawFd;
    // Scripts can redirect stdin while retaining their controlling terminal.
    let tty =
        std::fs::File::open("/dev/tty").context("replace requires a foreground chasm shell")?;
    // SAFETY: tty stays open for the duration of the query.
    let (sid, foreground) = unsafe {
        (
            libc::getsid(0),
            libc::tcgetpgrp(tty.as_raw_fd()) == libc::getpgrp(),
        )
    };
    ensure!(
        foreground && sid > 0,
        "replace requires a foreground chasm shell"
    );
    let token = Token(
        std::env::var(chasm_run::session_dir::RUN_TOKEN_ENV)
            .context("missing chasm shell identity")?,
    );
    let Response::CallingShell { shell, target } = crate::request(
        paths,
        Request::CallingShell {
            token,
            sid: sid as u32,
        },
    )?
    else {
        bail!("no calling shell")
    };
    let resolved = terminal::resolve_in(
        paths,
        Some(target.worktree.path.clone().into()),
        std::env::current_dir()?,
        None,
    )?;
    ensure!(
        resolved.worktree == target.worktree,
        "shell worktree changed"
    );
    submit(
        paths,
        LayoutAction::Place {
            target,
            resource: chat(resolved.cwd, harness),
            at: Placement::Replace {
                shell,
                auto_harness: harness.is_none(),
            },
        },
        json,
    )
}

fn chat(cwd: Option<String>, harness: Option<Harness>) -> PlaceResource {
    PlaceResource::Agent {
        cwd,
        harness: harness.unwrap_or(Harness::Claude),
        ask_approvals: false,
        last_picked: false,
    }
}

fn place(
    paths: &ChannelPaths,
    target: LayoutTarget,
    cwd: Option<String>,
    read: &Snapshot,
    c: Create,
    beside: Option<Beside>,
) -> Result<ExitCode> {
    let resource = if let Some(command) = c.command {
        PlaceResource::Command {
            command,
            cwd,
            remain_on_exit: c.remain_on_exit,
            env: Vec::new(),
        }
    } else if c.new_agent {
        chat(cwd, c.harness)
    } else if let Some(session) = c.agent {
        PlaceResource::Existing {
            binding: Binding::Agent { session },
        }
    } else if let Some(terminal) = c.terminal {
        PlaceResource::Existing {
            binding: Binding::Terminal { terminal },
        }
    } else {
        PlaceResource::Shell { cwd }
    };
    let at = Placement::Pane {
        beside,
        name: c.name,
        focus: c.focus.then(|| read.focus.clone()),
        auto_harness: c.new_agent && c.harness.is_none(),
    };
    submit(
        paths,
        LayoutAction::Place {
            target,
            resource,
            at,
        },
        c.json,
    )
}

fn submit(paths: &ChannelPaths, mut action: LayoutAction, json: bool) -> Result<ExitCode> {
    let (base_rev, retry_on_conflict) = match &action {
        LayoutAction::Place { target, at, .. } => (
            target.base_rev,
            matches!(at, Placement::Pane { focus: None, .. }),
        ),
        _ => (None, false),
    };
    let (_, result) = crate::act::ack_layout(paths, base_rev, retry_on_conflict, |rev| {
        if retry_on_conflict && let LayoutAction::Place { target, .. } = &mut action {
            target.base_rev = rev;
        }
        Action::Layout(action.clone())
    })?;
    match result {
        ActResult::Done {
            created: Some(Created::Placed { row: Some(row), .. }),
            ..
        } => Ok(print_row(&row, json)),
        ActResult::Done { created: None, .. } => Ok(ExitCode::SUCCESS),
        ActResult::Done { .. } => bail!("missing pane receipt"),
        ActResult::Rejected { reason } => bail!("{}", crate::fmt::rejection(&reason)),
    }
}

fn row(read: &Snapshot, pane: PaneId) -> Result<Row> {
    Row::project(&read.layout, pane, read.active, &read.terminals)
        .context("inconsistent pane state")
}

fn describe(r: &Row) -> (&'static str, &'static str) {
    let Some(t) = &r.terminal else {
        return ("chat", "placed");
    };
    (
        if t.command { "command" } else { "shell" },
        match t.lifecycle {
            Life::Waiting { .. } => "waiting",
            Life::Starting { .. } => "starting",
            Life::Running { .. } => "running",
            Life::Exited { .. } => "exited",
            Life::Failed { .. } => "failed",
            Life::Blocked { .. } => "blocked",
        },
    )
}

fn print_row(r: &Row, json: bool) -> ExitCode {
    if !json {
        println!("{}", r.pane);
        return ExitCode::SUCCESS;
    }
    let (kind, state) = describe(r);
    let path: Vec<_> = r
        .path
        .iter()
        .map(|step| {
            json!({
                "axis": if step.axis==Axis::LeftRight {"horizontal"} else {"vertical"},
                "side": if step.side==Side::Before {"first"} else {"second"},
                "ratio":step.ratio.get()
            })
        })
        .collect();
    let mut value = json!({"pane":r.pane,"window":r.window,"worktree":r.worktree,"name":r.name,"kind":kind,"state":state,
        "selected":r.selected,"active_tab":r.active_tab,"active_worktree":r.active_worktree,"zoomed":r.zoomed,"path":path});
    if let Some(t) = &r.terminal {
        value["terminal"] = json!(t.terminal);
        value["run"] = json!(t.run);
    }
    if let Some(session) = r.session {
        value["session"] = json!(session);
    }
    if let Some((pane, window)) = r.parked {
        value["shell_pane"] = json!(pane);
        value["shell_window"] = json!(window);
    }
    println!("{value}");
    ExitCode::SUCCESS
}

fn display_name(name: &str) -> String {
    let mut text = String::new();
    for c in name.chars() {
        if c.is_control() {
            text.extend(c.escape_default());
        } else {
            text.push(c);
        }
    }
    text
}

fn inspect(
    read: &Snapshot,
    window: Option<WindowId>,
    name: Option<String>,
    kind: Option<String>,
    json: bool,
) -> Result<ExitCode> {
    if let Some(id) = window {
        read.layout.window(id).context("unknown window")?;
    }
    let mut rows = Vec::new();
    for w in &read.layout.windows {
        if window.is_some_and(|id| id != w.id) {
            continue;
        }
        for (pane, _) in w.root.leaves() {
            if name.is_some() && w.root.pane_name(pane) != name.as_deref() {
                continue;
            }
            let r = row(read, pane)?;
            if kind.as_deref().is_none_or(|k| k == describe(&r).0) {
                rows.push(r);
            }
        }
    }
    let Some(name) = name else {
        let mut tab = None;
        for r in rows {
            if json {
                let _ = print_row(&r, true);
                continue;
            }
            if tab != Some(r.window) {
                tab = Some(r.window);
                let active = if r.active_tab { " (active tab)" } else { "" };
                println!("Window {}{active}", r.window);
                println!(
                    "{:<26}  {:<8}  {:<7}  {:<8}  NAME",
                    "PANE", "SELECTED", "KIND", "STATE"
                );
            }
            let (kind, state) = describe(&r);
            let selected = if r.selected { "yes" } else { "-" };
            println!(
                "{}  {selected:<8}  {kind:<7}  {state:<8}  {}",
                r.pane,
                display_name(r.name.as_deref().unwrap_or("-"))
            );
        }
        return Ok(ExitCode::SUCCESS);
    };
    let name = display_name(&name);
    match rows.as_slice() {
        [] => Ok(3.into()),
        [r] => match r.terminal.as_ref().map(|t| &t.lifecycle) {
            Some(Life::Blocked { message }) => {
                eprintln!("Pane “{name}” ({}) is blocked: {message}", r.pane);
                Ok(5.into())
            }
            Some(Life::Failed { message }) => {
                eprintln!("Pane “{name}” ({}) failed: {message}", r.pane);
                Ok(6.into())
            }
            Some(Life::Exited { status, signal }) => {
                let why = match (status, signal) {
                    (_, Some(signal)) => format!("was killed by signal {signal}"),
                    (Some(status), None) => format!("exited with status {status}"),
                    (None, None) => "exited without a status".into(),
                };
                eprintln!("Pane “{name}” {why} ({}).", r.pane);
                Ok(6.into())
            }
            _ => Ok(print_row(r, json)),
        },
        _ => {
            eprintln!(
                "{} panes named “{name}”. Use chasm pane rename to give them distinct names.",
                rows.len()
            );
            for r in rows {
                let (kind, state) = describe(&r);
                eprintln!("{kind} {} ({state}) in window {}.", r.pane, r.window);
            }
            Ok(4.into())
        }
    }
}
