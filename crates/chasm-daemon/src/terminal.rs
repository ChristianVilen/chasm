//! Terminals: the user's login shell on a PTY shim, in a worktree of a
//! registered project.
//!
//! A terminal is a row of `terminals`. Its ID is its shim session ID, so
//! its runs live beside agent runs, in `sessions/<terminal>/runs/<run>/`,
//! and recovery handles them as it does every run: it attaches to a live
//! shim as its `frames=false` controller, or records how the run ended.
//!
//! `CreateShell`, `EnsurePopup`, `ReopenTerminal` and a layout `Place` of
//! a new shell reserve a run, as the terminal's `current_run`, in the transaction that
//! stores the action's receipt ([`decide`], [`create`]). The worker that committed it then starts it ([`launch`]),
//! and nothing else ever does: a replayed action finds its receipt, and a
//! reserved run chasmd stopped before starting is one recovery finds with
//! no directory, or with a directory whose shim never recorded a child,
//! and records as a failed start. A start that fails before its shim runs,
//! for want of a shell or of the worktree's directory, is recorded the same
//! way, with an end detail saying what was missing.
//!
//! `ReopenTerminal` starts the next run of a terminal shown in a pane
//! once chasmd has recorded how its current run ended: an interactive shell
//! in the directory that run last reported. A run chasmd can't reach is not
//! ended, and an end is never undone, so the action is checked against the
//! run it names and starts at most one run after it.
//!
//! A terminal made to run a command (a layout `Place` of
//! `PlaceResource::Command`) has it as its first run's [`Program`]: one
//! `-c` argument to the user's shell, in place of an interactive login
//! shell. The run's `terminal_runs` row keeps the command for the Index;
//! no later run of the terminal runs it.
//!
//! A worktree has at most one open popup, and so has each profile: its
//! global popup, which `EnsureGlobalPopup` names. That one is in no
//! worktree: it starts in the home directory and runs with its profile's
//! accounts, where a worktree's terminals run with their project's.
//! `EnsurePopup` names a worktree's popup while its
//! current run hasn't ended, and starts its next run once it has; actions
//! are decided one at a time, so concurrent ones get the same terminal.
//! A run whose shim recorded its exit has ended, though chasmd may not have
//! heard yet: a viewer can see the exit first, and asks for the next run
//! because of it ([`prepare_popup`]). A popup whose run chasmd can't attach
//! to, and has stopped trying to, is closed, and a new popup takes its
//! place; one recovery still retries is named, as it may yet attach.
//! `CloseTerminal`, and closing the pane or tab that shows a terminal,
//! close it for good ([`mark_closed`]) and hang up its current run through
//! chasmd's controller connection, killing it if it is still running after
//! [`CLOSE_GRACE`]. A run not attached yet is hung up once it is
//! ([`attached`]). `CloseTerminal` also removes the terminal's pane.
//!
//! A run that exits by itself closes its terminal the same way, and
//! removes its pane, and its tab with its last pane, as closing the pane
//! would, as chasmd records the exit ([`record_end`]): as it happens, or
//! on its next start. The terminal stays, showing how its run
//! ended, if that run failed as it started ([`closes_on`]), was lost or
//! never started, if the terminal was made to remain
//! ([`PlaceResource::Command`](chasm_protocol::layout::PlaceResource)'s
//! `remain_on_exit`) or if the config's `terminal.remain_on_exit` says
//! so. A command popup's terminal stays until its result is read.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};
use std::{fs, thread};

use chasm_model::{RunSeq, TerminalId};
use chasm_protocol::layout::Binding;
use chasm_protocol::{ActResult, Action, Created, Rejection, TerminalCommand, WorktreeRef};
use chasm_run::run_dir;
use chasm_run::session_dir::{self, EXIT, ExitInfo, INTENT, Intent};
use chasm_shim_protocol::ShimKind;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::asks::LIMIT;
use crate::command::rejected;
use crate::ctl::{RunState, RunStatus};
use crate::launch;
use crate::listing::Unlisted;
use crate::publish::global::GlobalMsg;
use crate::recovery;
use crate::seal;
use crate::{Shared, now_ms};

/// The shell when the config names none and the user has no login shell.
const FALLBACK_SHELL: &str = "/bin/zsh";
/// `(cols, rows)` until a viewer resizes the terminal, unless the action
/// that started it gave one.
const SIZE: (u16, u16) = (80, 24);
/// How long a closed terminal's shell has to exit after its hangup.
pub const CLOSE_GRACE: Duration = Duration::from_secs(3);

/// The `kind` of a terminal that runs one command for a popup.
const COMMAND_POPUP: &str = "command-popup";
/// How long a run lasts at least, unless it failed as it started.
pub const QUICK_EXIT: Duration = Duration::from_secs(1);

/// What a terminal's run runs.
pub(crate) enum Program {
    /// The user's login shell, interactive.
    Shell,
    /// One command, a single `-c` argument to the user's shell; the run
    /// ends when it does.
    Command(String),
}

/// What an action leaves to do once its decision is committed.
pub(crate) enum Effect {
    /// Start the reserved run.
    Launch {
        terminal: String,
        run: RunSeq,
        cwd: PathBuf,
        program: Program,
        /// Added to the run's environment.
        env: Vec<(String, String)>,
        /// `(cols, rows)` the program starts at; [`SIZE`] if none.
        size: Option<(u16, u16)>,
        /// Whether it gets a file for its result ([`make_output`]).
        output: bool,
    },
    /// Nothing: the run starts once its worktree has its files, or its
    /// setup ends ([`release`]).
    Wait,
    /// End the run of a closed terminal.
    Close { terminal: String, run: String },
    /// Remove what the ended run of a closed terminal left for a client.
    Closed { terminal: String, run: String },
}

/// Which popup shell an action names.
#[derive(Clone, Copy)]
pub(crate) enum PopupOf<'a> {
    /// The popup of the worktree at `path` in `project`.
    Worktree { project: &'a str, path: &'a str },
    /// The global popup of `profile`.
    Global { profile: &'a str },
}

/// What an `EnsureGlobalPopup` found before its transaction: the profile
/// whose popup it names, the home directory a new run starts in, and its
/// popup's current run.
pub(crate) struct GlobalPopup {
    pub profile: String,
    pub home: String,
    pub run: Option<PopupRun>,
}

/// What `EnsurePopup` or `EnsureGlobalPopup` found, before its
/// transaction, about the current run of the open popup that the database
/// doesn't say yet.
pub(crate) enum PopupRun {
    /// Its shim recorded how the child exited.
    Exited {
        terminal: String,
        run: String,
        end: seal::End,
        spool_broken_at: Option<u64>,
    },
    /// chasmd can't attach to its shim, and has stopped trying.
    Blocked { terminal: String, run: String },
}

/// Resolves the profile an `EnsureGlobalPopup` names, the active one if
/// none, and looks at its popup as [`prepare_popup`] does. `None` for a
/// profile the config doesn't have.
pub(crate) fn prepare_global(
    shared: &Shared,
    profile: Option<&str>,
) -> Result<Option<GlobalPopup>, String> {
    let config = shared.settings.config();
    let profile = match profile {
        Some(p) if !crate::ownership::known(&config).contains(p) => return Ok(None),
        Some(p) => p.to_owned(),
        None => shared
            .with_db(|db| crate::profile::active(db, &config))
            .map_err(|e| format!("cannot read the active profile: {e}"))?,
    };
    let home = crate::folder::home()
        .and_then(|h| h.to_str().map(str::to_owned))
        .ok_or("cannot find the home directory")?;
    let run = prepare_popup(shared, PopupOf::Global { profile: &profile })?;
    Ok(Some(GlobalPopup { profile, home, run }))
}

/// Looks at the current run of the open popup `of`, if it hasn't ended as
/// far as the database says, in its run directory and in chasmd's state.
pub(crate) fn prepare_popup(shared: &Shared, of: PopupOf) -> Result<Option<PopupRun>, String> {
    let open = shared
        .with_db(|db| {
            let open = open_popup(db, of)?;
            match open {
                Some((terminal, run)) if seal::ended(db, &terminal, &run)?.is_none() => {
                    Ok(Some((terminal, run)))
                }
                _ => Ok::<_, rusqlite::Error>(None),
            }
        })
        .map_err(|e| e.to_string())?;
    let Some((terminal, run)) = open else {
        return Ok(None);
    };
    let dir = run_dir(&shared.paths, &terminal, &run);
    // An unreadable record is left to recovery, which reports it.
    if let Ok(Some(exit)) = session_dir::read_json::<ExitInfo>(&dir, EXIT) {
        // EnsurePopup can seal this run before recovery hears the exit.
        session_dir::remove_pastes(&dir);
        let spool_broken_at = exit
            .spool_broken_at
            .or_else(|| recovery::read_spool_broken(&dir).ok().flatten());
        return Ok(Some(PopupRun::Exited {
            terminal,
            run,
            end: seal::End::Exited {
                status: exit.status,
                signal: exit.signal,
            },
            spool_broken_at,
        }));
    }
    // A run recovery still tries to attach may yet be reachable: it is
    // only replaced once recovery has given up on it.
    let key = (terminal, run);
    let blocked = (shared.state().runs.get(&key))
        .is_some_and(|s| s.state == RunState::Blocked && !s.retrying);
    let (terminal, run) = key;
    Ok(blocked.then_some(PopupRun::Blocked { terminal, run }))
}

/// The open popup `of` and its current run.
fn open_popup(db: &Connection, of: PopupOf) -> rusqlite::Result<Option<(String, String)>> {
    let row = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?));
    match of {
        PopupOf::Worktree { project, path } => db.query_row(
            "SELECT terminal_id, current_run FROM terminals \
             WHERE project_id = ?1 AND worktree = ?2 AND kind = 'popup' \
             AND profile IS NULL AND closed_at IS NULL",
            [project, path],
            row,
        ),
        PopupOf::Global { profile } => db.query_row(
            "SELECT terminal_id, current_run FROM terminals \
             WHERE profile = ?1 AND kind = 'popup' AND closed_at IS NULL",
            [profile],
            row,
        ),
    }
    .optional()
}

/// The worktree an action names, looked up before its transaction, since
/// that asks git.
pub(crate) enum Target {
    /// Its path as git lists it, which the terminal keeps.
    Worktree(String),
    /// No registered project has it.
    Unknown,
}

/// How long a project's list of worktrees answers for a worktree that is
/// on it. Asking git takes tens of milliseconds, which a terminal or popup
/// waits for before anything starts.
const LISTING_TTL: Duration = Duration::from_secs(60);

/// The paths of the worktrees git last listed for a project, and when.
type Listing = (Instant, Vec<PathBuf>);

/// Each project's last [`Listing`].
fn listings() -> &'static Mutex<HashMap<String, Listing>> {
    static LISTINGS: OnceLock<Mutex<HashMap<String, Listing>>> = OnceLock::new();
    LISTINGS.get_or_init(Mutex::default)
}

/// The listed path that `wanted` is, itself or through a link, `canonical`
/// being it with those resolved.
fn listed_as<'a>(
    paths: &'a [PathBuf],
    wanted: &Path,
    canonical: Option<&PathBuf>,
) -> Option<&'a PathBuf> {
    paths
        .iter()
        .find(|p| p.as_path() == wanted || canonical == Some(*p))
}

/// Finds `worktree` among the worktrees git lists for its project. A
/// worktree git still lists whose directory is gone is found: starting a
/// shell in it is a failed start, not an unknown target. Fails if git
/// can't be asked, which may pass.
///
/// A worktree that a listing of the last [`LISTING_TTL`] had, and whose
/// directory is still there, is found without asking again. Anything else
/// is looked for in a new listing, so a worktree git doesn't list is never
/// found through an old one.
pub(crate) fn resolve(shared: &Shared, worktree: &WorktreeRef) -> Result<Target, String> {
    let project: Option<(String, Option<String>)> = shared
        .db()
        .query_row(
            "SELECT root, common_git_dir FROM projects WHERE project_id = ?1",
            [&worktree.project.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((root, git_dir)) = project else {
        return Ok(Target::Unknown);
    };
    let wanted = Path::new(&worktree.path);
    let until = Instant::now() + LIMIT;
    let dir = (shared.listing.looked(shared.listing.look(wanted, until))).ok_or_else(|| {
        format!(
            "cannot reach project {root}: {}",
            crate::listing::silent(wanted)
        )
    })?;
    let canonical = dir.canonical.as_ref();
    let fresh = listings()
        .lock()
        .ok()
        .and_then(|l| l.get(&worktree.project.0).cloned())
        .filter(|(at, _)| at.elapsed() < LISTING_TTL);
    if let Some((_, paths)) = fresh
        && let Some(path) = listed_as(&paths, wanted, canonical).filter(|_| dir.is_dir)
        && let Some(path) = path.to_str()
    {
        return Ok(Target::Worktree(path.to_owned()));
    }
    // A folder project's one worktree is its folder.
    let Some(git_dir) = git_dir else {
        let same = wanted == Path::new(&root) || canonical.is_some_and(|w| w == Path::new(&root));
        return Ok(if same {
            Target::Worktree(root)
        } else {
            Target::Unknown
        });
    };
    let project = chasm_catalog::Project {
        git_dir: git_dir.into(),
        root: root.into(),
    };
    let tools = crate::worktree::tools(shared)?;
    let listed = (shared.listing)
        .worktrees(&tools, std::slice::from_ref(&project), until)
        .remove(0)
        .map_err(Unlisted::message)?;
    let paths: Vec<PathBuf> = listed
        .into_iter()
        .filter(|w| !w.bare)
        .map(|w| w.path)
        .collect();
    let found = listed_as(&paths, wanted, canonical).cloned();
    if let Ok(mut listings) = listings().lock() {
        listings.insert(worktree.project.0.clone(), (Instant::now(), paths));
    }
    Ok(found
        .and_then(|p| p.into_os_string().into_string().ok())
        .map_or(Target::Unknown, Target::Worktree))
}

fn created(terminal: &str) -> rusqlite::Result<ActResult> {
    let terminal = parse_terminal(terminal)?;
    Ok(ActResult::Done {
        created: Some(Created::Terminal { terminal }),
        draft_rev: None,
    })
}

/// Decides a terminal action in the transaction that stores its receipt.
pub(crate) fn decide(
    tx: &Connection,
    action: &Action,
    target: Option<&Target>,
    reopen: Option<Reopen>,
    popup: Option<PopupRun>,
    global: Option<GlobalPopup>,
    effects: &mut Vec<Effect>,
) -> rusqlite::Result<ActResult> {
    let now = now_ms();
    let worktree = |w: &WorktreeRef| match target {
        Some(Target::Worktree(path)) => Some((w.project.0.clone(), path.clone())),
        _ => None,
    };
    match action {
        Action::CreateShell { worktree: w } => {
            let Some((project, path)) = worktree(w) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let (terminal, _, effect) = create(tx, &project, &path, "shell", &path, None, now)?;
            effects.push(effect);
            let worktree = WorktreeRef {
                project: chasm_protocol::ProjectId(project),
                path,
            };
            // A shell is only ever seen in a pane: one with no room for it
            // isn't made.
            if let Err(reason) =
                crate::layout::place_new(tx, &worktree, Binding::Terminal { terminal })?
            {
                return Ok(rejected(reason));
            }
            created(&terminal.to_string())
        }
        Action::EnsurePopup { worktree: w } => {
            let Some((project, path)) = worktree(w) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let of = PopupOf::Worktree {
                project: &project,
                path: &path,
            };
            ensure_popup(tx, of, &path, popup, now, effects)
        }
        Action::EnsureGlobalPopup { .. } => {
            let Some(global) = global else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let of = PopupOf::Global {
                profile: &global.profile,
            };
            ensure_popup(tx, of, &global.home, global.run, now, effects)
        }
        Action::RunPopup {
            worktree: w,
            command,
            cwd,
            env,
            size,
        } => {
            let Some((project, path)) = worktree(w) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let cwd = match crate::folder::home() {
                Some(home) => chasm_config::expand_home(cwd, &home),
                None => cwd.into(),
            };
            let cwd = &*cwd.to_string_lossy();
            if command.trim().is_empty() || !valid_cwd(cwd) || !valid_env(env) {
                return Ok(rejected(Rejection::NotPlaceable {}));
            }
            let run = TerminalCommand {
                command: command.clone(),
                name: None,
            };
            let (terminal, _, mut effect) =
                create(tx, &project, &path, COMMAND_POPUP, cwd, Some(&run), now)?;
            if let Effect::Launch {
                env: e,
                size: s,
                output,
                ..
            } = &mut effect
            {
                e.clone_from(env);
                *s = *size;
                *output = true;
            }
            effects.push(effect);
            created(&terminal.to_string())
        }
        Action::ReopenTerminal {
            terminal,
            expected_run,
            ..
        } => {
            let id = terminal.to_string();
            let current: Option<String> = tx
                .query_row(
                    "SELECT current_run FROM terminals \
                     WHERE terminal_id = ?1 AND closed_at IS NULL",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(current) = current else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            if !crate::layout::shows(tx, *terminal)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            let run = parse_run(&current)?;
            if run != *expected_run {
                return Ok(rejected(Rejection::StaleRun { current: run }));
            }
            // An end is never undone: the run ended if it had when the
            // directory was looked up.
            match reopen.expect("prepared before deciding") {
                Reopen::NotEnded => Ok(rejected(Rejection::RunNotEnded {})),
                Reopen::Gone { path, worktree } => {
                    Ok(rejected(Rejection::CwdGone { path, worktree }))
                }
                Reopen::In(cwd) => {
                    advance(tx, &id, run, &cwd, effects)?;
                    created(&id)
                }
            }
        }
        Action::StartTerminal { terminal } => {
            let id = terminal.to_string();
            let placed: Option<bool> = tx
                .query_row(
                    "SELECT COALESCE(o.placed, 0) FROM held_terminals h \
                     LEFT JOIN worktree_ops o USING (op_id) \
                     WHERE h.terminal_id = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?;
            match placed {
                None => return Ok(rejected(Rejection::AlreadyResolved {})),
                Some(true) => return Ok(rejected(Rejection::WorktreeBusy {})),
                Some(false) => effects.extend(let_go(tx, &id)?),
            }
            Ok(ActResult::Done {
                created: None,
                draft_rev: None,
            })
        }
        Action::CloseTerminal { terminal } => {
            if !mark_closed(tx, *terminal, now, effects)? {
                return Ok(rejected(Rejection::NotFound {}));
            }
            crate::layout::unbind(tx, *terminal)?;
            Ok(ActResult::Done {
                created: None,
                draft_rev: None,
            })
        }
        _ => unreachable!("not a terminal action"),
    }
}

/// Names popup `of`, starting it in `cwd` if it isn't open, or its next
/// run there if its current one has ended. `popup` is what was found
/// about its current run before the transaction.
fn ensure_popup(
    tx: &Connection,
    of: PopupOf,
    cwd: &str,
    popup: Option<PopupRun>,
    now: i64,
    effects: &mut Vec<Effect>,
) -> rusqlite::Result<ActResult> {
    let new = |effects: &mut Vec<Effect>| {
        let (project, worktree, profile) = match of {
            PopupOf::Worktree { project, path } => (project, path, None),
            PopupOf::Global { profile } => ("", cwd, Some(profile)),
        };
        let (terminal, _, effect) =
            create_in(tx, project, worktree, "popup", cwd, None, profile, now)?;
        effects.push(effect);
        created(&terminal.to_string())
    };
    let Some((terminal, run)) = open_popup(tx, of)? else {
        return new(effects);
    };
    if seal::ended(tx, &terminal, &run)?.is_none() {
        // What was found before the transaction, if it is still about the
        // popup's current run.
        match popup {
            Some(PopupRun::Exited {
                terminal: t,
                run: r,
                end,
                spool_broken_at,
            }) if (&t, &r) == (&terminal, &run) => {
                seal::record_end(tx, &terminal, &run, end, spool_broken_at, now)?;
            }
            Some(PopupRun::Blocked {
                terminal: t,
                run: r,
            }) if (&t, &r) == (&terminal, &run) => {
                mark_closed(tx, parse_terminal(&terminal)?, now, effects)?;
                return new(effects);
            }
            _ => return created(&terminal),
        }
    }
    advance(tx, &terminal, parse_run(&run)?, cwd, effects)?;
    created(&terminal)
}

/// Closes `terminal` for good, if it is open, and leaves the effect that
/// ends its current run if that hasn't ended. Returns whether the terminal
/// exists.
pub(crate) fn mark_closed(
    tx: &Connection,
    terminal: TerminalId,
    now: i64,
    effects: &mut Vec<Effect>,
) -> rusqlite::Result<bool> {
    let terminal = terminal.to_string();
    let row: Option<(String, Option<i64>, bool)> = tx
        .query_row(
            "SELECT current_run, closed_at, one_shot FROM terminals WHERE terminal_id = ?1",
            [&terminal],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((run, closed, one_shot)) = row else {
        return Ok(false);
    };
    if closed.is_none() {
        tx.execute(
            "UPDATE terminals SET closed_at = ?2 WHERE terminal_id = ?1",
            params![terminal, now],
        )?;
        let waited = tx.execute(
            "DELETE FROM held_terminals WHERE terminal_id = ?1",
            [&terminal],
        )?;
        if waited > 0 {
            // Its run never starts.
            let why = "closed before it started";
            seal::record_failed(tx, &terminal, &run, why, now)?;
        } else if seal::ended(tx, &terminal, &run)?.is_none() {
            effects.push(Effect::Close { terminal, run });
        } else if one_shot {
            effects.push(Effect::Closed { terminal, run });
        }
    }
    Ok(true)
}

/// Keeps `terminal`'s pane once its run exits by itself, showing how it
/// ended.
pub(crate) fn remain_on_exit(tx: &Connection, terminal: TerminalId) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE terminals SET remain_on_exit = 1 WHERE terminal_id = ?1",
        [terminal.to_string()],
    )
    .map(drop)
}

/// Whether a run that ended as `end`, the shim's record `exit` of its exit
/// saying how, ended by itself as expected, so its terminal closes. A run
/// that was lost, or never started, didn't. One that exited within
/// [`QUICK_EXIT`] with nobody having typed into it failed as it started if
/// it is an `interactive` shell, which runs until the user ends it, or if
/// it exited with a failure.
fn closes_on(end: seal::End, interactive: bool, exit: Option<&ExitInfo>) -> bool {
    let seal::End::Exited { status, signal } = end else {
        return false;
    };
    let quick = exit.is_some_and(|e| {
        !e.typed
            && e.ran_ms
                .is_some_and(|ms| u128::from(ms) < QUICK_EXIT.as_millis())
    });
    let failed = status != Some(0) || signal.is_some();
    !(quick && (interactive || failed))
}

/// Records that run `run` of `session` ended as `end`, as
/// [`seal::record_end`] does. If it is a terminal's current run, the same
/// transaction closes the terminal and removes its pane, as closing the
/// pane would, when the run ended by itself (see [`closes_on`], with the
/// shim's record `exit`) and nothing keeps it; what that changed is
/// published before the run's state can be, so the terminal goes without
/// showing the end.
pub(crate) fn record_end(
    shared: &Shared,
    session: &str,
    run: &str,
    end: seal::End,
    spool_broken_at: Option<u64>,
    exit: Option<&ExitInfo>,
) -> rusqlite::Result<()> {
    // Recovery can also find a run whose shim died without cleaning up.
    session_dir::remove_pastes(&run_dir(&shared.paths, session, run));
    let remain = shared.settings.config().terminal.remain_on_exit;
    let closed = {
        let mut db = shared.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        seal::record_end(&tx, session, run, end, spool_broken_at, now_ms())?;
        let row: Option<(bool, bool, bool)> = tx
            .query_row(
                "SELECT t.one_shot, t.remain_on_exit, r.command IS NULL FROM terminals t \
                 LEFT JOIN terminal_runs r \
                 ON r.terminal_id = t.terminal_id AND r.run_id = t.current_run \
                 WHERE t.terminal_id = ?1 AND t.current_run = ?2 AND t.closed_at IS NULL",
                [session, run],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let closed = match row {
            Some((false, false, interactive)) if !remain && closes_on(end, interactive, exit) => {
                let id = parse_terminal(session)?;
                // With its end recorded, closing it leaves no run to end.
                mark_closed(&tx, id, now_ms(), &mut Vec::new())?;
                Some((id, crate::layout::unbind(&tx, id)?))
            }
            _ => None,
        };
        tx.commit()?;
        closed
    };
    if let Some((id, unbound)) = closed {
        if unbound {
            shared.publish(GlobalMsg::Workspace);
        }
        shared.publish(GlobalMsg::Terminal(id));
    }
    Ok(())
}

/// A new terminal of `kind` in `worktree` of `project`, with run 1
/// reserved to start in `cwd`, running `command` if there is one, else an
/// interactive shell, and the effect that starts it.
pub(crate) fn create(
    tx: &Connection,
    project: &str,
    worktree: &str,
    kind: &str,
    cwd: &str,
    command: Option<&TerminalCommand>,
    now: i64,
) -> rusqlite::Result<(TerminalId, RunSeq, Effect)> {
    create_in(tx, project, worktree, kind, cwd, command, None, now)
}

/// [`create`], of `profile` if it is a global popup.
#[allow(clippy::too_many_arguments)]
fn create_in(
    tx: &Connection,
    project: &str,
    worktree: &str,
    kind: &str,
    cwd: &str,
    command: Option<&TerminalCommand>,
    profile: Option<&str>,
    now: i64,
) -> rusqlite::Result<(TerminalId, RunSeq, Effect)> {
    let terminal = TerminalId(ulid::Ulid::generate());
    let id = terminal.to_string();
    let run = RunSeq(1);
    let (kind, one_shot) = match kind {
        COMMAND_POPUP => ("shell", true),
        kind => (kind, false),
    };
    tx.execute(
        "INSERT INTO terminals (terminal_id, project_id, worktree, kind, current_run, \
         created_at, one_shot, profile) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            id,
            project,
            worktree,
            kind,
            run.to_string(),
            now,
            one_shot,
            profile
        ],
    )?;
    reserve(tx, &id, run, cwd, command)?;
    let effect = Effect::Launch {
        terminal: id,
        run,
        cwd: cwd.into(),
        program: command.map_or(Program::Shell, |c| Program::Command(c.command.clone())),
        env: Vec::new(),
        size: None,
        output: false,
    };
    // A shell in a worktree without its files yet starts once it has them.
    // A popup is asked for to be used now.
    if kind == "shell" && !one_shot {
        let placed: Option<String> = tx
            .query_row(
                "SELECT op_id FROM worktree_ops WHERE placed AND path = ?1",
                [worktree],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(op) = placed {
            hold(tx, terminal, &op, Until::Files)?;
            return Ok((terminal, run, Effect::Wait));
        }
    }
    Ok((terminal, run, effect))
}

/// What a terminal made while its worktree is set up waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Until {
    /// The worktree has its files.
    Files,
    /// Setup ended.
    Setup,
}

/// Keeps `terminal`, just made, from starting `until` the create `op`
/// comes that far.
pub(crate) fn hold(
    tx: &Connection,
    terminal: TerminalId,
    op: &str,
    until: Until,
) -> rusqlite::Result<()> {
    let until = match until {
        Until::Files => "files",
        Until::Setup => "setup",
    };
    tx.execute(
        "INSERT INTO held_terminals (terminal_id, op_id, until) VALUES (?1, ?2, ?3) \
         ON CONFLICT (terminal_id) DO UPDATE SET until = excluded.until",
        params![terminal.to_string(), op, until],
    )
    .map(drop)
}

/// Lets the terminals go that waited for the create `op` to come as far as
/// `until`: the effects that start them.
pub(crate) fn release(tx: &Connection, op: &str, until: Until) -> rusqlite::Result<Vec<Effect>> {
    let ids: Vec<String> = tx
        .prepare(
            "SELECT terminal_id FROM held_terminals \
             WHERE op_id = ?1 AND (?2 OR until = 'files') ORDER BY rowid",
        )?
        .query_map(params![op, until == Until::Setup], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut effects = Vec::new();
    for id in ids {
        effects.extend(let_go(tx, &id)?);
    }
    Ok(effects)
}

/// Lets `terminal` go, if it waits for its worktree's setup: the effect
/// that starts the run it was made with.
fn let_go(tx: &Connection, terminal: &str) -> rusqlite::Result<Option<Effect>> {
    if tx.execute(
        "DELETE FROM held_terminals WHERE terminal_id = ?1",
        [terminal],
    )? == 0
    {
        return Ok(None);
    }
    let row: Option<(String, String, Option<String>)> = tx
        .query_row(
            "SELECT t.current_run, r.launch_cwd, r.command FROM terminals t \
             JOIN terminal_runs r ON r.terminal_id = t.terminal_id AND r.run_id = t.current_run \
             WHERE t.terminal_id = ?1 AND t.closed_at IS NULL",
            [terminal],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    row.map(|(run, cwd, command)| {
        Ok(Effect::Launch {
            terminal: terminal.to_owned(),
            run: parse_run(&run)?,
            cwd: cwd.into(),
            program: command.map_or(Program::Shell, Program::Command),
            env: Vec::new(),
            size: None,
            output: false,
        })
    })
    .transpose()
}

/// A terminal ID as stored.
fn parse_terminal(terminal: &str) -> rusqlite::Result<TerminalId> {
    terminal.parse().map_err(|e| {
        rusqlite::Error::InvalidColumnType(
            0,
            format!("terminal_id {terminal:?}: {e}"),
            rusqlite::types::Type::Text,
        )
    })
}

/// A run ID as stored.
pub(crate) fn parse_run(run: &str) -> rusqlite::Result<RunSeq> {
    crate::source::parse_run(run).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(
            0,
            format!("current_run {run:?}"),
            rusqlite::types::Type::Text,
        )
    })
}

/// Makes the run after `run` the current run of `terminal`, an interactive
/// shell reserved to start in `cwd`, and leaves the effect that starts it.
/// A command the terminal ran is never run again.
fn advance(
    tx: &Connection,
    terminal: &str,
    run: RunSeq,
    cwd: &str,
    effects: &mut Vec<Effect>,
) -> rusqlite::Result<()> {
    let next = run.0.checked_add(1).map(RunSeq).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(
            0,
            format!("current_run {run}"),
            rusqlite::types::Type::Text,
        )
    })?;
    tx.execute(
        "UPDATE terminals SET current_run = ?2 WHERE terminal_id = ?1",
        params![terminal, next.to_string()],
    )?;
    reserve(tx, terminal, next, cwd, None)?;
    effects.push(Effect::Launch {
        terminal: terminal.to_owned(),
        run: next,
        cwd: cwd.into(),
        program: Program::Shell,
        env: Vec::new(),
        size: None,
        output: false,
    });
    Ok(())
}

/// Records reserved run `run` of `terminal`, which starts in `cwd` and
/// runs `command`, if it has one.
fn reserve(
    tx: &Connection,
    terminal: &str,
    run: RunSeq,
    cwd: &str,
    command: Option<&TerminalCommand>,
) -> rusqlite::Result<()> {
    // Nothing starts in a worktree being removed, whatever asked, nor
    // through a link into one: a shell reports the path it was given.
    let real = chasm_core::os::canonicalize(cwd).unwrap_or_else(|_| cwd.into());
    if crate::removal::fenced(tx, &real)? {
        return Err(rusqlite::Error::InvalidParameterName(format!(
            "{cwd} is being removed"
        )));
    }
    tx.execute(
        "INSERT INTO terminal_runs (terminal_id, run_id, launch_cwd, command, command_name) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            terminal,
            run.to_string(),
            cwd,
            command.map(|c| &c.command),
            command.and_then(|c| c.name.as_ref()),
        ],
    )
    .map(drop)
}

/// Whether `env` may be added to a command's environment: names that
/// start with `CHASM_`, and nothing holding a NUL.
pub(crate) fn valid_env(env: &[(String, String)]) -> bool {
    env.iter()
        .all(|(k, v)| k.starts_with("CHASM_") && !k.contains(['=', '\0']) && !v.contains('\0'))
}

/// Whether `cwd`, as a shell reported it, can be a directory of this host
/// to start a shell in: an absolute path without a NUL. The shim passes on
/// only directories of this host.
pub fn valid_cwd(cwd: &str) -> bool {
    Path::new(cwd).is_absolute() && !cwd.contains('\0')
}

/// Records when `run` of open terminal `terminal` last showed activity.
pub(crate) fn record_activity(
    db: &Connection,
    terminal: &str,
    run: &str,
    at_ms: i64,
) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE terminal_runs SET last_activity_at = ?3 \
         WHERE terminal_id = ?1 AND run_id = ?2 AND last_activity_at IS NOT ?3 \
         AND EXISTS (SELECT 1 FROM terminals \
                     WHERE terminal_id = ?1 AND closed_at IS NULL)",
        params![terminal, run, at_ms],
    )
    .map(drop)
}

/// Records `cwd` as the directory run `run` of open `terminal` last
/// reported. Returns whether it changed what was recorded; a run with no
/// `terminal_runs` row, or of a closed terminal, records nothing.
pub(crate) fn record_cwd(
    db: &Connection,
    terminal: &str,
    run: &str,
    cwd: &str,
) -> rusqlite::Result<bool> {
    db.execute(
        "UPDATE terminal_runs SET reported_cwd = ?3 \
         WHERE terminal_id = ?1 AND run_id = ?2 AND reported_cwd IS NOT ?3 \
         AND EXISTS (SELECT 1 FROM terminals \
                     WHERE terminal_id = ?1 AND closed_at IS NULL)",
        params![terminal, run, cwd],
    )
    .map(|n| n > 0)
}

/// Where a run after a terminal's run `run` would start, as recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReopenCwd {
    /// The directory `run` last reported, else the one it started in;
    /// either may be gone.
    pub path: String,
    /// The terminal's worktree, to start in if `path` is gone.
    pub worktree: String,
}

/// Where a run after run `run` of `terminal` would start; `None` if
/// chasmd reserved no such run.
pub fn reopen_cwd(
    db: &Connection,
    terminal: TerminalId,
    run: RunSeq,
) -> rusqlite::Result<Option<ReopenCwd>> {
    db.query_row(
        "SELECT COALESCE(r.reported_cwd, r.launch_cwd), t.worktree \
         FROM terminal_runs r JOIN terminals t USING (terminal_id) \
         WHERE r.terminal_id = ?1 AND r.run_id = ?2",
        params![terminal.to_string(), run.to_string()],
        |r| {
            Ok(ReopenCwd {
                path: r.get(0)?,
                worktree: r.get(1)?,
            })
        },
    )
    .optional()
}

/// Where a `ReopenTerminal` starts its run, looked up before its
/// transaction, since that touches the file system.
pub(crate) enum Reopen {
    /// The terminal's current run wasn't `expected_run`, ended, of a
    /// terminal a pane shows, when looked up: there was nothing to look up.
    NotEnded,
    In(String),
    /// The directory to start in, `path`, is gone.
    Gone {
        path: String,
        worktree: String,
    },
}

/// Looks up where `ReopenTerminal` would start run `expected_run + 1` of
/// `terminal`: the directory `expected_run` last reported, recorded first
/// if it isn't yet, else the one it started in, else, if
/// `fallback_to_worktree` and that is gone, the terminal's worktree.
pub(crate) fn prepare_reopen(
    shared: &Shared,
    terminal: TerminalId,
    expected_run: RunSeq,
    fallback_to_worktree: bool,
) -> Result<Reopen, String> {
    let (id, run) = (terminal.to_string(), expected_run.to_string());
    let ended = shared
        .with_db(|db| {
            let current: Option<String> = db
                .query_row(
                    "SELECT current_run FROM terminals \
                     WHERE terminal_id = ?1 AND closed_at IS NULL",
                    [&id],
                    |r| r.get(0),
                )
                .optional()?;
            Ok::<_, rusqlite::Error>(
                current.as_deref() == Some(&run)
                    && seal::ended(db, &id, &run)?.is_some()
                    && crate::layout::shows(db, terminal)?,
            )
        })
        .map_err(|e| e.to_string())?;
    if !ended {
        return Ok(Reopen::NotEnded);
    }
    // A directory the run reported just before it ended may wait out the
    // global actor's write interval. Its end was seen first, so the run
    // reports nothing after this.
    let (done, recorded) = mpsc::channel();
    shared.publish(GlobalMsg::RecordCwd {
        terminal,
        run: expected_run,
        done,
    });
    match recorded.recv() {
        Ok(true) => {}
        Ok(false) => return Err(format!("cannot record the directory of terminal {id}")),
        Err(_) => return Err("chasmd's publisher stopped".to_owned()),
    }
    let Some(cwd) = shared
        .with_db(|db| reopen_cwd(db, terminal, expected_run))
        .map_err(|e| e.to_string())?
    else {
        return Err(format!("terminal {id} has no run {run}"));
    };
    let path = if is_dir(&cwd.path)? {
        cwd.path
    } else if fallback_to_worktree && is_dir(&cwd.worktree)? {
        cwd.worktree
    } else {
        let path = if fallback_to_worktree {
            cwd.worktree.clone()
        } else {
            cwd.path
        };
        return Ok(Reopen::Gone {
            path,
            worktree: cwd.worktree,
        });
    };
    Ok(Reopen::In(path))
}

/// Whether `path` is a directory; `false` if it, or a directory above it,
/// is missing or not a directory, and an error if it can't be told.
fn is_dir(path: &str) -> Result<bool, String> {
    match fs::metadata(path) {
        Ok(meta) => Ok(meta.is_dir()),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(false),
        Err(e) => Err(format!("cannot look at {path}: {e}")),
    }
}

/// Carries out a committed decision's effect.
pub(crate) fn apply(shared: &Arc<Shared>, effect: Effect) {
    match effect {
        Effect::Launch {
            terminal,
            run,
            cwd,
            program,
            mut env,
            size,
            output,
        } => {
            if output {
                let run = run.to_string();
                match make_output(shared, &terminal, &run) {
                    Ok(path) => env.push((OUTPUT_ENV.to_owned(), path)),
                    Err(e) => {
                        let why = format!("cannot make the result file: {e}");
                        return failed(shared, &terminal, &run, &why);
                    }
                }
            }
            launch(shared, &terminal, run, &cwd, &program, &env, size);
        }
        Effect::Wait => {}
        Effect::Closed { terminal, run } => remove_output(shared, &terminal, &run),
        Effect::Close { terminal, run } => close(shared, &terminal, &run),
    }
}

/// The file in a popup's run directory that its command writes its result to.
const OUTPUT: &str = "popup-output";
/// Tells the command where [`OUTPUT`] is.
const OUTPUT_ENV: &str = "CHASM_POPUP_OUTPUT";
/// The longest result read, as sent: half a frame.
const MAX_OUTPUT: usize = chasm_shim_protocol::framing::MAX_FRAME_LEN as usize / 2;

/// Makes the empty result file of `run`, which only the user can read, and
/// returns its path.
fn make_output(shared: &Shared, terminal: &str, run: &str) -> std::io::Result<String> {
    let dir = run_dir(&shared.paths, terminal, run);
    fs::create_dir_all(&dir)?;
    let path = dir.join(OUTPUT);
    chasm_core::os::private_file()
        .write(true)
        .create_new(true)
        .open(&path)?;
    path.into_os_string()
        .into_string()
        .map_err(|p| std::io::Error::other(format!("{p:?} is not UTF-8")))
}

fn remove_output(shared: &Shared, terminal: &str, run: &str) {
    let path = run_dir(&shared.paths, terminal, run).join(OUTPUT);
    if let Err(e) = fs::remove_file(&path)
        && e.kind() != ErrorKind::NotFound
    {
        eprintln!("chasmd: cannot remove {}: {e}", path.display());
    }
}

/// What the command of popup `terminal` wrote to its result file, for
/// [`FetchReq::PopupOutput`](chasm_protocol::FetchReq::PopupOutput).
pub(crate) fn popup_output(
    shared: &Shared,
    terminal: TerminalId,
) -> Result<String, chasm_protocol::FetchError> {
    use chasm_protocol::FetchError;
    use std::io::Read as _;
    let internal = |message: String| FetchError::Internal { message };
    let terminal = terminal.to_string();
    let run: Option<String> = shared
        .db()
        .query_row(
            "SELECT current_run FROM terminals WHERE terminal_id = ?1 AND one_shot",
            [&terminal],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| internal(e.to_string()))?;
    let run = run.ok_or(FetchError::NotFound {})?;
    let mut bytes = Vec::new();
    match fs::File::open(run_dir(&shared.paths, &terminal, &run).join(OUTPUT)) {
        Ok(file) => file.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut bytes),
        // The command may have removed it.
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
    .map_err(|e| internal(format!("cannot read the result file: {e}")))?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let sent = serde_json::to_string(&text).map_or(usize::MAX, |s| s.len());
    if sent > MAX_OUTPUT {
        return Err(internal("the result is too long".to_owned()));
    }
    Ok(text)
}

fn status(terminal: &str, run: &str, state: RunState) -> RunStatus {
    RunStatus {
        kind: Some(ShimKind::Pty),
        ..recovery::status(terminal, run, state)
    }
}

/// Starts reserved run `run` of `terminal` in `cwd`, running `program`; a
/// start that fails before its shim is spawned, for want of a shell or of
/// `cwd`, is recorded as failed.
fn launch(
    shared: &Arc<Shared>,
    terminal: &str,
    run: RunSeq,
    cwd: &Path,
    program: &Program,
    extra_env: &[(String, String)],
    size: Option<(u16, u16)>,
) {
    let run = run.to_string();
    shared.set_run(status(terminal, &run, RunState::Starting));
    if let Err(detail) = start(shared, terminal, &run, cwd, program, extra_env, size) {
        failed(shared, terminal, &run, &detail);
    }
}

fn start(
    shared: &Arc<Shared>,
    terminal: &str,
    run: &str,
    cwd: &Path,
    program: &Program,
    extra_env: &[(String, String)],
    size: Option<(u16, u16)>,
) -> Result<(), String> {
    let config = shared.settings.config();
    let shell = shell(config.terminal.shell.as_deref())?;
    if !cwd.is_dir() {
        return Err(format!("{} is not a directory", cwd.display()));
    }
    let shim = launch::shim_bin()?;
    let run_token = session_dir::new_run_token().map_err(|e| e.to_string())?;
    // A shell runs with its project's accounts, a global popup with its
    // profile's.
    let owner: Option<(String, Option<String>)> = shared
        .db()
        .query_row(
            "SELECT project_id, profile FROM terminals WHERE terminal_id = ?1",
            [terminal],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| format!("cannot read the terminal's project: {e}"))?;
    let profile = match owner {
        Some((_, Some(profile))) => crate::profile::Profile::resolve(&config, &profile)?,
        Some((project, None)) => {
            crate::profile::of_project(shared, &chasm_protocol::ProjectId(project))?
        }
        None => crate::profile::for_new(shared, cwd)?,
    };
    let mut env = launch::child_env(
        &profile,
        Some(&run_token),
        std::env::vars_os(),
        launch::shell_inherits,
    )?;
    // An interactive shell loads direnv through the user's own hook; a
    // command doesn't, so it gets direnv's environment here.
    let direnv_keys = match program {
        Program::Shell => Vec::new(),
        Program::Command(_) => launch::direnv_env(
            shared,
            &profile,
            &mut env,
            cwd,
            "a terminal command",
            |key| {
                matches!(key, "SHELL" | "TERM" | "COLORTERM")
                    || extra_env.iter().any(|(k, _)| k == key)
            },
        ),
    };
    env.extend(extra_env.iter().cloned());
    launch::managed_env(&shared.paths, &mut env, None);
    env.insert("SHELL".to_owned(), shell.clone());
    env.insert("TERM".to_owned(), "xterm-256color".to_owned());
    #[cfg(unix)]
    let argv = match program {
        Program::Shell if config.terminal.shell_integration => {
            crate::shell_integration::login(&shared.paths.data_dir, &shell, &mut env)
        }
        Program::Shell => vec![shell, "-l".to_owned()],
        Program::Command(command) => vec![shell, "-c".to_owned(), command.clone()],
    };
    let intent = Intent {
        session_id: terminal.to_owned(),
        run_id: run.to_owned(),
        kind: ShimKind::Pty,
        run_token,
        channel: shared.paths.channel.to_string(),
        #[cfg(windows)]
        argv: match program {
            Program::Shell => vec![shell],
            Program::Command(command) => {
                let cmd = Path::new(&shell)
                    .file_name()
                    .is_some_and(|s| s.eq_ignore_ascii_case("cmd.exe"));
                vec![shell, if cmd { "/c" } else { "-c" }.into(), command.clone()]
            }
        },
        #[cfg(unix)]
        argv,
        cwd: Some(cwd.to_owned()),
        env: env
            .iter()
            .filter(|(key, _)| {
                !launch::is_secret(key) && !profile.sets(key) && !direnv_keys.contains(key)
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        size: Some(size.unwrap_or(SIZE)),
        sync_markers: Vec::new(),
        redact: Vec::new(),
        scrollback: config.terminal.scrollback,
        direnv_keys,
    };
    let dir = run_dir(&shared.paths, terminal, run);
    // A terminal's run means nothing after a restart, so none of this is
    // synced; see `session_dir::write_json_ephemeral`.
    fs::create_dir_all(&dir)
        .and_then(|()| session_dir::write_json_ephemeral(&dir, INTENT, &intent))
        .map_err(|e| format!("cannot write {INTENT}: {e}"))?;
    launch::spawn(shared, ShimKind::Pty, terminal, run, &dir, &shim, &env);
    Ok(())
}

/// Records a run that failed before its shim was spawned. No shim runs
/// it, so it is over.
fn failed(shared: &Shared, terminal: &str, run: &str, detail: &str) {
    eprintln!("chasmd: terminal {terminal} run {run}: {detail}");
    let recorded = shared.with_db(|db| seal::record_failed(db, terminal, run, detail, now_ms()));
    if let Err(e) = recorded {
        shared.error(format!("cannot record the failed start of {terminal}: {e}"));
    }
    shared.set_run(RunStatus {
        detail: detail.to_owned(),
        kind: Some(ShimKind::Pty),
        ..status(terminal, run, RunState::SpawnFailed)
    });
}

/// The shell to run: `configured` (the config's `terminal.shell`), or the
/// user's login shell, or [`FALLBACK_SHELL`].
pub(crate) fn shell(configured: Option<&Path>) -> Result<String, String> {
    let shell = match configured {
        Some(shell) => shell.to_owned(),
        None => login_shell().unwrap_or_else(|| FALLBACK_SHELL.into()),
    };
    if !shell.is_absolute() || !launch::is_executable(&shell) {
        return Err(format!(
            "the shell {} is not an executable",
            shell.display()
        ));
    }
    shell
        .into_os_string()
        .into_string()
        .map_err(|s| format!("the shell {s:?} is not UTF-8"))
}

/// The login shell of the user chasmd runs as, if the user has one.
#[cfg(windows)]
fn login_shell() -> Option<PathBuf> {
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("pwsh.exe"))
                .find(|file| file.is_file())
        })
        .or_else(|| std::env::var_os("COMSPEC").map(PathBuf::from))
}
#[cfg(unix)]
fn login_shell() -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: getpwuid_r writes only into `pwd` and `buf`, both sized as
    // passed, and the strings it points `pwd` at live in `buf`.
    unsafe {
        let mut pwd = std::mem::zeroed::<libc::passwd>();
        let mut buf = vec![0 as libc::c_char; 4096];
        let mut out = std::ptr::null_mut();
        let rc = libc::getpwuid_r(
            libc::geteuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut out,
        );
        if rc != 0 || out.is_null() || pwd.pw_shell.is_null() {
            return None;
        }
        let shell = CStr::from_ptr(pwd.pw_shell).to_bytes();
        (!shell.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(shell)))
    }
}

/// Hangs up run `run` of closed terminal `terminal`, and kills it if it
/// still runs after [`CLOSE_GRACE`]. A run chasmd isn't attached to is hung
/// up once it is.
fn close(shared: &Arc<Shared>, terminal: &str, run: &str) {
    remove_output(shared, terminal, run);
    if !signal(shared, terminal, run, chasm_core::os::Signal::Hangup.raw()) {
        return;
    }
    let (shared, terminal, run) = (shared.clone(), terminal.to_owned(), run.to_owned());
    thread::spawn(move || {
        thread::sleep(CLOSE_GRACE);
        signal(&shared, &terminal, &run, chasm_core::os::Signal::Kill.raw());
        // It may have written its result as it was hung up.
        remove_output(&shared, &terminal, &run);
    });
}

/// Sends `sig` to the shell of an attached, running run through chasmd's
/// controller connection. Returns whether it was sent; a run not sent it
/// is hung up once chasmd attaches again.
fn signal(shared: &Shared, terminal: &str, run: &str, sig: i32) -> bool {
    let key = (terminal.to_owned(), run.to_owned());
    crate::live::signal(shared, &key, ShimKind::Pty, sig)
}

/// Called once chasmd has attached to a PTY run: hangs it up if it is the
/// current run of a closed terminal.
pub(crate) fn attached(shared: &Arc<Shared>, terminal: &str, run: &str) {
    let closing = shared.with_db(|db| {
        db.query_row(
            "SELECT 1 FROM terminals WHERE terminal_id = ?1 AND current_run = ?2 \
             AND closed_at IS NOT NULL",
            [terminal, run],
            |_| Ok(()),
        )
        .optional()
    });
    match closing {
        Ok(Some(())) => close(shared, terminal, run),
        Ok(None) => {}
        Err(e) => shared.error(format!("cannot read terminal {terminal}: {e}")),
    }
}

/// Every terminal's current run, but those not to be started yet.
pub(crate) fn current_runs(db: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = db.prepare(
        "SELECT terminal_id, current_run FROM terminals \
         WHERE terminal_id NOT IN (SELECT terminal_id FROM held_terminals)",
    )?;
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// The runs of terminals that failed to start and aren't their current
/// run: they have no directory for recovery to find.
pub(crate) fn earlier_failed_runs(db: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = db.prepare(
        "SELECT r.session_id, r.run_id FROM runs r \
         JOIN terminals t ON t.terminal_id = r.session_id \
         WHERE r.run_id != t.current_run AND r.end_reason = 'spawn_failed'",
    )?;
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

/// Whether `id` is a terminal's.
pub(crate) fn is_terminal(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT 1 FROM terminals WHERE terminal_id = ?1",
        [id],
        |_| Ok(()),
    )
    .optional()
    .map(|r| r.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_closes_unless_it_failed_as_it_started() {
        let exited = |status| seal::End::Exited {
            status: Some(status),
            signal: None,
        };
        let ran = |ms, typed| ExitInfo {
            status: None,
            signal: None,
            final_offset: 0,
            spool_broken_at: None,
            ran_ms: Some(ms),
            typed,
        };
        let short = u64::try_from(QUICK_EXIT.as_millis()).unwrap() / 2;
        let (quick, typed, long) = (ran(short, false), ran(short, true), ran(short * 4, false));
        // A shell the user ends, however it ends.
        assert!(closes_on(exited(0), true, Some(&long)));
        assert!(closes_on(exited(1), true, Some(&long)));
        // At once too, if they typed into it.
        assert!(closes_on(exited(0), true, Some(&typed)));
        // A shell that ends at once by itself failed, even with status 0.
        assert!(!closes_on(exited(0), true, Some(&quick)));
        // A command that is done at once is done; one that fails at once
        // failed.
        assert!(closes_on(exited(0), false, Some(&quick)));
        assert!(!closes_on(exited(2), false, Some(&quick)));
        let killed = seal::End::Exited {
            status: None,
            signal: Some(chasm_core::os::Signal::Kill.raw()),
        };
        assert!(!closes_on(killed, false, Some(&quick)));
        assert!(closes_on(killed, false, Some(&long)));
        // Without the shim's word on how long it ran, it ran long enough.
        assert!(closes_on(exited(0), true, None));
        // A run lost or never started didn't end by itself.
        assert!(!closes_on(seal::End::SpawnFailed, true, Some(&long)));
        let lost = seal::End::Interrupted(crate::recovery::InterruptReason::ShimCrash);
        assert!(!closes_on(lost, true, Some(&long)));
    }

    #[cfg(unix)]
    #[test]
    fn no_run_starts_through_a_link_into_a_worktree_being_removed() {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let removed = root.join("removed");
        fs::create_dir(&removed).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&removed, &link).unwrap();
        db.execute(
            "INSERT INTO worktree_ops (op_id, kind, project_id, state, plan, request, step, \
             started_at, updated_at, path) \
             VALUES ('op', 'remove', 'p', 'running', '{}', '{}', 0, 0, 0, ?1)",
            [removed.to_string_lossy()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO terminals (terminal_id, project_id, worktree, kind, current_run, \
             created_at) VALUES ('t', 'p', ?1, 'shell', '1', 0)",
            [root.to_string_lossy()],
        )
        .unwrap();
        let run = RunSeq(1);
        let refused = reserve(&db, "t", run, &link.to_string_lossy(), None).unwrap_err();
        assert!(refused.to_string().contains("being removed"), "{refused}");
        reserve(&db, "t", run, &root.to_string_lossy(), None).unwrap();
    }
}
