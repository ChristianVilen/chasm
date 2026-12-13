//! Scoped script reads and edits. The publisher reads its registry and the layout
//! together, returning None when it hasn't folded a committed terminal change yet.
use super::*;
use crate::ctl::{Response, RunState};
use crate::publish::global::terminals::terminal_row;
use chasm_protocol::layout::{Focus, PaneEdit, ShellOrigin};
use chasm_protocol::pane::{Row as PaneRow, Run, Snapshot, Token};
use chasm_protocol::{TerminalKind, TerminalLifecycle, TerminalRow};
use chasm_run::session_dir::{self, ChildInfo};
use std::collections::BTreeMap;

// The publisher can show a shell while its metadata is missing. Scripts need
// positive evidence that the run has no command before treating it as a shell.
fn bound_terminal(tx: &Connection, terminal: TerminalId) -> rusqlite::Result<Option<TerminalRow>> {
    let Some(row) = terminal_row(tx, &terminal.to_string())? else {
        return Ok(None);
    };
    let known: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM terminal_runs WHERE terminal_id=?1 AND run_id=?2)",
        [terminal.to_string(), row.run.to_string()],
        |r| r.get(0),
    )?;
    Ok(known.then_some(row))
}

pub(crate) fn snapshot(
    db: &Connection,
    config: &chasm_config::Config,
    worktree: WorktreeRef,
    published: &BTreeMap<TerminalId, TerminalRow>,
) -> rusqlite::Result<Option<Snapshot>> {
    let tx = db.unchecked_transaction()?;
    let profile = crate::profile::active(&tx, config)?;
    let selection = selection_of(&tx, &profile)?;
    let active = selection.as_ref().and_then(|s| s.worktree.as_ref()) == Some(&worktree);
    let focus = Focus {
        profile,
        rev: selection.map(|s| s.rev),
    };
    let layout = stored(&tx, &worktree)?
        .layout
        .unwrap_or_else(|| WorktreeLayout::new(worktree, LayoutRev(0)));
    layout.validate().map_err(|e| bad_column(e.to_string()))?;
    let mut terminals = vec![];
    for binding in layout.bindings() {
        let terminal = match binding {
            Binding::Terminal { terminal } => terminal,
            Binding::Agent { session } => {
                let known: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sessions WHERE session_id=?1)",
                    [session.to_string()],
                    |r| r.get(0),
                )?;
                if !known {
                    return Ok(None);
                }
                continue;
            }
        };
        let (Some(row), Some(live)) = (bound_terminal(&tx, *terminal)?, published.get(terminal))
        else {
            return Ok(None);
        };
        if row.worktree != layout.worktree
            || row.kind != TerminalKind::Shell
            || row.run != live.run
            || row.command != live.command
            || (!matches!(row.lifecycle, TerminalLifecycle::Starting {})
                && row.lifecycle != live.lifecycle)
        {
            return Ok(None);
        }
        terminals.push(run(live));
    }
    tx.commit()?;
    Ok(Some(Snapshot {
        layout,
        active,
        focus,
        terminals,
    }))
}

fn run(t: &TerminalRow) -> Run {
    Run {
        terminal: t.id,
        run: t.run,
        command: t.command.is_some(),
        lifecycle: t.lifecycle.clone(),
    }
}

pub(crate) fn caller(shared: &Shared, token: Token, sid: u32) -> Result<Response, String> {
    let failure = "not an attached interactive chasm shell";
    if token.0.is_empty() || sid == 0 {
        return Err(failure.into());
    }
    let candidates: Vec<_> = shared
        .state()
        .runs
        .values()
        .filter(|r| {
            matches!(r.state, RunState::Attached { child_pid } if child_pid as u32 == sid)
                && r.kind == Some(chasm_shim_protocol::ShimKind::Pty)
        })
        .cloned()
        .collect();
    let [r] = candidates.as_slice() else {
        return Err(failure.into());
    };
    let dir = chasm_run::run_dir(&shared.paths, &r.session_id, &r.run_id);
    let child: ChildInfo = session_dir::read_json(&dir, session_dir::CHILD)
        .ok()
        .flatten()
        .ok_or(failure)?;
    if child.run_token != token.0 || child.pid as u32 != sid || child.run_id != r.run_id {
        return Err(failure.into());
    }
    let terminal = r.session_id.parse().map_err(|_| failure)?;
    let db = shared.db();
    let (layout, _, pane) = pane_of(&db, terminal)
        .map_err(|e| e.to_string())?
        .ok_or(failure)?;
    let shell = ShellOrigin {
        terminal,
        pane,
        run: crate::source::parse_run(&r.run_id).ok_or(failure)?,
    };
    if !current_shell(&db, &layout, &shell).map_err(|e| e.to_string())? {
        return Err(failure.into());
    }
    Ok(Response::CallingShell {
        shell,
        target: LayoutTarget {
            worktree: layout.worktree,
            base_rev: Some(layout.rev),
        },
    })
}

fn current_shell(
    tx: &Connection,
    layout: &WorktreeLayout,
    shell: &ShellOrigin,
) -> rusqlite::Result<bool> {
    let Some(t) = bound_terminal(tx, shell.terminal)? else {
        return Ok(false);
    };
    Ok(t.run == shell.run
        && t.kind == TerminalKind::Shell
        && t.command.is_none()
        && t.worktree == layout.worktree
        && matches!(t.lifecycle, TerminalLifecycle::Starting {})
        && layout
            .find(&Binding::Terminal { terminal: t.id })
            .is_some_and(|(_, p)| p == shell.pane))
}

fn focus(
    tx: &Connection,
    config: &chasm_config::Config,
    layout: &mut WorktreeLayout,
    pane: PaneId,
    expected: &Focus,
    zoom: bool,
) -> rusqlite::Result<Edited> {
    if crate::profile::active(tx, config)? != expected.profile
        || !crate::profile::of_project_in(tx, config, &layout.worktree.project)
            .is_ok_and(|p| p.id == expected.profile)
    {
        return Ok(Err(rejected(Rejection::NotPlaceable {})));
    }
    let result = select_worktree(tx, config, layout.worktree.clone(), expected.rev)?;
    if matches!(result, ActResult::Rejected { .. }) {
        return Ok(Err(result));
    }
    let mut apply = || {
        let id = layout.containing(pane)?.id;
        layout.select_pane(id, pane)?;
        if zoom {
            layout.set_zoom(id, true)?;
        }
        Ok(None)
    };
    Ok(apply().map_err(layout_rejection))
}

fn window() -> WindowId {
    WindowId(ulid::Ulid::generate())
}
fn divider() -> DividerId {
    DividerId(ulid::Ulid::generate())
}

pub(super) fn modify(
    tx: &Connection,
    config: &chasm_config::Config,
    layout: &mut WorktreeLayout,
    pane: PaneId,
    change: &PaneEdit,
) -> rusqlite::Result<Edited> {
    match change {
        PaneEdit::Focus { expected, zoom } => focus(tx, config, layout, pane, expected, *zoom),
        PaneEdit::Rename { name } => Ok(layout
            .name_pane(pane, name.clone())
            .map(|()| None)
            .map_err(layout_rejection)),
        PaneEdit::Move {
            beside,
            focus: expected,
        } => {
            if let Err(e) = layout.move_pane(pane, *beside, window(), divider()) {
                return Ok(Err(layout_rejection(e)));
            }
            match expected {
                Some(expected) => focus(tx, config, layout, pane, expected, false),
                None => Ok(Ok(None)),
            }
        }
    }
}

pub(super) fn insert(
    tx: &Connection,
    config: &chasm_config::Config,
    layout: &mut WorktreeLayout,
    at: &Placement,
    binding: Binding,
    resource: Placed,
) -> rusqlite::Result<Edited> {
    let pane = PaneId(ulid::Ulid::generate());
    let mut parked = None;
    let dest = match at {
        Placement::Pane {
            beside,
            name,
            focus: expected,
            ..
        } => {
            let dest =
                layout.insert_pane(pane, binding, *beside, name.clone(), window(), divider());
            if dest.is_ok()
                && let Some(expected) = expected
                && let Err(result) = focus(tx, config, layout, pane, expected, false)?
            {
                return Ok(Err(result));
            }
            dest
        }
        Placement::Replace { shell, .. } => {
            let Binding::Agent { session } = binding else {
                return Ok(Err(rejected(Rejection::NotPlaceable {})));
            };
            if !current_shell(tx, layout, shell)? {
                return Ok(Err(rejected(Rejection::NotPlaceable {})));
            }
            let tab = window();
            parked = Some((shell.pane, tab));
            layout.replace_shell(shell.pane, pane, session, tab)
        }
        _ => unreachable!("pane placement"),
    };
    let window = match dest {
        Ok(w) => w,
        Err(e) => return Ok(Err(layout_rejection(e))),
    };
    let profile = crate::profile::active(tx, config)?;
    let active = selection_of(tx, &profile)?
        .and_then(|s| s.worktree)
        .as_ref()
        == Some(&layout.worktree);
    let terminal = match resource {
        Placed::Terminal { terminal, .. } => bound_terminal(tx, terminal)?.as_ref().map(run),
        _ => None,
    };
    let mut row = PaneRow::project(layout, pane, active, terminal.as_slice())
        .ok_or_else(|| bad_column("placed pane".into()))?;
    row.parked = parked;
    Ok(Ok(Some(Created::Placed {
        window,
        pane,
        resource,
        row: Some(Box::new(row)),
    })))
}
