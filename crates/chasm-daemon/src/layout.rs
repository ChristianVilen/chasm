//! Window layouts: each worktree's tabs and split trees and the channel's
//! selected worktree, stored in `worktree_layouts` and
//! `workspace_selection` and published on the `Workspace` topic.
//!
//! A layout action is decided in the transaction that stores its receipt
//! ([`decide`]): its record must still be at the revision it names, the
//! windows, panes and dividers it names must still be there, and the edit
//! is made by the pure operations of [`chasm_protocol::layout`]. A change
//! raises the record's revision by one; an edit that changes nothing
//! keeps it. A worktree whose last window goes keeps its row, emptied, so
//! revisions of its key only ever grow, across restarts too.
//!
//! Placing an existing session or terminal checks that it is open, belongs
//! to the target worktree and isn't shown anywhere in the workspace.
//! Creating resources and closing panes are not decided here: chasmd
//! answers them `Unsupported` without storing a receipt.
//!
//! Every write keeps the whole `Workspace` snapshot, layouts, selection and
//! stored UI state, inside [`BUDGET`], so it always fits in one frame.

use std::path::{Path, PathBuf};

use chasm_model::{DividerId, PaneId, SessionId, WindowId};
use chasm_protocol::layout::{
    Binding, LayoutAction, LayoutError, LayoutRev, LayoutTarget, PlaceResource, Placed, Placement,
    Window, WorkspaceSelection, WorktreeLayout,
};
use chasm_protocol::wire::MAX_FRAME_LEN;
use chasm_protocol::{ActResult, Created, ProjectId, Rejection, Row, WorktreeRef};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::Shared;
use crate::command::rejected;
use crate::terminal::Target;

/// The most bytes the encoded rows and UI state of a `Workspace` snapshot
/// may take. The rest of the frame is far more than the snapshot's
/// envelope and the selection row need.
pub const BUDGET: usize = MAX_FRAME_LEN as usize - (64 << 10);

/// A layout's columns other than its key and revision.
#[derive(Serialize, Deserialize)]
struct Body {
    #[serde(default)]
    windows: Vec<Window>,
    #[serde(default)]
    active: Option<WindowId>,
    #[serde(default)]
    previous: Option<WindowId>,
}

/// A worktree's stored layout record.
struct Stored {
    /// The key's latest revision, `0` if it never had a layout.
    rev: u64,
    /// The layout, if it has windows.
    layout: Option<WorktreeLayout>,
}

fn bad_column(what: String) -> rusqlite::Error {
    rusqlite::Error::InvalidColumnType(0, what, rusqlite::types::Type::Text)
}

fn read_layout(
    worktree: WorktreeRef,
    rev: i64,
    body: Option<String>,
) -> rusqlite::Result<Option<WorktreeLayout>> {
    let Some(body) = body else {
        return Ok(None);
    };
    let body: Body = serde_json::from_str(&body)
        .map_err(|e| bad_column(format!("layout of {}: {e}", worktree.path)))?;
    Ok(Some(WorktreeLayout {
        worktree,
        rev: LayoutRev(rev as u64),
        windows: body.windows,
        active: body.active,
        previous: body.previous,
    }))
}

fn stored(db: &Connection, worktree: &WorktreeRef) -> rusqlite::Result<Stored> {
    let row: Option<(i64, Option<String>)> = db
        .query_row(
            "SELECT rev, body FROM worktree_layouts WHERE project_id = ?1 AND worktree = ?2",
            params![worktree.project.0, worktree.path],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        None => Stored {
            rev: 0,
            layout: None,
        },
        Some((rev, body)) => Stored {
            rev: rev as u64,
            layout: read_layout(worktree.clone(), rev, body)?,
        },
    })
}

/// Every worktree layout with windows, by project and path.
pub fn layouts(db: &Connection) -> rusqlite::Result<Vec<WorktreeLayout>> {
    let mut stmt = db.prepare_cached(
        "SELECT project_id, worktree, rev, body FROM worktree_layouts \
         WHERE body IS NOT NULL ORDER BY project_id, worktree",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            WorktreeRef {
                project: ProjectId(r.get(0)?),
                path: r.get(1)?,
            },
            r.get::<_, i64>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (worktree, rev, body) = row?;
        out.extend(read_layout(worktree, rev, body)?);
    }
    Ok(out)
}

/// The channel's selected worktree, if one was ever selected.
pub fn selection(db: &Connection) -> rusqlite::Result<Option<WorkspaceSelection>> {
    db.query_row(
        "SELECT rev, project_id, worktree FROM workspace_selection WHERE id = 1",
        [],
        |r| {
            Ok(WorkspaceSelection {
                rev: LayoutRev(r.get::<_, i64>(0)? as u64),
                worktree: Some(WorktreeRef {
                    project: ProjectId(r.get(1)?),
                    path: r.get(2)?,
                }),
            })
        },
    )
    .optional()
}

/// Bytes `layout` takes in a snapshot, with its separator.
fn row_bytes(layout: &WorktreeLayout) -> usize {
    let row = Row::WorktreeLayout(layout.clone());
    serde_json::to_vec(&row).expect("a row encodes").len() + 1
}

/// Bytes the stored UI state `blob` takes in a snapshot.
fn ui_state_bytes(blob: Option<&str>) -> usize {
    blob.map_or(0, |b| {
        serde_json::to_vec(b).expect("a string encodes").len()
    })
}

/// Bytes `selection` takes in a snapshot, with its separator.
fn selection_bytes(selection: &WorkspaceSelection) -> usize {
    let row = Row::WorkspaceSelection(selection.clone());
    serde_json::to_vec(&row).expect("a row encodes").len() + 1
}

/// One part of the Workspace snapshot replaced.
enum Change<'a> {
    /// The layout of a worktree, taking this many bytes.
    Layout(&'a WorktreeRef, usize),
    UiState(&'a str),
    Selection(&'a WorkspaceSelection),
}

/// Whether the snapshot stays inside [`BUDGET`] with `change` made.
fn fits(tx: &Connection, change: Change) -> rusqlite::Result<bool> {
    let (project, path, bytes) = match change {
        Change::Layout(w, n) => (w.project.0.as_str(), w.path.as_str(), n),
        _ => ("", "", 0),
    };
    let layouts: i64 = tx.query_row(
        "SELECT COALESCE(SUM(bytes), 0) FROM worktree_layouts \
         WHERE body IS NOT NULL AND NOT (project_id = ?1 AND worktree = ?2)",
        params![project, path],
        |r| r.get(0),
    )?;
    let ui_state = match change {
        Change::UiState(blob) => ui_state_bytes(Some(blob)),
        _ => ui_state_bytes(crate::publish::global::ui_state(tx)?.as_deref()),
    };
    let selection = match change {
        Change::Selection(s) => selection_bytes(s),
        _ => selection(tx)?.as_ref().map_or(0, selection_bytes),
    };
    Ok(layouts as usize + bytes + ui_state + selection <= BUDGET)
}

/// Whether replacing the stored UI state by `blob` keeps the snapshot
/// inside [`BUDGET`].
pub(crate) fn ui_state_fits(tx: &Connection, blob: &str) -> rusqlite::Result<bool> {
    fits(tx, Change::UiState(blob))
}

/// The worktree a layout action names that must be one git lists: the
/// target of one that places a binding, and a selected worktree.
pub(crate) fn resolves(action: &LayoutAction) -> Option<&WorktreeRef> {
    match action {
        LayoutAction::Place {
            target,
            resource: PlaceResource::Existing { .. },
            ..
        }
        | LayoutAction::OpenAgent { target, .. } => Some(&target.worktree),
        LayoutAction::SelectWorktree { worktree, .. } => Some(worktree),
        _ => None,
    }
}

/// The session a layout action shows in a pane, whose owner [`decide`]
/// needs.
pub(crate) fn shows_agent(action: &LayoutAction) -> Option<SessionId> {
    match action {
        LayoutAction::Place {
            resource:
                PlaceResource::Existing {
                    binding: Binding::Agent { session },
                },
            ..
        }
        | LayoutAction::OpenAgent { session, .. } => Some(*session),
        _ => None,
    }
}

/// The worktree `session` belongs to, as the Index assigns it: the deepest
/// worktree of any registered project that holds its directory. Asks git,
/// so called outside the transaction; `None` for an unknown session or a
/// directory no worktree holds.
pub(crate) fn owner_of(shared: &Shared, session: SessionId) -> Result<Option<WorktreeRef>, String> {
    let db = shared.db();
    let cwd: Option<String> = db
        .query_row(
            "SELECT cwd FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(cwd) = cwd else {
        return Ok(None);
    };
    let projects = db
        .prepare("SELECT project_id, root, common_git_dir FROM projects")
        .and_then(|mut stmt| {
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<(String, String, String)>>>()
        })
        .map_err(|e| e.to_string())?;
    drop(db);
    let tools = crate::worktree::tools()?;
    let mut listed = Vec::new();
    for (project, root, git_dir) in projects {
        let catalog = chasm_catalog::Project {
            git_dir: git_dir.into(),
            root: root.into(),
        };
        let worktrees = chasm_catalog::list_worktrees(&tools, &catalog).map_err(|e| {
            format!(
                "cannot list the worktrees of {}: {e}",
                catalog.root.display()
            )
        })?;
        listed.extend(
            worktrees
                .into_iter()
                .filter(|w| !w.bare)
                .map(|w| (ProjectId(project.clone()), w.path)),
        );
    }
    let cwd = Path::new(&cwd);
    let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    Ok(owner(&listed, &cwd).and_then(|(project, path)| {
        Some(WorktreeRef {
            project: project.clone(),
            path: path.to_str()?.to_owned(),
        })
    }))
}

/// Whether chasmd leaves the action to a later version: it creates a
/// resource or closes a pane.
pub(crate) fn unsupported(action: &LayoutAction) -> bool {
    match action {
        LayoutAction::Place { resource, .. } => !matches!(resource, PlaceResource::Existing { .. }),
        LayoutAction::ClosePane { .. } | LayoutAction::CloseTab { .. } => true,
        _ => false,
    }
}

fn layout_rejection(e: LayoutError) -> ActResult {
    rejected(match e {
        LayoutError::NotFound => Rejection::NotFound {},
        LayoutError::Duplicate => Rejection::AlreadyPlaced {},
        LayoutError::Limit => Rejection::LayoutLimit {},
        LayoutError::Invalid(message) => Rejection::Internal { message },
    })
}

fn done(created: Option<Created>) -> ActResult {
    ActResult::Done {
        created,
        draft_rev: None,
    }
}

/// Decides a layout action in the transaction that stores its receipt.
/// `resolved` is the worktree [`resolves`] names, as git lists it, and
/// `owner` the [`owner_of`] the session [`shows_agent`] names.
pub(crate) fn decide(
    tx: &Connection,
    action: &LayoutAction,
    resolved: Option<&Target>,
    owner: Option<&WorktreeRef>,
) -> rusqlite::Result<ActResult> {
    // The record's key: the worktree as git lists it when it was looked up.
    let key = |w: &WorktreeRef| match resolved {
        Some(Target::Worktree(path)) => Some(WorktreeRef {
            project: w.project.clone(),
            path: path.clone(),
        }),
        Some(Target::Unknown) => None,
        None => Some(w.clone()),
    };
    match action {
        LayoutAction::SelectWorktree { worktree, base_rev } => {
            let Some(worktree) = key(worktree) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            select_worktree(tx, worktree, *base_rev)
        }
        LayoutAction::Place {
            target,
            resource: PlaceResource::Existing { binding },
            at,
        } => {
            let Some(worktree) = key(&target.worktree) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let target = LayoutTarget {
                worktree,
                base_rev: target.base_rev,
            };
            edit(tx, &target, |layout| {
                let placed = match placeable(tx, &layout.worktree, owner, binding)? {
                    Ok(placed) => placed,
                    Err(reason) => return Ok(Err(rejected(reason))),
                };
                if placed_anywhere(tx, layout, binding)? {
                    return Ok(Err(rejected(Rejection::AlreadyPlaced {})));
                }
                let pane = PaneId(ulid::Ulid::generate());
                let (window, result) = match at {
                    Placement::NewTab { name, activate } => {
                        let window = WindowId(ulid::Ulid::generate());
                        let r = layout.open_window(
                            window,
                            pane,
                            binding.clone(),
                            name.clone(),
                            *activate,
                        );
                        (window, r)
                    }
                    Placement::Split {
                        window,
                        pane: at,
                        axis,
                        side,
                    } => {
                        let divider = DividerId(ulid::Ulid::generate());
                        let r = layout.split(
                            *window,
                            *at,
                            pane,
                            divider,
                            binding.clone(),
                            *axis,
                            *side,
                        );
                        (*window, r)
                    }
                };
                Ok(result
                    .map(|()| {
                        Some(Created::Placed {
                            window,
                            pane,
                            resource: placed,
                        })
                    })
                    .map_err(layout_rejection))
            })
        }
        LayoutAction::OpenAgent { target, session } => {
            let Some(worktree) = key(&target.worktree) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let target = LayoutTarget {
                worktree,
                base_rev: target.base_rev,
            };
            let binding = Binding::Agent { session: *session };
            let placed = Placed::Agent { session: *session };
            let created = |window, pane| {
                Some(Created::Placed {
                    window,
                    pane,
                    resource: placed.clone(),
                })
            };
            edit(tx, &target, |layout| {
                // A shown session stays selectable wherever it now belongs.
                if let Some((window, pane)) = layout.find(&binding) {
                    return Ok(layout
                        .select_pane(window, pane)
                        .map(|()| created(window, pane))
                        .map_err(layout_rejection));
                }
                if let Err(reason) = placeable(tx, &layout.worktree, owner, &binding)? {
                    return Ok(Err(rejected(reason)));
                }
                if placed_anywhere(tx, layout, &binding)? {
                    return Ok(Err(rejected(Rejection::AlreadyPlaced {})));
                }
                let (window, pane) = (
                    WindowId(ulid::Ulid::generate()),
                    PaneId(ulid::Ulid::generate()),
                );
                Ok(layout
                    .open_window(window, pane, binding.clone(), None, true)
                    .map(|()| created(window, pane))
                    .map_err(layout_rejection))
            })
        }
        LayoutAction::RenameTab {
            target,
            window,
            name,
        } => edit(tx, target, |l| {
            Ok(l.rename(*window, name.clone())
                .map(|()| None)
                .map_err(layout_rejection))
        }),
        LayoutAction::SelectTab { target, window } => edit(tx, target, |l| {
            Ok(l.select_window(*window)
                .map(|()| None)
                .map_err(layout_rejection))
        }),
        LayoutAction::SelectPane {
            target,
            window,
            pane,
        } => edit(tx, target, |l| {
            Ok(l.select_pane(*window, *pane)
                .map(|()| None)
                .map_err(layout_rejection))
        }),
        LayoutAction::SetZoom {
            target,
            window,
            zoomed,
        } => edit(tx, target, |l| {
            Ok(l.set_zoom(*window, *zoomed)
                .map(|()| None)
                .map_err(layout_rejection))
        }),
        LayoutAction::SetRatio {
            target,
            window,
            divider,
            ratio,
        } => edit(tx, target, |l| {
            Ok(l.set_ratio(*window, *divider, *ratio)
                .map(|()| None)
                .map_err(layout_rejection))
        }),
        LayoutAction::MoveTab {
            target,
            window,
            before,
        } => edit(tx, target, |l| {
            Ok(l.move_window(*window, *before)
                .map(|()| None)
                .map_err(layout_rejection))
        }),
        LayoutAction::Place { .. }
        | LayoutAction::ClosePane { .. }
        | LayoutAction::CloseTab { .. } => {
            unreachable!("answered Unsupported before deciding")
        }
    }
}

/// What an edit of a layout created, or the rejection it decided.
type Edited = Result<Option<Created>, ActResult>;

/// Checks `target`'s revision, applies `f` to its layout (an empty one if
/// it has none) and stores the result if it changed.
fn edit(
    tx: &Connection,
    target: &LayoutTarget,
    f: impl FnOnce(&mut WorktreeLayout) -> rusqlite::Result<Edited>,
) -> rusqlite::Result<ActResult> {
    let stored = stored(tx, &target.worktree)?;
    let current = stored.layout.as_ref().map(|l| l.rev);
    if current != target.base_rev {
        return Ok(rejected(Rejection::LayoutConflict { current }));
    }
    let before = stored
        .layout
        .unwrap_or_else(|| WorktreeLayout::new(target.worktree.clone(), LayoutRev(0)));
    let mut layout = before.clone();
    let created = match f(&mut layout)? {
        Err(result) => return Ok(result),
        Ok(created) => created,
    };
    if layout == before {
        return Ok(done(created));
    }
    let rev = stored.rev.checked_add(1).ok_or_else(|| {
        bad_column(format!(
            "revision of the layout of {}",
            target.worktree.path
        ))
    })?;
    layout.rev = LayoutRev(rev);
    if let Err(e) = layout.validate() {
        return Ok(layout_rejection(e));
    }
    if layout.windows.is_empty() {
        store(tx, &layout, None)?;
        return Ok(done(created));
    }
    let bytes = row_bytes(&layout);
    if !fits(tx, Change::Layout(&layout.worktree, bytes))? {
        return Ok(rejected(Rejection::LayoutLimit {}));
    }
    store(tx, &layout, Some(bytes))?;
    Ok(done(created))
}

/// Stores `layout` at its revision, with its windows if it takes `bytes`
/// in a snapshot, else emptied.
fn store(tx: &Connection, layout: &WorktreeLayout, bytes: Option<usize>) -> rusqlite::Result<()> {
    let body = bytes.map(|_| {
        serde_json::to_string(&Body {
            windows: layout.windows.clone(),
            active: layout.active,
            previous: layout.previous,
        })
        .expect("a layout encodes")
    });
    tx.execute(
        "INSERT INTO worktree_layouts (project_id, worktree, rev, body, bytes) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (project_id, worktree) DO UPDATE SET \
         rev = excluded.rev, body = excluded.body, bytes = excluded.bytes",
        params![
            layout.worktree.project.0,
            layout.worktree.path,
            layout.rev.0 as i64,
            body,
            bytes.unwrap_or(0) as i64
        ],
    )
    .map(drop)
}

fn select_worktree(
    tx: &Connection,
    worktree: WorktreeRef,
    base_rev: Option<LayoutRev>,
) -> rusqlite::Result<ActResult> {
    let current = selection(tx)?;
    let rev = current.as_ref().map(|s| s.rev);
    if rev != base_rev {
        return Ok(rejected(Rejection::LayoutConflict { current: rev }));
    }
    if current.is_some_and(|s| s.worktree.as_ref() == Some(&worktree)) {
        return Ok(done(None));
    }
    let next = rev.map_or(1, |r| r.0 + 1);
    let proposed = WorkspaceSelection {
        rev: LayoutRev(next),
        worktree: Some(worktree.clone()),
    };
    if !fits(tx, Change::Selection(&proposed))? {
        return Ok(rejected(Rejection::LayoutLimit {}));
    }
    tx.execute(
        "INSERT INTO workspace_selection (id, rev, project_id, worktree) VALUES (1, ?1, ?2, ?3) \
         ON CONFLICT (id) DO UPDATE SET rev = excluded.rev, project_id = excluded.project_id, \
         worktree = excluded.worktree",
        params![next as i64, worktree.project.0, worktree.path],
    )?;
    Ok(done(None))
}

/// Whether `binding` is shown in `layout` or any other worktree's.
fn placed_anywhere(
    tx: &Connection,
    layout: &WorktreeLayout,
    binding: &Binding,
) -> rusqlite::Result<bool> {
    if layout.find(binding).is_some() {
        return Ok(true);
    }
    Ok(layouts(tx)?
        .iter()
        .filter(|l| l.worktree != layout.worktree)
        .any(|l| l.find(binding).is_some()))
}

/// What a pane showing `binding` in `worktree` shows, or why it can't:
/// the session or open terminal must exist and belong to `worktree`. A
/// terminal belongs to the worktree it was started for; a session to its
/// `owner`, from [`owner_of`].
fn placeable(
    tx: &Connection,
    worktree: &WorktreeRef,
    owner: Option<&WorktreeRef>,
    binding: &Binding,
) -> rusqlite::Result<Result<Placed, Rejection>> {
    match binding {
        Binding::Terminal { terminal } => {
            let row: Option<(String, String, String, String)> = tx
                .query_row(
                    "SELECT project_id, worktree, kind, current_run FROM terminals \
                     WHERE terminal_id = ?1 AND closed_at IS NULL",
                    [terminal.to_string()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let Some((project, path, kind, run)) = row else {
                return Ok(Err(Rejection::NotFound {}));
            };
            if kind == "popup" || project != worktree.project.0 || path != worktree.path {
                return Ok(Err(Rejection::NotPlaceable {}));
            }
            let run = crate::source::parse_run(&run)
                .ok_or_else(|| bad_column(format!("current_run {run:?} of {terminal}")))?;
            Ok(Ok(Placed::Terminal {
                terminal: *terminal,
                run,
            }))
        }
        Binding::Agent { session } => {
            let known = tx
                .query_row(
                    "SELECT 1 FROM sessions WHERE session_id = ?1",
                    [session.to_string()],
                    |_| Ok(()),
                )
                .optional()?;
            if known.is_none() {
                return Ok(Err(Rejection::NotFound {}));
            }
            if owner != Some(worktree) {
                return Ok(Err(Rejection::NotPlaceable {}));
            }
            Ok(Ok(Placed::Agent { session: *session }))
        }
    }
}

/// The deepest of `listed` that holds `cwd`.
fn owner<'a>(listed: &'a [(ProjectId, PathBuf)], cwd: &Path) -> Option<&'a (ProjectId, PathBuf)> {
    listed
        .iter()
        .filter(|(_, w)| cwd.starts_with(w))
        .max_by_key(|(_, w)| w.components().count())
}

#[cfg(test)]
mod tests {
    use chasm_model::TerminalId;
    use chasm_protocol::layout::Ratio;

    use super::*;

    fn db() -> (tempfile::TempDir, Connection) {
        let tmp = tempfile::tempdir().unwrap();
        let conn = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        (tmp, conn)
    }

    fn worktree(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn terminal(conn: &Connection, path: &str, kind: &str) -> TerminalId {
        let id = TerminalId(ulid::Ulid::generate());
        conn.execute(
            "INSERT INTO terminals (terminal_id, project_id, worktree, kind, current_run, \
             created_at) VALUES (?1, 'p', ?2, ?3, '1', 0)",
            params![id.to_string(), path, kind],
        )
        .unwrap();
        id
    }

    fn target(path: &str, base_rev: Option<u64>) -> LayoutTarget {
        LayoutTarget {
            worktree: worktree(path),
            base_rev: base_rev.map(LayoutRev),
        }
    }

    fn place(conn: &Connection, base: Option<u64>, binding: Binding, at: Placement) -> ActResult {
        let action = LayoutAction::Place {
            target: target("/w", base),
            resource: PlaceResource::Existing { binding },
            at,
        };
        decide(conn, &action, None, None).unwrap()
    }

    fn tab() -> Placement {
        Placement::NewTab {
            name: None,
            activate: false,
        }
    }

    fn placed(result: &ActResult) -> (WindowId, PaneId) {
        match result {
            ActResult::Done {
                created: Some(Created::Placed { window, pane, .. }),
                ..
            } => (*window, *pane),
            other => panic!("not placed: {other:?}"),
        }
    }

    fn reason(result: ActResult) -> Rejection {
        match result {
            ActResult::Rejected { reason } => reason,
            other => panic!("not rejected: {other:?}"),
        }
    }

    #[test]
    fn revisions_grow_through_an_emptied_record_and_a_reopen() {
        let (tmp, conn) = db();
        let t1 = terminal(&conn, "/w", "shell");
        let (w, p) = placed(&place(
            &conn,
            None,
            Binding::Terminal { terminal: t1 },
            tab(),
        ));
        let layout = |c: &Connection| stored(c, &worktree("/w")).unwrap();
        assert_eq!(layout(&conn).layout.unwrap().rev, LayoutRev(1));
        // Emptied, as closing its last window will.
        let mut empty = layout(&conn).layout.unwrap();
        empty.close_window(w).unwrap();
        empty.rev = LayoutRev(2);
        store(&conn, &empty, None).unwrap();
        assert!(layouts(&conn).unwrap().is_empty());
        drop(conn);
        let conn = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        // An edit of the old record finds nothing to edit.
        let stale = LayoutAction::SetZoom {
            target: target("/w", Some(1)),
            window: w,
            zoomed: true,
        };
        assert_eq!(
            reason(decide(&conn, &stale, None, None).unwrap()),
            Rejection::LayoutConflict { current: None }
        );
        let (_, p2) = placed(&place(
            &conn,
            None,
            Binding::Terminal { terminal: t1 },
            tab(),
        ));
        assert_ne!(p, p2);
        assert_eq!(layout(&conn).layout.unwrap().rev, LayoutRev(3));
    }

    #[test]
    fn edits_check_the_revision_then_the_ids() {
        let (_tmp, conn) = db();
        let (t1, t2) = (
            terminal(&conn, "/w", "shell"),
            terminal(&conn, "/w", "shell"),
        );
        let (w, p) = placed(&place(
            &conn,
            None,
            Binding::Terminal { terminal: t1 },
            tab(),
        ));
        let split = Placement::Split {
            window: w,
            pane: p,
            axis: chasm_protocol::layout::Axis::LeftRight,
            side: chasm_protocol::layout::Side::After,
        };
        // Against the first revision after it moved on.
        let stale = place(
            &conn,
            None,
            Binding::Terminal { terminal: t2 },
            split.clone(),
        );
        assert_eq!(
            reason(stale),
            Rejection::LayoutConflict {
                current: Some(LayoutRev(1))
            }
        );
        placed(&place(
            &conn,
            Some(1),
            Binding::Terminal { terminal: t2 },
            split,
        ));
        let ratio = |base: u64, divider: DividerId| LayoutAction::SetRatio {
            target: target("/w", Some(base)),
            window: w,
            divider,
            ratio: Ratio::new(300).unwrap(),
        };
        let gone = DividerId(ulid::Ulid::generate());
        assert_eq!(
            reason(decide(&conn, &ratio(2, gone), None, None).unwrap()),
            Rejection::NotFound {}
        );
        assert_eq!(
            reason(decide(&conn, &ratio(1, gone), None, None).unwrap()),
            Rejection::LayoutConflict {
                current: Some(LayoutRev(2))
            }
        );
        // An edit that changes nothing keeps the revision.
        let select = LayoutAction::SelectTab {
            target: target("/w", Some(2)),
            window: w,
        };
        assert!(matches!(
            decide(&conn, &select, None, None).unwrap(),
            ActResult::Done { .. }
        ));
        assert_eq!(
            stored(&conn, &worktree("/w")).unwrap().layout.unwrap().rev,
            LayoutRev(2)
        );
    }

    #[test]
    fn only_an_unplaced_shell_of_the_worktree_is_placed() {
        let (_tmp, conn) = db();
        let shell = terminal(&conn, "/w", "shell");
        let popup = terminal(&conn, "/w", "popup");
        let elsewhere = terminal(&conn, "/other", "shell");
        let t = |terminal| Binding::Terminal { terminal };
        assert_eq!(
            reason(place(&conn, None, t(popup), tab())),
            Rejection::NotPlaceable {}
        );
        assert_eq!(
            reason(place(&conn, None, t(elsewhere), tab())),
            Rejection::NotPlaceable {}
        );
        assert_eq!(
            reason(place(
                &conn,
                None,
                t(TerminalId(ulid::Ulid::generate())),
                tab()
            )),
            Rejection::NotFound {}
        );
        placed(&place(&conn, None, t(shell), tab()));
        assert_eq!(
            reason(place(&conn, Some(1), t(shell), tab())),
            Rejection::AlreadyPlaced {}
        );
        conn.execute(
            "UPDATE terminals SET closed_at = 1 WHERE terminal_id = ?1",
            [elsewhere.to_string()],
        )
        .unwrap();
        let other = LayoutAction::Place {
            target: target("/other", None),
            resource: PlaceResource::Existing {
                binding: t(elsewhere),
            },
            at: tab(),
        };
        assert_eq!(
            reason(decide(&conn, &other, None, None).unwrap()),
            Rejection::NotFound {}
        );
    }

    #[test]
    fn a_session_belongs_to_its_deepest_worktree() {
        // A repository nested in another's worktree owns its own sessions.
        let listed = [
            (ProjectId("outer".into()), PathBuf::from("/r")),
            (ProjectId("inner".into()), PathBuf::from("/r/nested")),
        ];
        assert_eq!(owner(&listed, Path::new("/r/a")), Some(&listed[0]));
        assert_eq!(owner(&listed, Path::new("/r/nested/b")), Some(&listed[1]));
        assert_eq!(owner(&listed, Path::new("/rx")), None);
    }

    #[test]
    fn the_budget_counts_the_ui_state_and_other_layouts() {
        let (_tmp, conn) = db();
        let big = "\"".repeat(BUDGET / 2);
        // Escaped, each quote takes two bytes.
        assert!(!ui_state_fits(&conn, &big).unwrap());
        assert!(ui_state_fits(&conn, &big[..BUDGET / 4]).unwrap());
        conn.execute(
            "INSERT INTO worktree_layouts (project_id, worktree, rev, body, bytes) \
             VALUES ('p', '/a', 1, '{}', ?1)",
            [(BUDGET - 10) as i64],
        )
        .unwrap();
        assert!(!ui_state_fits(&conn, "0123456789").unwrap());
        assert!(fits(&conn, Change::Layout(&worktree("/a"), BUDGET)).unwrap());
        assert!(!fits(&conn, Change::Layout(&worktree("/b"), 11)).unwrap());
        let select = LayoutAction::SelectWorktree {
            worktree: worktree("/a"),
            base_rev: None,
        };
        assert_eq!(
            reason(decide(&conn, &select, None, None).unwrap()),
            Rejection::LayoutLimit {}
        );
    }
}
