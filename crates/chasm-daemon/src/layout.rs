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
//! Placing a new shell or agent session creates it in the same transaction:
//! the shell's terminal row and reserved run, or the session's row, whose
//! directory [`prepare`] made beforehand. A new command terminal is a
//! shell's terminal whose first run runs the command, named after the new
//! tab it gets, if that has a name. The shell or command starts once the
//! transaction commits.
//!
//! A new worktree's session, once its setup ends, gets the tab its
//! config's `panes` describe ([`lay_out_panes`]).
//!
//! A session or shell made by an action that doesn't place it,
//! `NewSession`, `chasm ctl session new`, `CreateWorktree` with an agent and
//! `CreateShell`, gets a tab of its own in the same transaction
//! ([`place_new`]), after the others and unselected; a popup gets none. A session whose directory no
//! registered worktree holds belongs to no layout and stays in no pane;
//! the Index lists it with no project.
//!
//! An archived session can't be placed; archiving it removes its pane
//! ([`unbind_agent`]).
//!
//! Closing a pane or tab closes the terminals it showed, in the same
//! transaction, and leaves their runs to end once it commits; a session it
//! showed keeps running, with its draft, in no pane, unless it is a blank
//! tab's untouched session, which goes ([`crate::discard`]).
//! `CloseTerminal` removes the terminal's pane ([`unbind`]), as does a
//! terminal closing because its run exited by itself
//! ([`record_end`](crate::terminal::record_end)).
//!
//! Every write keeps the whole `Workspace` snapshot, layouts, selection and
//! stored UI state, inside [`BUDGET`], so it always fits in one frame.

pub(crate) mod panes;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chasm_model::{DividerId, Harness, PaneId, SessionId, TerminalId, WindowId};
use chasm_protocol::layout::{
    Binding, LayoutAction, LayoutError, LayoutRev, LayoutTarget, PlaceResource, Placed, Placement,
    Window, WorkspaceSelection, WorktreeLayout, clean_name,
};
use chasm_protocol::wire::MAX_FRAME_LEN;
use chasm_protocol::{
    ActResult, Created, ProjectId, ProjectKind, Rejection, Row, TerminalCommand, WorktreeRef,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::asks::{LATE_WAIT, limit};
use crate::command::rejected;
use crate::listing::{Claim, Dir, Unlisted};
use crate::terminal::{self, Target};
use crate::{Shared, now_ms};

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

pub(crate) fn origin(
    db: &Connection,
    call: &chasm_protocol::pane::Launch,
) -> rusqlite::Result<bool> {
    let layout = stored(db, &call.worktree)?.layout;
    Ok(layout
        .as_ref()
        .and_then(|l| l.window(call.window))
        .and_then(|w| w.root.binding(call.pane))
        == Some(&call.binding))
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

/// `profile`'s selected worktree, if one was ever selected.
pub(crate) fn selection_of(
    db: &Connection,
    profile: &str,
) -> rusqlite::Result<Option<WorkspaceSelection>> {
    db.query_row(
        "SELECT rev, project_id, worktree FROM workspace_selection WHERE profile_id = ?1",
        [profile],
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
pub(crate) fn ui_state_bytes(blob: Option<&str>) -> usize {
    blob.map_or(0, |b| {
        serde_json::to_vec(b).expect("a string encodes").len()
    })
}

/// Bytes `selection` takes in a snapshot, with its separator.
pub(crate) fn selection_bytes(selection: &WorkspaceSelection) -> usize {
    let row = Row::WorkspaceSelection(selection.clone());
    serde_json::to_vec(&row).expect("a row encodes").len() + 1
}

/// One part of the Workspace snapshot replaced.
enum Change<'a> {
    /// The layout of a worktree, taking this many bytes.
    Layout(&'a WorktreeRef, usize),
    /// A profile's UI state, taking this many bytes.
    UiState(&'a str, usize),
    /// A profile's selection, taking this many bytes.
    Selection(&'a str, usize),
}

/// Whether every profile's snapshot stays inside [`BUDGET`] with `change`
/// made: the layouts are each profile's, and the UI state and selection
/// its own.
fn fits(tx: &Connection, change: Change) -> rusqlite::Result<bool> {
    let (mut layout, mut ui_state, mut selection) = ((None, 0), (None, 0), (None, 0));
    match change {
        Change::Layout(w, n) => layout = (Some((w.project.0.as_str(), w.path.as_str())), n),
        Change::UiState(profile, n) => ui_state = (Some(profile), n),
        Change::Selection(profile, n) => selection = (Some(profile), n),
    }
    let (project, path) = layout.0.unzip();
    // The other layouts, and the largest profile's UI state and selection.
    let stored: i64 = tx
        .prepare_cached(
            "SELECT (SELECT COALESCE(SUM(bytes), 0) FROM worktree_layouts                WHERE body IS NOT NULL AND NOT (project_id IS ?1 AND worktree IS ?2))              + (SELECT COALESCE(MAX(own), 0) FROM (SELECT SUM(bytes) AS own FROM (                  SELECT profile_id, bytes FROM ui_state WHERE profile_id IS NOT ?3                  UNION ALL SELECT ?3, ?4 WHERE ?3 IS NOT NULL                  UNION ALL SELECT profile_id, bytes FROM workspace_selection                    WHERE profile_id IS NOT ?5                  UNION ALL SELECT ?5, ?6 WHERE ?5 IS NOT NULL)                GROUP BY profile_id))",
        )?
        .query_row(
            params![
                project,
                path,
                ui_state.0,
                ui_state.1 as i64,
                selection.0,
                selection.1 as i64
            ],
            |r| r.get(0),
        )?;
    Ok(stored as usize + layout.1 <= BUDGET)
}

/// Stores `blob` as `profile`'s UI state, unless it would take a profile's
/// snapshot past [`BUDGET`]; whether it was stored.
pub(crate) fn set_ui_state(tx: &Connection, profile: &str, blob: &str) -> rusqlite::Result<bool> {
    let bytes = ui_state_bytes(Some(blob));
    if !fits(tx, Change::UiState(profile, bytes))? {
        return Ok(false);
    }
    tx.execute(
        "INSERT INTO ui_state (profile_id, blob, bytes) VALUES (?1, ?2, ?3) \
         ON CONFLICT (profile_id) DO UPDATE SET blob = excluded.blob, bytes = excluded.bytes",
        params![profile, blob, bytes as i64],
    )?;
    Ok(true)
}

/// `profile`'s UI state, if the app stored any.
pub(crate) fn ui_state_of(db: &Connection, profile: &str) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT blob FROM ui_state WHERE profile_id = ?1",
        [profile],
        |r| r.get(0),
    )
    .optional()
}

/// Stores the display preferences every profile shares.
pub(crate) fn set_display_state(tx: &Connection, blob: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO display_state (id, blob) VALUES (1, ?1) \
         ON CONFLICT (id) DO UPDATE SET blob = excluded.blob",
        [blob],
    )?;
    Ok(())
}

/// The display preferences, if the app stored any.
pub(crate) fn display_state(db: &Connection) -> rusqlite::Result<Option<String>> {
    db.query_row("SELECT blob FROM display_state WHERE id = 1", [], |r| {
        r.get(0)
    })
    .optional()
}

/// The worktree a layout action names that must be one git lists: the
/// target of one that places a binding, and a selected worktree.
pub(crate) fn resolves(action: &LayoutAction) -> Option<&WorktreeRef> {
    match action {
        LayoutAction::Pane { target, .. }
        | LayoutAction::Place { target, .. }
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
        | LayoutAction::Place {
            at: Placement::BesideAgent { session, .. },
            ..
        }
        | LayoutAction::OpenAgent { session, .. } => Some(*session),
        _ => None,
    }
}

/// The worktree `session` belongs to, as the Index assigns it: the deepest
/// worktree of any registered project that holds its directory, or its
/// profile's Home. A project git can't list has no worktrees, as in the
/// Index. Asks git, so called outside the transaction; `None` for an
/// unknown session or a directory no worktree holds.
pub(crate) fn owner_of(shared: &Shared, session: SessionId) -> Result<Option<WorktreeRef>, String> {
    let row: Option<(String, Option<String>)> = shared
        .db()
        .query_row(
            "SELECT cwd, profile_id FROM sessions WHERE session_id = ?1",
            [session.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    match row {
        Some((cwd, profile)) => owner_of_dir_in(shared, Path::new(&cwd), profile.as_deref()),
        None => Ok(None),
    }
}

/// The deepest worktree of any registered project that holds `cwd`, or
/// the active profile's Home. Asks git.
pub(crate) fn owner_of_dir(shared: &Shared, cwd: &Path) -> Result<Option<WorktreeRef>, String> {
    owner_of_dir_in(shared, cwd, None)
}

/// [`owner_of_dir`], with `profile`'s Home rather than the active
/// profile's.
pub(crate) fn owner_of_dir_in(
    shared: &Shared,
    cwd: &Path,
    profile: Option<&str>,
) -> Result<Option<WorktreeRef>, String> {
    owner_by(shared, cwd, profile, limit()).map_err(|silent| silent.message)
}

/// The worktree of [`owner_of_dir_in`], or, if a project that doesn't
/// answer may hold `cwd`, the one of it that did when it last answered.
pub(crate) fn last_owner_of_dir(
    shared: &Shared,
    cwd: &Path,
    profile: &str,
) -> Result<Option<WorktreeRef>, String> {
    owner_by(shared, cwd, Some(profile), limit()).or_else(|silent| match silent.worktree {
        Some(worktree) => Ok(Some(worktree)),
        None => Err(silent.message),
    })
}

/// [`owner_of_dir_in`], each project given `limit` to answer.
fn owner_by(
    shared: &Shared,
    cwd: &Path,
    profile: Option<&str>,
    limit: Duration,
) -> Result<Option<WorktreeRef>, Silent> {
    let until = Instant::now() + limit;
    let looked = shared.listing.look(cwd, until);
    let listed = listed(shared, profile, until);
    let cwd = canonical(shared.listing.looked(looked), cwd);
    let listed = listed.map_err(|message| Silent {
        project: None,
        worktree: None,
        message,
    })?;
    owner_in(shared, &listed, &cwd)
}

/// Resolves a batch of session directories with one worktree listing per
/// profile. One that may be in a project that doesn't answer is taken for
/// that project's.
pub(crate) fn projects_of_dirs<'a>(
    shared: &Shared,
    dirs: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<Vec<Option<ProjectId>>, String> {
    let until = Instant::now() + limit();
    let looked: Vec<_> = (dirs.into_iter())
        .map(|(cwd, profile)| {
            let cwd = Path::new(cwd);
            (cwd, profile, shared.listing.look(cwd, until))
        })
        .collect();
    let mut listings = std::collections::HashMap::new();
    let found: Vec<_> = looked
        .into_iter()
        .map(|(cwd, profile, looked)| {
            let listed =
                (listings.entry(profile)).or_insert_with(|| listed(shared, Some(profile), until));
            // Waited for even if nothing is listed.
            let cwd = canonical(shared.listing.looked(looked), cwd);
            let listed = listed.as_ref().map_err(String::clone)?;
            Ok(match owner_in(shared, listed, &cwd) {
                Ok(owner) => owner.map(|w| w.project),
                Err(silent) => silent.project,
            })
        })
        .collect();
    found.into_iter().collect()
}

/// `path` with symlinks resolved, or as it is if it isn't there or its
/// drive doesn't answer.
fn canonical(looked: Option<Dir>, path: &Path) -> PathBuf {
    looked
        .and_then(|dir| dir.canonical)
        .unwrap_or_else(|| path.to_owned())
}

/// A project that doesn't answer and may hold a directory.
struct Silent {
    project: Option<ProjectId>,
    /// Its worktree that held the directory when it last answered.
    worktree: Option<WorktreeRef>,
    /// Why, naming the project.
    message: String,
}

/// The deepest of `listed` that holds `cwd`, canonical, as a worktree's
/// key. A project git can't list has no worktrees, as in the Index, but one
/// that doesn't answer and may hold `cwd` as deep is an error.
fn owner_in(shared: &Shared, listed: &Projects, cwd: &Path) -> Result<Option<WorktreeRef>, Silent> {
    let key = |project: &ProjectId, path: &Path| {
        Some(WorktreeRef {
            project: project.clone(),
            path: path.to_str()?.to_owned(),
        })
    };
    let owner = owner(&listed.worktrees, cwd);
    let depth = owner.map(|(_, w, _)| w.components().count());
    if let Some((silent, at)) = listed.unlistable_at(shared, cwd, depth, |u| u.silent) {
        return Err(Silent {
            project: Some(silent.project.clone()),
            worktree: (silent.last.iter().any(|w| w == at))
                .then(|| key(&silent.project, at))
                .flatten(),
            message: silent.message.clone(),
        });
    }
    Ok(owner.and_then(|(project, path, _)| key(project, path)))
}

/// A registered worktree: its project, its path and the project's kind,
/// which says whether it holds the directories under it.
type Listed = (ProjectId, PathBuf, ProjectKind);

/// Every registered project's worktrees, and the projects whose aren't
/// known.
struct Projects {
    worktrees: Vec<Listed>,
    unlistable: Vec<Unlistable>,
}

/// A registered project whose git directory exists but git can't list, or
/// that doesn't answer.
struct Unlistable {
    project: ProjectId,
    root: PathBuf,
    git_dir: PathBuf,
    /// Why, naming the project.
    message: String,
    /// It doesn't answer.
    silent: bool,
    /// The worktrees one that doesn't answer had when it last did.
    last: Vec<PathBuf>,
}

impl Projects {
    /// The first project `which` allows that may have a worktree holding
    /// `dir`, canonical, at `depth` or deeper, and where, as far as can be
    /// told without git: its main one, one it had, or one whose `.git`
    /// names its git directory.
    fn unlistable_at<'a, 'b>(
        &'a self,
        shared: &Shared,
        dir: &'b Path,
        depth: Option<usize>,
        which: impl Fn(&Unlistable) -> bool,
    ) -> Option<(&'a Unlistable, &'b Path)> {
        let unlistable: Vec<_> = self.unlistable.iter().filter(|u| which(u)).collect();
        if unlistable.is_empty() {
            return None;
        }
        let mut claims: Option<Vec<Claim>> = None;
        (dir.ancestors())
            .take_while(|a| Some(a.components().count()) >= depth)
            .find_map(|at| {
                let known =
                    (unlistable.iter()).find(|u| u.root == at || u.last.iter().any(|w| w == at));
                if let Some(known) = known {
                    return Some((*known, at));
                }
                let until = Instant::now() + LATE_WAIT;
                let claims = claims.get_or_insert_with(|| shared.listing.claims(dir, until));
                let named = &claims.iter().find(|c| c.dir == at)?.git_dirs;
                let is = |git_dir: &Path| unlistable.iter().find(|u| u.git_dir == git_dir);
                let found = named.iter().find_map(|n| is(n)).or_else(|| {
                    named.iter().find_map(|n| {
                        let looked = shared.listing.looked(shared.listing.look(n, until));
                        is(&looked?.canonical?)
                    })
                });
                found.map(|u| (*u, at))
            })
    }
}

/// The non-bare worktrees of every registered project, as git lists them,
/// and each folder project's folder: of each profile's Home, `profile`'s,
/// or the active profile's. A project git can't list, or that doesn't
/// answer by `until`, has none, and is returned beside them unless its git
/// directory is gone.
fn listed(shared: &Shared, profile: Option<&str>, until: Instant) -> Result<Projects, String> {
    let config = shared.settings.config();
    let db = shared.db();
    let active = match profile {
        Some(profile) => profile.to_owned(),
        None => crate::profile::active(&db, &config).map_err(|e| e.to_string())?,
    };
    let projects = db
        .prepare(
            "SELECT project_id, root, common_git_dir, kind FROM projects \
             WHERE kind <> 'home' OR profile_id = ?1",
        )
        .and_then(|mut stmt| {
            stmt.query_map([&active], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<Vec<(String, String, Option<String>, String)>>>()
        })
        .map_err(|e| e.to_string())?;
    drop(db);
    let tools = crate::worktree::tools(shared)?;
    let mut worktrees = Vec::new();
    let mut unlistable = Vec::new();
    let mut ids = Vec::new();
    let mut repositories = Vec::new();
    for (project, root, git_dir, kind) in projects {
        match git_dir {
            Some(git_dir) => {
                ids.push(project);
                repositories.push(chasm_catalog::Project {
                    git_dir: git_dir.into(),
                    root: root.into(),
                });
            }
            None => {
                let kind = crate::folder::kind_of(&kind);
                worktrees.push((ProjectId(project), PathBuf::from(root), kind));
            }
        }
    }
    let answers = shared.listing.worktrees(&tools, &repositories, until);
    for ((project, repository), answer) in ids.into_iter().zip(repositories).zip(answers) {
        let (message, silent, gone, last) = match answer {
            Ok(found) => {
                shared.unlisted.lock().unwrap().clear(&project);
                worktrees.extend(
                    (found.into_iter().filter(|w| !w.bare))
                        .map(|w| (ProjectId(project.clone()), w.path, ProjectKind::Git)),
                );
                continue;
            }
            Err(Unlisted::Damaged { message, gone }) => (message, false, gone, Vec::new()),
            Err(Unlisted::Silent { message, last }) => (message, true, false, last),
        };
        if shared.unlisted.lock().unwrap().is_news(&project, &message) {
            eprintln!("chasmd: {message}");
        }
        if !gone {
            unlistable.push(Unlistable {
                project: ProjectId(project),
                root: repository.root,
                git_dir: repository.git_dir,
                message,
                silent,
                last,
            });
        }
    }
    Ok(Projects {
        worktrees,
        unlistable,
    })
}

/// The folder of every worktree and folder project.
pub(crate) fn folders(shared: &Shared) -> Result<Vec<PathBuf>, String> {
    let listed = listed(shared, None, Instant::now() + limit())?;
    Ok((listed.worktrees.into_iter())
        .map(|(_, path, _)| path)
        .collect())
}

/// Where a terminal `chasm terminal create` asks for goes: the worktree,
/// and the directory it starts in, `None` for the worktree's root.
#[derive(Debug)]
pub(crate) struct Resolved {
    pub worktree: WorktreeRef,
    pub cwd: Option<String>,
    pub layout_rev: Option<LayoutRev>,
}

/// Resolves the target of `chasm terminal create`, run in `caller`:
/// `worktree`, the path of a registered worktree as git lists it or one
/// naming the same directory, or else the deepest registered worktree
/// holding `caller`. It starts in `launch` if given, which must be a
/// directory that worktree is the deepest one holding; else in `caller` if
/// it is, else at the worktree's root. A worktree two projects list equally
/// deep is an error, and so is a directory that may be in a worktree of a
/// project git can't list or that doesn't answer, unless a deeper listed
/// one holds it. Asks git, so called outside a transaction.
pub(crate) fn resolve_target(
    shared: &Shared,
    worktree: Option<&Path>,
    caller: &Path,
    launch: Option<&Path>,
) -> Result<Resolved, String> {
    let paths = worktree.into_iter().chain([caller]).chain(launch);
    if let Some(relative) = paths.into_iter().find(|p| !p.is_absolute()) {
        return Err(format!("{} is not an absolute path", relative.display()));
    }
    let until = Instant::now() + limit();
    let look = |path: &Path| shared.listing.look(path, until);
    let asked = (worktree.map(look), look(caller), launch.map(look));
    let projects = listed(shared, None, until);
    let looked = |asked| shared.listing.looked(asked);
    let worktree_dir = asked.0.and_then(looked);
    let caller_dir = looked(asked.1);
    let launch_dir = asked.2.and_then(looked);
    if let (Some(launch), Some(Dir { is_dir: false, .. })) = (launch, &launch_dir) {
        return Err(format!("{} is not a directory", launch.display()));
    }
    let projects = projects?;
    // A directory with symlinks resolved, and whether its drive answers.
    let place = |looked: Option<Dir>, path: &Path| {
        let answers = looked.is_some();
        (canonical(looked, path), answers)
    };
    let caller = place(caller_dir, caller);
    let unique = |found: Vec<&Listed>, what: &Path| match found[..] {
        [] => Err(format!("no registered worktree holds {}", what.display())),
        [one] => Ok(one.clone()),
        _ => Err(format!(
            "more than one registered worktree is {}",
            what.display()
        )),
    };
    // The listed worktrees holding a directory and the depth of the
    // deepest, or an error if one of a project whose worktrees aren't
    // known may be as deep.
    let holding = |(dir, answers): &(PathBuf, bool)| {
        let holding: Vec<_> = (projects.worktrees.iter())
            .filter(|(_, w, kind)| crate::folder::holds(*kind, w, dir))
            .collect();
        let depth = holding.iter().map(|(_, w, _)| w.components().count()).max();
        match projects.unlistable_at(shared, dir, depth, |_| true) {
            Some((project, _)) => Err(project.message.clone()),
            None if !answers => Err(crate::listing::silent(dir)),
            None => Ok((holding, depth)),
        }
    };
    let deepest = |place: &(PathBuf, bool)| {
        let (holding, depth) = holding(place)?;
        unique(
            holding
                .into_iter()
                .filter(|(_, w, _)| Some(w.components().count()) == depth)
                .collect(),
            &place.0,
        )
    };
    let target = match worktree {
        Some(path) => {
            let place = place(worktree_dir, path);
            holding(&place)?;
            let path = place.0;
            let found: Vec<_> = (projects.worktrees.iter())
                .filter(|(_, w, _)| *w == path)
                .collect();
            if found.is_empty() {
                return Err(format!("{} is not a registered worktree", path.display()));
            }
            unique(found, &path)?
        }
        None => deepest(&caller)?,
    };
    let start = match launch.map(|launch| place(launch_dir, launch)) {
        Some(launch) => {
            if deepest(&launch)? != target {
                return Err(format!(
                    "{} is not in the worktree {}",
                    launch.0.display(),
                    target.1.display()
                ));
            }
            let launch = launch.0.into_os_string().into_string();
            Some(launch.map_err(|l| format!("{} is not UTF-8", Path::new(&l).display()))?)
        }
        None => match deepest(&caller) {
            Ok(owner) if owner == target => caller.0.to_str().map(str::to_owned),
            _ => None,
        },
    };
    let worktree = WorktreeRef {
        project: target.0.clone(),
        path: target
            .1
            .to_str()
            .ok_or_else(|| format!("{} is not UTF-8", target.1.display()))?
            .to_owned(),
    };
    let layout_rev = stored(&shared.db(), &worktree)
        .map_err(|e| e.to_string())?
        .layout
        .map(|l| l.rev);
    Ok(Resolved {
        worktree,
        cwd: start,
        layout_rev,
    })
}

/// A resource a `Place` creates, as [`prepare`] made it ready.
pub(crate) enum Fresh {
    /// A session [`allocate`](crate::command::allocate)d, with its
    /// canonical working directory, its profile, the harness it runs, whether its
    /// agent asks before it runs a tool, the mode it starts in and what it
    /// starts with of the user's last picks.
    Agent(
        SessionId,
        String,
        String,
        Harness,
        bool,
        Option<chasm_model::AgentMode>,
        chasm_protocol::StartPick,
    ),
    /// A terminal, with the directory it starts in, the command it runs
    /// in place of an interactive shell, if it has one, whether its pane
    /// remains once that exits, and what is added to its environment.
    Terminal(String, Option<TerminalCommand>, bool, Vec<(String, String)>),
}

impl Fresh {
    /// The session it allocated, whose directory goes unless its row was
    /// committed.
    pub(crate) fn session(&self) -> Option<SessionId> {
        match self {
            Fresh::Agent(session, ..) => Some(*session),
            Fresh::Terminal(..) => None,
        }
    }
}

/// Readies the resource a `Place` creates in `resolved`, the target as git
/// lists it, outside the transaction: a session's directory is made, and a
/// directory to start in must be one whose deepest worktree is the
/// target. Without a directory a resource starts at the worktree's root;
/// a shell there starts, or fails visibly, even if the root is gone.
/// `None` if the action creates nothing or names no listed worktree; an
/// `Err` if git can't be asked.
pub(crate) fn prepare(
    shared: &Shared,
    action: &LayoutAction,
    resolved: Option<&Target>,
) -> Result<Option<Result<Fresh, Rejection>>, String> {
    let LayoutAction::Place {
        target,
        resource,
        at,
    } = action
    else {
        return Ok(None);
    };
    if matches!(at, Placement::BesideAgent { .. })
        && !matches!(resource, PlaceResource::Command { .. })
    {
        return Ok(Some(Err(Rejection::NotPlaceable {})));
    }
    let (cwd, agent, command, remain, env) = match resource {
        PlaceResource::Agent {
            cwd,
            harness,
            ask_approvals,
            last_picked,
        } => (
            cwd,
            Some((*harness, *ask_approvals, *last_picked)),
            None,
            false,
            &[][..],
        ),
        PlaceResource::Shell { cwd } => (cwd, None, None, false, &[][..]),
        PlaceResource::Command {
            command,
            cwd,
            remain_on_exit,
            env,
        } => (cwd, None, Some(command), *remain_on_exit, &env[..]),
        PlaceResource::Existing { .. } => return Ok(None),
    };
    if !terminal::valid_env(env) {
        return Ok(Some(Err(Rejection::NotPlaceable {})));
    }
    let Some(Target::Worktree(root)) = resolved else {
        return Ok(None);
    };
    let dir = match cwd {
        None => root.clone(),
        Some(cwd) => {
            let Some(dir) = Path::new(cwd)
                .is_absolute()
                .then(|| shared.listing.dir(Path::new(cwd)))
                .transpose()?
                .filter(|d| d.is_dir)
                .and_then(|d| d.canonical?.into_os_string().into_string().ok())
            else {
                return Ok(Some(Err(Rejection::NotFound {})));
            };
            let key = WorktreeRef {
                project: target.worktree.project.clone(),
                path: root.clone(),
            };
            // Home's, of its own profile.
            let profile = crate::profile::of_project(shared, &key.project).ok();
            let profile = profile.as_ref().map(|p| p.id.as_str());
            if owner_of_dir_in(shared, Path::new(&dir), profile)? != Some(key) {
                return Ok(Some(Err(Rejection::NotPlaceable {})));
            }
            dir
        }
    };
    let command = match command {
        Some(command) if !valid_command(command) => {
            return Ok(Some(Err(Rejection::Internal {
                message: format!("a command must be 1 to {MAX_COMMAND} bytes long and hold no NUL"),
            })));
        }
        Some(command) => Some(TerminalCommand {
            command: command.clone(),
            name: match at {
                Placement::Pane { name, .. }
                | Placement::NewTab { name, .. }
                | Placement::BesideAgent { name, .. } => match clean_name(name.clone()) {
                    Ok(name) => name,
                    Err(_) => return Ok(Some(Err(Rejection::LayoutLimit {}))),
                },
                Placement::Split { .. } | Placement::Replace { .. } => None,
            },
        }),
        None => None,
    };
    Ok(Some(if let Some((harness, ask, last_picked)) = agent {
        let automatic = matches!(
            at,
            Placement::Pane {
                auto_harness: true,
                ..
            } | Placement::Replace {
                auto_harness: true,
                ..
            }
        );
        let harness = if automatic {
            let last = shared
                .db()
                .query_row(
                    "SELECT last_harness FROM projects WHERE project_id = ?1",
                    [&target.worktree.project.0],
                    |r| crate::publish::global::last_harness(r, 0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(last) = last else {
                return Ok(Some(Err(Rejection::NotFound {})));
            };
            let order = shared.settings.config().agents.order.clone();
            chasm_protocol::pane::first_harness(last, order.as_deref())
        } else {
            harness
        };
        // An agent in Home runs in the profile whose Home it is.
        let profile = match crate::folder::is_home(Path::new(&dir)) {
            true => crate::profile::of_project(shared, &target.worktree.project)
                .map_err(|message| Rejection::Internal { message }),
            false => crate::profile::for_new(shared, Path::new(&dir))
                .map_err(|unplaced| unplaced.rejection(harness)),
        };
        let profile = match profile {
            Ok(profile) => profile,
            Err(rejection) => return Ok(Some(Err(rejection))),
        };
        let ready = |h| crate::harness::startable(h, &profile).is_ok();
        let harness = if automatic {
            let order = shared.settings.config().agents.order.clone();
            chasm_protocol::pane::ready_harness(Some(harness), order.as_deref(), ready)
                .unwrap_or(harness)
        } else {
            harness
        };
        if harness == chasm_model::Harness::OpenCode && ask {
            return Ok(Some(Err(Rejection::Unsupported {})));
        }
        // With no harness able to run, the pane is still created: its blank
        // chat says how to set one up, and sending its first prompt is what
        // chasmd refuses. A harness that can't run while another can is
        // refused here.
        if let Err(unavailable) = crate::harness::startable(harness, &profile)
            && chasm_protocol::pane::FALLBACKS.into_iter().any(ready)
        {
            return Ok(Some(Err(unavailable.into())));
        }
        let mode = crate::command::default_mode(shared, harness);
        crate::command::allocate(shared, &dir, &profile).map(|(session, cwd, id)| {
            let start = match last_picked {
                true => crate::last_pick::starting(shared, harness, Path::new(&cwd), &profile),
                false => Default::default(),
            };
            Fresh::Agent(session, cwd, id, harness, ask, mode, start)
        })
    } else {
        Ok(Fresh::Terminal(dir, command, remain, env.to_vec()))
    }))
}

/// The most bytes a terminal's command may take: every Index snapshot
/// carries it.
pub const MAX_COMMAND: usize = 4 << 10;

/// Whether `command` can be a terminal's: a shell's `-c` argument, which
/// can't hold a NUL, of at most [`MAX_COMMAND`] bytes.
fn valid_command(command: &str) -> bool {
    !command.trim().is_empty() && command.len() <= MAX_COMMAND && !command.contains('\0')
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
/// `resolved` is the worktree [`resolves`] names, as git lists it, `owner`
/// the [`owner_of`] the session [`shows_agent`] names, and `fresh` what
/// [`prepare`] readied. The runs to start or end once it commits go to
/// `effects`, the sessions a close discarded to `discarded`. A rejection
/// may leave rows written: the caller rolls them back.
#[allow(clippy::too_many_arguments)]
pub(crate) fn decide(
    tx: &Connection,
    config: &chasm_config::Config,
    action: &LayoutAction,
    resolved: Option<&Target>,
    owner: Option<&WorktreeRef>,
    fresh: Option<Result<Fresh, Rejection>>,
    effects: &mut Vec<terminal::Effect>,
    discarded: &mut Vec<SessionId>,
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
        LayoutAction::Pane {
            target,
            pane,
            edit: change,
        } => {
            let Some(worktree) = key(&target.worktree) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let target = LayoutTarget {
                worktree,
                base_rev: target.base_rev,
            };
            edit(tx, &target, |l| panes::modify(tx, config, l, *pane, change))
        }
        LayoutAction::SelectWorktree { worktree, base_rev } => {
            let Some(worktree) = key(worktree) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            select_worktree(tx, config, worktree, *base_rev)
        }
        LayoutAction::Place {
            target,
            resource,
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
                if let Placement::BesideAgent { session, .. } = at {
                    if matches!(resource, PlaceResource::Existing { .. }) {
                        return Ok(Err(rejected(Rejection::NotPlaceable {})));
                    }
                    let agent = Binding::Agent { session: *session };
                    if let Err(reason) = placeable(tx, &layout.worktree, owner, &agent)? {
                        return Ok(Err(rejected(reason)));
                    }
                }
                let (binding, placed) = match resource {
                    PlaceResource::Existing { binding } => {
                        let placed = match placeable(tx, &layout.worktree, owner, binding)? {
                            Ok(placed) => placed,
                            Err(reason) => return Ok(Err(rejected(reason))),
                        };
                        if placed_anywhere(tx, layout, binding)? {
                            return Ok(Err(rejected(Rejection::AlreadyPlaced {})));
                        }
                        (binding.clone(), placed)
                    }
                    PlaceResource::Agent { .. }
                    | PlaceResource::Shell { .. }
                    | PlaceResource::Command { .. } => {
                        match create(tx, &layout.worktree, fresh, effects)? {
                            Ok(created) => created,
                            Err(reason) => return Ok(Err(rejected(reason))),
                        }
                    }
                };
                if matches!(at, Placement::Pane { .. } | Placement::Replace { .. }) {
                    return panes::insert(tx, config, layout, at, binding, placed);
                }
                Ok(place(layout, at, binding, placed))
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
                    row: None,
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
        LayoutAction::SwapPanes {
            target,
            window,
            a,
            b,
        } => edit(tx, target, |l| {
            Ok(l.swap_panes(*window, *a, *b)
                .map(|()| None)
                .map_err(layout_rejection))
        }),
        LayoutAction::RotatePanes {
            target,
            window,
            forward,
        } => edit(tx, target, |l| {
            Ok(l.rotate_panes(*window, *forward)
                .map(|()| None)
                .map_err(layout_rejection))
        }),
        LayoutAction::NextLayout { target, window } => edit(tx, target, |l| {
            Ok(l.next_layout(*window)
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
        LayoutAction::ClosePane {
            target,
            window,
            pane,
        } => edit(tx, target, |l| match l.close_pane(*window, *pane) {
            Ok(binding) => end(tx, &[binding], effects, discarded).map(|()| Ok(None)),
            Err(e) => Ok(Err(layout_rejection(e))),
        }),
        LayoutAction::CloseTab { target, window } => {
            edit(tx, target, |l| match l.close_window(*window) {
                Ok(bindings) => end(tx, &bindings, effects, discarded).map(|()| Ok(None)),
                Err(e) => Ok(Err(layout_rejection(e))),
            })
        }
    }
}

/// Creates the resource `fresh` readied, in `worktree`: what a pane
/// showing it binds and shows.
fn create(
    tx: &Connection,
    worktree: &WorktreeRef,
    fresh: Option<Result<Fresh, Rejection>>,
    effects: &mut Vec<terminal::Effect>,
) -> rusqlite::Result<Result<(Binding, Placed), Rejection>> {
    let now = now_ms();
    Ok(Ok(
        match fresh.expect("a resolved worktree's resource is prepared") {
            Err(reason) => return Ok(Err(reason)),
            Ok(Fresh::Agent(session, cwd, profile, harness, ask_approvals, mode, start)) => {
                crate::command::insert_session(
                    tx,
                    session,
                    &profile,
                    &cwd,
                    harness,
                    ask_approvals,
                    now,
                )?;
                crate::discard::mark(tx, session)?;
                crate::command::start_mode(tx, session, harness, ask_approvals, mode)?;
                crate::last_pick::carry(tx, session, &start)?;
                (Binding::Agent { session }, Placed::Agent { session })
            }
            Ok(Fresh::Terminal(cwd, command, remain, env)) => {
                let (terminal, run, mut effect) = terminal::create(
                    tx,
                    &worktree.project.0,
                    &worktree.path,
                    "shell",
                    &cwd,
                    command.as_ref(),
                    now,
                )?;
                if remain {
                    terminal::remain_on_exit(tx, terminal)?;
                }
                if let terminal::Effect::Launch { env: e, .. } = &mut effect {
                    *e = env;
                }
                effects.push(effect);
                (
                    Binding::Terminal { terminal },
                    Placed::Terminal { terminal, run },
                )
            }
        },
    ))
}

/// Puts a new pane showing `binding` at `at`.
fn place(layout: &mut WorktreeLayout, at: &Placement, binding: Binding, placed: Placed) -> Edited {
    let pane = PaneId(ulid::Ulid::generate());
    let (window, result) = match at {
        Placement::Pane { .. } | Placement::Replace { .. } => {
            unreachable!("handled in panes::insert")
        }
        Placement::NewTab { name, activate } => {
            let window = WindowId(ulid::Ulid::generate());
            let r = layout.open_window(window, pane, binding, name.clone(), *activate);
            (window, r)
        }
        Placement::Split {
            window,
            pane: at,
            axis,
            side,
        } => {
            let divider = DividerId(ulid::Ulid::generate());
            let r = layout.split(*window, *at, pane, divider, binding, *axis, *side);
            (*window, r)
        }
        Placement::BesideAgent {
            session,
            axis,
            side,
            ..
        } => {
            let (window, at) = layout
                .find(&Binding::Agent { session: *session })
                .ok_or_else(|| rejected(Rejection::NotFound {}))?;
            let divider = DividerId(ulid::Ulid::generate());
            let r = layout.split_background(window, at, pane, divider, binding, *axis, *side);
            (window, r)
        }
    };
    result
        .map(|()| {
            Some(Created::Placed {
                row: None,
                window,
                pane,
                resource: placed,
            })
        })
        .map_err(layout_rejection)
}

/// Closes the terminals of `bindings`, panes just removed, and discards
/// their untouched blank sessions ([`crate::discard`]); other sessions
/// stay as they are.
fn end(
    tx: &Connection,
    bindings: &[Binding],
    effects: &mut Vec<terminal::Effect>,
    discarded: &mut Vec<SessionId>,
) -> rusqlite::Result<()> {
    let now = now_ms();
    for binding in bindings {
        match binding {
            Binding::Terminal { terminal } => {
                terminal::mark_closed(tx, *terminal, now, effects)?;
            }
            Binding::Agent { session } => {
                if crate::discard::discard(tx, *session)? {
                    discarded.push(*session);
                }
            }
        }
    }
    Ok(())
}

/// The layout of the worktree `terminal` belongs to, the only one that
/// can show it, and the window and pane showing it, if one does.
fn pane_of(
    tx: &Connection,
    terminal: TerminalId,
) -> rusqlite::Result<Option<(WorktreeLayout, WindowId, PaneId)>> {
    let worktree = tx
        .query_row(
            "SELECT project_id, worktree FROM terminals WHERE terminal_id = ?1",
            [terminal.to_string()],
            |r| {
                Ok(WorktreeRef {
                    project: ProjectId(r.get(0)?),
                    path: r.get(1)?,
                })
            },
        )
        .optional()?;
    let Some(layout) = worktree
        .map(|w| stored(tx, &w))
        .transpose()?
        .and_then(|s| s.layout)
    else {
        return Ok(None);
    };
    Ok(layout
        .find(&Binding::Terminal { terminal })
        .map(|(window, pane)| (layout, window, pane)))
}

/// Whether a pane shows `terminal`.
pub(crate) fn shows(tx: &Connection, terminal: TerminalId) -> rusqlite::Result<bool> {
    pane_of(tx, terminal).map(|p| p.is_some())
}

/// Removes the pane showing `terminal`, if one does; returns whether one
/// did.
pub(crate) fn unbind(tx: &Connection, terminal: TerminalId) -> rusqlite::Result<bool> {
    match pane_of(tx, terminal)? {
        Some((layout, window, pane)) => remove_pane(tx, &layout, window, pane).map(|()| true),
        None => Ok(false),
    }
}

/// Removes the pane showing agent session `session`, wherever it is, if
/// one does: its tab keeps its other panes, and goes if that was its last.
pub(crate) fn unbind_agent(tx: &Connection, session: SessionId) -> rusqlite::Result<()> {
    let binding = Binding::Agent { session };
    match layouts(tx)?
        .into_iter()
        .find_map(|l| l.find(&binding).map(|at| (l, at)))
    {
        Some((layout, (window, pane))) => remove_pane(tx, &layout, window, pane),
        None => Ok(()),
    }
}

/// Removes `pane` of `window` from `layout`, as stored now.
fn remove_pane(
    tx: &Connection,
    layout: &WorktreeLayout,
    window: WindowId,
    pane: PaneId,
) -> rusqlite::Result<()> {
    let target = LayoutTarget {
        worktree: layout.worktree.clone(),
        base_rev: Some(layout.rev),
    };
    let result = edit(tx, &target, |l| {
        Ok(l.close_pane(window, pane)
            .map(|_| None)
            .map_err(layout_rejection))
    })?;
    match result {
        ActResult::Done { .. } => Ok(()),
        ActResult::Rejected { reason } => Err(bad_column(format!(
            "cannot remove pane {pane} of {}: {reason:?}",
            layout.worktree.path
        ))),
    }
}

/// Shows `binding`, a resource just made in `worktree` by an action that
/// doesn't place it, in a new tab after the others, without selecting it
/// unless it is the worktree's only tab. Returns why it can't, such as
/// a layout with no room, having written nothing.
pub(crate) fn place_new(
    tx: &Connection,
    worktree: &WorktreeRef,
    binding: Binding,
) -> rusqlite::Result<Result<(), Rejection>> {
    let target = LayoutTarget {
        worktree: worktree.clone(),
        base_rev: stored(tx, worktree)?.layout.map(|l| l.rev),
    };
    let result = edit(tx, &target, |l| {
        let (window, pane) = (
            WindowId(ulid::Ulid::generate()),
            PaneId(ulid::Ulid::generate()),
        );
        Ok(l.open_window(window, pane, binding, None, false)
            .map(|()| None)
            .map_err(layout_rejection))
    })?;
    Ok(match result {
        ActResult::Done { .. } => Ok(()),
        ActResult::Rejected { reason } => Err(reason),
    })
}

/// [`place_new`] for a session, which stays usable in no pane: a layout
/// with no room leaves it there. Any other rejection is an error.
pub(crate) fn place_new_session(
    tx: &Connection,
    worktree: &WorktreeRef,
    session: SessionId,
) -> rusqlite::Result<()> {
    match place_new(tx, worktree, Binding::Agent { session })? {
        Ok(()) => Ok(()),
        Err(Rejection::LayoutLimit {}) => {
            eprintln!(
                "chasmd: no room for a tab for session {session} in {}",
                worktree.path
            );
            Ok(())
        }
        Err(reason) => Err(bad_column(format!(
            "cannot give session {session} a tab in {}: {reason:?}",
            worktree.path
        ))),
    }
}

/// Takes the pane of `session`, which moved to `worktree`, out of its tab
/// and gives it a tab of its own there. Only if it was the pane in view is
/// it selected there, and `worktree` with it.
pub(crate) fn move_session(
    tx: &Connection,
    config: &chasm_config::Config,
    worktree: &WorktreeRef,
    session: SessionId,
) -> rusqlite::Result<()> {
    let binding = Binding::Agent { session };
    let at = layouts(tx)?
        .into_iter()
        .find_map(|l| l.find(&binding).map(|at| (l, at)));
    if at.as_ref().is_some_and(|(l, _)| l.worktree == *worktree) {
        return Ok(());
    }
    let selection = selection_of(tx, &crate::profile::active(tx, config)?)?;
    let in_view = at.as_ref().is_some_and(|(layout, (window, pane))| {
        layout.active == Some(*window)
            && (layout.windows.iter()).any(|w| w.id == *window && w.selected == *pane)
            && (selection.as_ref()).is_some_and(|s| s.worktree.as_ref() == Some(&layout.worktree))
    });
    unbind_agent(tx, session)?;
    place_new_session(tx, worktree, session)?;
    if !in_view {
        return Ok(());
    }
    let Some(layout) = stored(tx, worktree)?.layout else {
        return Ok(());
    };
    let target = LayoutTarget {
        worktree: worktree.clone(),
        base_rev: Some(layout.rev),
    };
    let selected = edit(tx, &target, |l| match l.find(&binding) {
        Some((window, pane)) => Ok(l
            .select_pane(window, pane)
            .map(|()| None)
            .map_err(layout_rejection)),
        None => Ok(Ok(None)),
    })?;
    if matches!(selected, ActResult::Done { .. }) {
        select_worktree(tx, config, worktree.clone(), selection.map(|s| s.rev))?;
    }
    Ok(())
}

/// Takes the pane of `side`, a side chat of `parent`, which moved to
/// `worktree`, there beside the parent, if a pane shows it. What is
/// selected there stays selected.
pub(crate) fn move_side_chat(
    tx: &Connection,
    worktree: &WorktreeRef,
    parent: SessionId,
    side: SessionId,
) -> rusqlite::Result<()> {
    let binding = Binding::Agent { session: side };
    let shown =
        (layouts(tx)?.iter()).any(|l| l.worktree != *worktree && l.find(&binding).is_some());
    if !shown {
        return Ok(());
    }
    let Some(before) = stored(tx, worktree)?.layout else {
        return Ok(());
    };
    unbind_agent(tx, side)?;
    // Without room for it, it is in no pane, and can be reopened.
    if place_side_chat(tx, worktree, parent, side)?.is_err() {
        return Ok(());
    }
    let target = LayoutTarget {
        worktree: worktree.clone(),
        base_rev: stored(tx, worktree)?.layout.map(|l| l.rev),
    };
    edit(tx, &target, |l| {
        for window in &mut l.windows {
            if let Some(was) = before.windows.iter().find(|w| w.id == window.id) {
                window.selected = was.selected;
            }
        }
        (l.active, l.previous) = (before.active, before.previous);
        Ok(Ok(None))
    })
    .map(drop)
}

/// Shows side chat `side` of `parent` beside the parent's pane in `owner`,
/// the parent's worktree, and selects it: the first splits the parent's
/// pane right, so the parent keeps its height; a later one splits the
/// parent's newest side chat open in that tab down, so the parent keeps
/// its width; with no pane showing the parent, or no room left in its
/// tab, it opens in a new active tab. One a pane shows already is selected there. Returns where it is,
/// or why it can't be shown, having written nothing then.
pub(crate) fn place_side_chat(
    tx: &Connection,
    owner: &WorktreeRef,
    parent: SessionId,
    side: SessionId,
) -> rusqlite::Result<Result<(WindowId, PaneId), Rejection>> {
    use chasm_protocol::layout::{Axis, Side};
    let binding = Binding::Agent { session: side };
    // Newest first.
    let siblings: Vec<SessionId> = tx
        .prepare_cached(
            "SELECT session_id FROM sessions WHERE side_chat_of = ?1 AND session_id != ?2 \
             ORDER BY created_at DESC, session_id DESC",
        )?
        .query_map([parent.to_string(), side.to_string()], |r| {
            r.get::<_, String>(0)
        })?
        .filter_map(|id| id.map(|id| id.parse().ok()).transpose())
        .collect::<rusqlite::Result<_>>()?;
    let target = LayoutTarget {
        worktree: owner.clone(),
        base_rev: stored(tx, owner)?.layout.map(|l| l.rev),
    };
    let mut at = None;
    let result = edit(tx, &target, |layout| {
        let shown = match layout.find(&binding) {
            Some((window, pane)) => layout.select_pane(window, pane).map(|()| (window, pane)),
            None if placed_anywhere(tx, layout, &binding)? => {
                return Ok(Err(rejected(Rejection::AlreadyPlaced {})));
            }
            None => {
                let pane = PaneId(ulid::Ulid::generate());
                match layout.find(&Binding::Agent { session: parent }) {
                    Some((window, of_parent)) => {
                        let newest = siblings.iter().find_map(|s| {
                            layout
                                .find(&Binding::Agent { session: *s })
                                .filter(|(w, _)| *w == window)
                        });
                        let (beside, axis) = match newest {
                            Some((_, of_side)) => (of_side, Axis::TopBottom),
                            None => (of_parent, Axis::LeftRight),
                        };
                        let divider = DividerId(ulid::Ulid::generate());
                        let split = layout.split(
                            window,
                            beside,
                            pane,
                            divider,
                            binding.clone(),
                            axis,
                            Side::After,
                        );
                        match split {
                            // With no room left in the tab, a tab of its own.
                            Err(LayoutError::Limit) => {
                                let window = WindowId(ulid::Ulid::generate());
                                layout
                                    .open_window(window, pane, binding, None, true)
                                    .map(|()| (window, pane))
                            }
                            split => split
                                .and_then(|()| layout.select_pane(window, pane))
                                .map(|()| (window, pane)),
                        }
                    }
                    None => {
                        let window = WindowId(ulid::Ulid::generate());
                        layout
                            .open_window(window, pane, binding, None, true)
                            .map(|()| (window, pane))
                    }
                }
            }
        };
        Ok(match shown {
            Ok(placed) => {
                at = Some(placed);
                Ok(None)
            }
            Err(e) => Err(layout_rejection(e)),
        })
    })?;
    Ok(match result {
        ActResult::Done { .. } => Ok(at.expect("placed when done")),
        ActResult::Rejected { reason } => Err(reason),
    })
}

/// Lays out the tab of a new worktree the create `op` sets up as its
/// config's `panes` say: the agent pane is `session`, whose own lone tab
/// it replaces, the others new terminals in `cwd`, made in `tx`. Without
/// an agent pane the panes open in a tab of their own beside it. A layout
/// that can't take them is left as it was. Returns the terminals made: a
/// command waits for setup to end, a shell for the worktree's files
/// ([`terminal::release`]).
pub(crate) fn lay_out_panes(
    tx: &Connection,
    worktree: &WorktreeRef,
    session: SessionId,
    panes: &chasm_worktree::panes::PaneLayout,
    cwd: &str,
    op: &str,
    now: i64,
) -> rusqlite::Result<Vec<TerminalId>> {
    use chasm_protocol::layout::{Node, Ratio, Side};
    use chasm_worktree::panes::PaneKind;
    let target = LayoutTarget {
        worktree: worktree.clone(),
        base_rev: stored(tx, worktree)?.layout.map(|l| l.rev),
    };
    let mut made = Vec::new();
    tx.execute_batch("SAVEPOINT panes")?;
    let result = edit(tx, &target, |layout| {
        let agent = Binding::Agent { session };
        let alone = layout
            .find(&agent)
            .map(|(w, _)| w)
            .filter(|w| matches!(layout.window(*w).map(|w| &w.root), Some(Node::Leaf { .. })));
        let mut activate = false;
        if let Some(window) = alone
            && panes.agent().is_some()
        {
            activate = layout.active == Some(window);
            if let Err(e) = layout.close_window(window) {
                return Ok(Err(layout_rejection(e)));
            }
        }
        let with_agent = alone.is_some() && panes.agent().is_some();
        let window = WindowId(ulid::Ulid::generate());
        let ids: Vec<PaneId> = panes
            .panes
            .iter()
            .map(|_| PaneId(ulid::Ulid::generate()))
            .collect();
        for (i, pane) in panes.panes.iter().enumerate() {
            let command = match &pane.kind {
                PaneKind::Agent if with_agent => None,
                PaneKind::Agent | PaneKind::Shell => Some(None),
                PaneKind::Command(command) => {
                    let command = chasm_worktree::panes::interactive(command);
                    // One the Index can't carry opens as a shell.
                    Some(valid_command(&command).then(|| TerminalCommand {
                        command,
                        name: clean_name(pane.name.clone()).ok().flatten(),
                    }))
                }
            };
            let binding = match command {
                None => agent.clone(),
                Some(command) => {
                    let (terminal, ..) = terminal::create(
                        tx,
                        &worktree.project.0,
                        &worktree.path,
                        "shell",
                        cwd,
                        command.as_ref(),
                        now,
                    )?;
                    let until = match command {
                        Some(_) => terminal::Until::Setup,
                        None => terminal::Until::Files,
                    };
                    terminal::hold(tx, terminal, op, until)?;
                    made.push(terminal);
                    Binding::Terminal { terminal }
                }
            };
            let placed = match pane.split {
                None => layout.open_window(window, ids[i], binding, None, activate),
                Some(split) => {
                    let divider = DividerId(ulid::Ulid::generate());
                    let axis = if split.left_right {
                        chasm_protocol::layout::Axis::LeftRight
                    } else {
                        chasm_protocol::layout::Axis::TopBottom
                    };
                    layout
                        .split(
                            window,
                            ids[split.target],
                            ids[i],
                            divider,
                            binding,
                            axis,
                            Side::After,
                        )
                        .and_then(|()| {
                            layout.set_ratio(
                                window,
                                divider,
                                Ratio::clamped(i32::from(split.first_permille)),
                            )
                        })
                }
            };
            // The program in a pane changes; what the config calls it doesn't.
            let named = match clean_name(pane.name.clone()) {
                Ok(Some(name)) => placed.and_then(|()| layout.name_pane(ids[i], Some(name))),
                _ => placed,
            };
            if let Err(e) = named {
                return Ok(Err(layout_rejection(e)));
            }
        }
        // Selecting the pane activates its tab, which only the tab it
        // replaces being active should.
        let (active, previous) = (layout.active, layout.previous);
        let focused = layout
            .select_pane(window, ids[panes.focus])
            .and_then(|()| layout.set_zoom(window, panes.zoom));
        if !activate && active.is_some() {
            (layout.active, layout.previous) = (active, previous);
        }
        Ok(focused.map(|()| None).map_err(layout_rejection))
    });
    let result = match result {
        Ok(result) => result,
        Err(e) => {
            tx.execute_batch("ROLLBACK TO panes; RELEASE panes")?;
            return Err(e);
        }
    };
    if let ActResult::Rejected { reason } = result {
        eprintln!(
            "chasmd: the panes of {} don't fit its layout: {reason:?}",
            worktree.path
        );
        tx.execute_batch("ROLLBACK TO panes; RELEASE panes")?;
        return Ok(Vec::new());
    }
    tx.execute_batch("RELEASE panes")?;
    Ok(made)
}

/// The deepest worktree that holds `cwd`, a new session's directory, once
/// the project holding it is registered, as the Index will register it.
/// Asks git.
pub(crate) fn owner_of_new(shared: &Shared, cwd: &Path) -> Result<Option<WorktreeRef>, String> {
    let asked = Instant::now();
    let dir = shared.listing.dir(cwd);
    // Git finds `cwd` in the innermost repository holding it, so that
    // project's worktree holding it is the deepest of any project's, and
    // the listing registering it is the only one needed.
    if let Ok(dir) = &dir
        && let Some(Ok((row, worktrees))) = crate::worktree::refresh(shared, cwd)
    {
        let listed: Vec<_> = worktrees
            .into_iter()
            .map(|w| (w.project, PathBuf::from(w.path), row.kind))
            .collect();
        let cwd = dir.canonical.as_deref().unwrap_or(cwd);
        if let Some((project, path, _)) = owner(&listed, cwd)
            && let Some(path) = path.to_str()
        {
            return Ok(Some(WorktreeRef {
                project: project.clone(),
                path: path.to_owned(),
            }));
        }
    }
    // Its own project had its time already if it didn't answer.
    let limit = match asked.elapsed() < limit() {
        true => limit(),
        false => LATE_WAIT,
    };
    let owner = owner_by(shared, cwd, None, limit).map_err(|silent| silent.message)?;
    match owner {
        Some(owner) => Ok(Some(owner)),
        None => dir.map(|_| None),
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

/// Closes every remaining tab of the project's validated layouts.
pub(crate) fn close_project(tx: &Connection, project: &ProjectId) -> rusqlite::Result<ActResult> {
    for layout in layouts(tx)?
        .into_iter()
        .filter(|l| &l.worktree.project == project)
    {
        let target = LayoutTarget {
            worktree: layout.worktree,
            base_rev: Some(layout.rev),
        };
        let result = edit(tx, &target, |layout| {
            layout.windows.clear();
            layout.active = None;
            layout.previous = None;
            Ok(Ok(None))
        })?;
        if matches!(result, ActResult::Rejected { .. }) {
            return Ok(result);
        }
    }
    Ok(done(None))
}

/// A session keeps its last explicit placement even when the tab closes.
pub(crate) fn remember_origins(tx: &Connection, layout: &WorktreeLayout) -> rusqlite::Result<()> {
    for binding in layout.bindings() {
        if let Binding::Agent { session } = binding {
            tx.execute("INSERT INTO checkout_origins VALUES (?1, ?2, ?3)
                ON CONFLICT(session_id) DO UPDATE SET project_id=excluded.project_id, path=excluded.path
                WHERE project_id != excluded.project_id OR path != excluded.path",
                params![session.to_string(), layout.worktree.project.0, layout.worktree.path])?;
        }
    }
    Ok(())
}

/// Stores `layout` at its revision, with its windows if it takes `bytes`
/// in a snapshot, else emptied.
fn store(tx: &Connection, layout: &WorktreeLayout, bytes: Option<usize>) -> rusqlite::Result<()> {
    remember_origins(tx, layout)?;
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
    config: &chasm_config::Config,
    worktree: WorktreeRef,
    base_rev: Option<LayoutRev>,
) -> rusqlite::Result<ActResult> {
    // The active profile's selection, the one the app shows; a project
    // of a profile config.yaml doesn't set can't be selected.
    let owner: Option<String> = tx
        .query_row(
            "SELECT profile_id FROM projects WHERE project_id = ?1",
            [&worktree.project.0],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if owner.is_some_and(|id| !crate::ownership::known(config).contains(&id)) {
        return Ok(rejected(Rejection::NotFound {}));
    }
    let profile = crate::profile::active(tx, config)?;
    let current = selection_of(tx, &profile)?;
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
    let bytes = selection_bytes(&proposed);
    if !fits(tx, Change::Selection(&profile, bytes))? {
        return Ok(rejected(Rejection::LayoutLimit {}));
    }
    tx.execute(
        "INSERT INTO workspace_selection (profile_id, rev, project_id, worktree, bytes) \
         VALUES (?4, ?1, ?2, ?3, ?5) \
         ON CONFLICT (profile_id) DO UPDATE SET rev = excluded.rev, \
         project_id = excluded.project_id, worktree = excluded.worktree, \
         bytes = excluded.bytes",
        params![
            next as i64,
            worktree.project.0,
            worktree.path,
            profile,
            bytes as i64
        ],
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
                    "SELECT project_id, worktree, \
                     CASE WHEN one_shot THEN 'popup' ELSE kind END, current_run FROM terminals \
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
            if crate::disposition::is_archived(tx, &session.to_string())? {
                return Ok(Err(Rejection::Archived {}));
            }
            if owner != Some(worktree) {
                return Ok(Err(Rejection::NotPlaceable {}));
            }
            Ok(Ok(Placed::Agent { session: *session }))
        }
    }
}

/// The deepest of `listed` that holds `cwd`: a folder project only its
/// own folder.
fn owner<'a>(listed: &'a [Listed], cwd: &Path) -> Option<&'a Listed> {
    crate::folder::owner(listed.iter().map(|l| (l.2, l.1.as_path(), l)), cwd)
}

/// What every worktree's layout shows, its active tab and that tab's
/// selected pane, and each profile's selected worktree, each with its
/// revision: read before and after a layout action to say what it moved.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Shown {
    tabs: std::collections::BTreeMap<(String, String), ShownTab>,
    selections: std::collections::BTreeMap<String, (u64, String)>,
}

#[derive(Debug, PartialEq)]
struct ShownTab {
    rev: u64,
    /// The active tab, its selected pane and what that pane shows.
    at: Option<(WindowId, PaneId, Option<Binding>)>,
}

impl Shown {
    pub(crate) fn read(tx: &Connection) -> rusqlite::Result<Self> {
        let tabs = layouts(tx)?
            .into_iter()
            .map(|l| {
                let at = l
                    .active
                    .and_then(|id| l.window(id))
                    .map(|w| (w.id, w.selected, w.root.binding(w.selected).cloned()));
                let key = (l.worktree.project.0.clone(), l.worktree.path.clone());
                (key, ShownTab { rev: l.rev.0, at })
            })
            .collect();
        let mut stmt = tx.prepare("SELECT profile_id, rev, worktree FROM workspace_selection")?;
        let selections = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, (r.get::<_, i64>(1)? as u64, r.get(2)?)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self { tabs, selections })
    }

    /// A line for each worktree whose shown tab or pane changed from
    /// `self` to `after`, and each profile whose selected worktree did.
    pub(crate) fn moves(&self, after: &Shown) -> Vec<String> {
        let mut out = Vec::new();
        for (key, now) in &after.tabs {
            let (path, was) = (&key.1, self.tabs.get(key));
            if was.is_some_and(|w| w.at == now.at) {
                continue;
            }
            let rev = was.map_or(0, |w| w.rev);
            let from = was.map_or("none".to_owned(), |w| shown_at(&w.at));
            out.push(format!(
                "{path} rev {rev} -> {}: {from} -> {}",
                now.rev,
                shown_at(&now.at)
            ));
        }
        for (profile, (rev, worktree)) in &after.selections {
            let was = self.selections.get(profile);
            if was.is_some_and(|(_, w)| w == worktree) {
                continue;
            }
            let (from_rev, from) = was.map_or((0, "none"), |(r, w)| (*r, w.as_str()));
            out.push(format!(
                "profile {profile} selection rev {from_rev} -> {rev}: {from} -> {worktree}"
            ));
        }
        out
    }
}

fn shown_at(at: &Option<(WindowId, PaneId, Option<Binding>)>) -> String {
    match at {
        None => "no tab".to_owned(),
        Some((window, pane, binding)) => {
            let shows = match binding {
                Some(Binding::Agent { session }) => format!("session {session}"),
                Some(Binding::Terminal { terminal }) => format!("terminal {terminal}"),
                None => "nothing".to_owned(),
            };
            format!("tab {window} pane {pane} ({shows})")
        }
    }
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
        // Every session belongs to `/w`.
        decide(
            conn,
            &chasm_config::Config::default(),
            &action,
            None,
            Some(&worktree("/w")),
            None,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .unwrap()
    }

    /// Decides `action`, which creates and shows nothing.
    fn decided(conn: &Connection, action: &LayoutAction) -> ActResult {
        decide(
            conn,
            &chasm_config::Config::default(),
            action,
            None,
            None,
            None,
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .unwrap()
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
            reason(decided(&conn, &stale)),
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
            reason(decided(&conn, &ratio(2, gone))),
            Rejection::NotFound {}
        );
        assert_eq!(
            reason(decided(&conn, &ratio(1, gone))),
            Rejection::LayoutConflict {
                current: Some(LayoutRev(2))
            }
        );
        // An edit that changes nothing keeps the revision.
        let select = LayoutAction::SelectTab {
            target: target("/w", Some(2)),
            window: w,
        };
        assert!(matches!(decided(&conn, &select), ActResult::Done { .. }));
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
        assert_eq!(reason(decided(&conn, &other)), Rejection::NotFound {});
    }

    #[test]
    fn closing_ends_terminals_and_keeps_sessions() {
        use chasm_protocol::layout::{Axis, Side};
        let (_tmp, conn) = db();
        let (live, exited, other) = (
            terminal(&conn, "/w", "shell"),
            terminal(&conn, "/w", "shell"),
            terminal(&conn, "/w", "shell"),
        );
        crate::seal::record_failed(&conn, &exited.to_string(), "1", "gone", 0).unwrap();
        let session = SessionId(ulid::Ulid::generate());
        crate::command::insert_session(
            &conn,
            session,
            "default",
            "/w",
            chasm_model::Harness::Claude,
            false,
            0,
        )
        .unwrap();
        let mut effects = Vec::new();
        let act = |action: LayoutAction, effects: &mut Vec<terminal::Effect>| {
            let discarded = &mut Vec::new();
            decide(
                &conn,
                &chasm_config::Config::default(),
                &action,
                None,
                Some(&worktree("/w")),
                None,
                effects,
                discarded,
            )
            .unwrap()
        };
        let (w, p) = placed(&place(
            &conn,
            None,
            Binding::Terminal { terminal: live },
            tab(),
        ));
        let mut rev = 1;
        let mut pane = p;
        for binding in [
            Binding::Agent { session },
            Binding::Terminal { terminal: exited },
            Binding::Terminal { terminal: other },
        ] {
            let split = Placement::Split {
                window: w,
                pane,
                axis: Axis::LeftRight,
                side: Side::After,
            };
            pane = placed(&place(&conn, Some(rev), binding, split)).1;
            rev += 1;
        }
        let closed = |id: TerminalId| -> bool {
            conn.query_row(
                "SELECT closed_at IS NOT NULL FROM terminals WHERE terminal_id = ?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .unwrap()
        };
        // One pane: its terminal is closed, its sibling promoted.
        let pane_of = |id| {
            stored(&conn, &worktree("/w"))
                .unwrap()
                .layout
                .unwrap()
                .find(&Binding::Terminal { terminal: id })
                .unwrap()
                .1
        };
        let other_pane = pane_of(other);
        act(
            LayoutAction::ClosePane {
                target: target("/w", Some(rev)),
                window: w,
                pane: other_pane,
            },
            &mut effects,
        );
        assert!(closed(other));
        assert!(
            matches!(&effects[..], [terminal::Effect::Close { terminal, run }]
            if *terminal == other.to_string() && run == "1")
        );
        let layout = stored(&conn, &worktree("/w")).unwrap().layout.unwrap();
        assert_eq!(layout.window(w).unwrap().root.leaves().len(), 3);
        assert_eq!(layout.window(w).unwrap().selected, pane_of(exited));
        // The tab: every terminal is closed, only a running one ended; the
        // session stays.
        effects.clear();
        act(
            LayoutAction::CloseTab {
                target: target("/w", Some(rev + 1)),
                window: w,
            },
            &mut effects,
        );
        assert!(closed(live) && closed(exited));
        assert!(
            matches!(&effects[..], [terminal::Effect::Close { terminal, .. }]
            if *terminal == live.to_string())
        );
        assert!(layouts(&conn).unwrap().is_empty());
        let kept: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE session_id = ?1",
                [session.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, 1);
        let path: String = conn
            .query_row(
                "SELECT path FROM checkout_origins WHERE session_id=?1",
                [session.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(path, "/w");
    }

    #[test]
    fn unbinding_a_terminal_removes_its_pane() {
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
            axis: chasm_protocol::layout::Axis::TopBottom,
            side: chasm_protocol::layout::Side::Before,
        };
        placed(&place(
            &conn,
            Some(1),
            Binding::Terminal { terminal: t2 },
            split,
        ));
        assert!(unbind(&conn, t2).unwrap());
        let layout = stored(&conn, &worktree("/w")).unwrap().layout.unwrap();
        assert_eq!(layout.rev, LayoutRev(3));
        assert_eq!(
            layout.window(w).unwrap().root,
            chasm_protocol::layout::Node::leaf(p, Binding::Terminal { terminal: t1 })
        );
        // Unshown: nothing changes.
        assert!(!unbind(&conn, t2).unwrap());
        assert!(unbind(&conn, t1).unwrap());
        assert!(layouts(&conn).unwrap().is_empty());
        assert_eq!(stored(&conn, &worktree("/w")).unwrap().rev, 4);
    }

    #[test]
    fn a_session_belongs_to_its_deepest_worktree() {
        // A repository nested in another's worktree owns its own sessions.
        let listed = [
            (
                ProjectId("outer".into()),
                PathBuf::from("/r"),
                ProjectKind::Git,
            ),
            (
                ProjectId("inner".into()),
                PathBuf::from("/r/nested"),
                ProjectKind::Git,
            ),
            (
                ProjectId("home".into()),
                PathBuf::from("/"),
                ProjectKind::Home,
            ),
        ];
        assert_eq!(owner(&listed, Path::new("/r/a")), Some(&listed[0]));
        assert_eq!(owner(&listed, Path::new("/r/nested/b")), Some(&listed[1]));
        assert_eq!(owner(&listed, Path::new("/rx")), None);
        // A folder project holds only its own folder.
        assert_eq!(owner(&listed, Path::new("/")), Some(&listed[2]));
    }

    #[test]
    fn the_budget_counts_the_ui_state_and_other_layouts() {
        let (_tmp, conn) = db();
        let fits_ui = |conn: &Connection, profile, blob: &str| {
            fits(conn, Change::UiState(profile, ui_state_bytes(Some(blob))))
        };
        let big = "\"".repeat(BUDGET / 2);
        // Escaped, each quote takes two bytes.
        assert!(!fits_ui(&conn, "work", &big).unwrap());
        assert!(fits_ui(&conn, "work", &big[..BUDGET / 4]).unwrap());
        // Another profile's stored UI state counts toward the layouts' room.
        assert!(set_ui_state(&conn, "work", &big[..BUDGET / 4]).unwrap());
        assert!(!fits(&conn, Change::Layout(&worktree("/a"), BUDGET / 2 + 10)).unwrap());
        assert!(fits_ui(&conn, "work", "").unwrap());
        conn.execute("DELETE FROM ui_state", []).unwrap();
        conn.execute(
            "INSERT INTO worktree_layouts (project_id, worktree, rev, body, bytes) \
             VALUES ('p', '/a', 1, '{}', ?1)",
            [(BUDGET - 10) as i64],
        )
        .unwrap();
        assert!(!fits_ui(&conn, "personal", "0123456789").unwrap());
        assert!(fits(&conn, Change::Layout(&worktree("/a"), BUDGET)).unwrap());
        assert!(!fits(&conn, Change::Layout(&worktree("/b"), 11)).unwrap());
        let select = LayoutAction::SelectWorktree {
            worktree: worktree("/a"),
            base_rev: None,
        };
        assert_eq!(reason(decided(&conn, &select)), Rejection::LayoutLimit {});
    }
}
