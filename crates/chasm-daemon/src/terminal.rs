//! Terminals: the user's login shell on a PTY shim, in a worktree of a
//! registered project.
//!
//! A terminal is a row of `terminals`. Its ID is its shim session ID, so
//! its runs live beside agent runs, in `sessions/<terminal>/runs/<run>/`,
//! and recovery handles them as it does every run: it attaches to a live
//! shim as its `frames=false` controller, or records how the run ended.
//!
//! `CreateShell`, `EnsurePopup` and a layout `Place` of a new shell
//! reserve a run, as the terminal's `current_run`, in the transaction that
//! stores the action's receipt ([`decide`], [`create`]). The worker that committed it then starts it ([`launch`]),
//! and nothing else ever does: a replayed action finds its receipt, and a
//! reserved run chasmd stopped before starting is one recovery finds with
//! no directory, or with a directory whose shim never recorded a child,
//! and records as a failed start. A start that fails before its shim runs,
//! for want of a shell or of the worktree's directory, is recorded the same
//! way, with an end detail saying what was missing.
//!
//! A worktree has at most one open popup. `EnsurePopup` names it while its
//! current run hasn't ended, and starts its next run once it has; actions
//! are decided one at a time, so concurrent ones get the same terminal.
//! `CloseTerminal`, and closing the pane or tab that shows a terminal,
//! close it for good ([`mark_closed`]) and hang up its current run through
//! chasmd's controller connection, killing it if it is still running after
//! [`CLOSE_GRACE`]. A run not attached yet is hung up once it is
//! ([`attached`]). `CloseTerminal` also removes the terminal's pane; a
//! shell that exits by itself keeps it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use std::{fs, thread};

use chasm_model::{RunSeq, TerminalId};
use chasm_protocol::{ActResult, Action, Created, Rejection, WorktreeRef};
use chasm_run::run_dir;
use chasm_run::session_dir::{self, INTENT, Intent};
use chasm_shim_protocol::{Request, ShimKind, write_msg};
use rusqlite::{Connection, OptionalExtension, params};

use crate::command::rejected;
use crate::ctl::{RunState, RunStatus};
use crate::launch::{self, DEFAULT_PROFILE};
use crate::recovery;
use crate::seal;
use crate::{Shared, now_ms};

/// Overrides the shell terminals run; by default it is the user's login
/// shell, or `/bin/zsh` if the user has none.
pub const SHELL_BIN_ENV: &str = "CHASM_SHELL_BIN";
const FALLBACK_SHELL: &str = "/bin/zsh";
/// `(cols, rows)` until a viewer resizes the terminal.
const SIZE: (u16, u16) = (80, 24);
/// How long a closed terminal's shell has to exit after its hangup.
pub const CLOSE_GRACE: Duration = Duration::from_secs(3);

/// What an action leaves to do once its decision is committed.
pub(crate) enum Effect {
    /// Start the reserved run.
    Launch {
        terminal: String,
        run: RunSeq,
        cwd: PathBuf,
    },
    /// End the run of a closed terminal.
    Close { terminal: String, run: String },
}

/// The worktree an action names, looked up before its transaction, since
/// that asks git.
pub(crate) enum Target {
    /// Its path as git lists it, which the terminal keeps.
    Worktree(String),
    /// No registered project has it.
    Unknown,
}

/// Finds `worktree` among the worktrees git lists for its project. A
/// worktree git still lists whose directory is gone is found: starting a
/// shell in it is a failed start, not an unknown target. Fails if git
/// can't be asked, which may pass.
pub(crate) fn resolve(shared: &Shared, worktree: &WorktreeRef) -> Result<Target, String> {
    let project: Option<(String, String)> = shared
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
    let project = chasm_catalog::Project {
        git_dir: git_dir.into(),
        root: root.into(),
    };
    let listed =
        chasm_catalog::list_worktrees(&crate::worktree::tools()?, &project).map_err(|e| {
            format!(
                "cannot list the worktrees of {}: {e}",
                project.root.display()
            )
        })?;
    let wanted = Path::new(&worktree.path);
    let canonical = fs::canonicalize(wanted).ok();
    Ok(listed
        .into_iter()
        .filter(|w| !w.bare)
        .find(|w| w.path == wanted || canonical.as_ref() == Some(&w.path))
        .and_then(|w| w.path.into_os_string().into_string().ok())
        .map_or(Target::Unknown, Target::Worktree))
}

fn created(terminal: &str) -> rusqlite::Result<ActResult> {
    let terminal: TerminalId = terminal.parse().map_err(|e| {
        rusqlite::Error::InvalidColumnType(
            0,
            format!("terminal_id {terminal:?}: {e}"),
            rusqlite::types::Type::Text,
        )
    })?;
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
            let (terminal, _, effect) = create(tx, &project, &path, "shell", &path, now)?;
            effects.push(effect);
            created(&terminal.to_string())
        }
        Action::EnsurePopup { worktree: w } => {
            let Some((project, path)) = worktree(w) else {
                return Ok(rejected(Rejection::NotFound {}));
            };
            let open: Option<(String, String)> = tx
                .query_row(
                    "SELECT terminal_id, current_run FROM terminals \
                     WHERE project_id = ?1 AND worktree = ?2 AND kind = 'popup' \
                     AND closed_at IS NULL",
                    [&project, &path],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((terminal, run)) = open else {
                let (terminal, _, effect) = create(tx, &project, &path, "popup", &path, now)?;
                effects.push(effect);
                return created(&terminal.to_string());
            };
            if seal::ended(tx, &terminal, &run)?.is_none() {
                return created(&terminal);
            }
            let next = run
                .parse::<u32>()
                .ok()
                .and_then(|n| n.checked_add(1))
                .map(RunSeq)
                .ok_or_else(|| {
                    rusqlite::Error::InvalidColumnType(
                        0,
                        format!("current_run {run:?}"),
                        rusqlite::types::Type::Text,
                    )
                })?;
            tx.execute(
                "UPDATE terminals SET current_run = ?2 WHERE terminal_id = ?1",
                params![terminal, next.to_string()],
            )?;
            reserve(tx, &terminal, next, &path)?;
            effects.push(Effect::Launch {
                terminal: terminal.clone(),
                run: next,
                cwd: path.into(),
            });
            created(&terminal)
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
    let row: Option<(String, Option<i64>)> = tx
        .query_row(
            "SELECT current_run, closed_at FROM terminals WHERE terminal_id = ?1",
            [&terminal],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((run, closed)) = row else {
        return Ok(false);
    };
    if closed.is_none() {
        tx.execute(
            "UPDATE terminals SET closed_at = ?2 WHERE terminal_id = ?1",
            params![terminal, now],
        )?;
        if seal::ended(tx, &terminal, &run)?.is_none() {
            effects.push(Effect::Close { terminal, run });
        }
    }
    Ok(true)
}

/// A new terminal of `kind` in `worktree` of `project`, with run 1
/// reserved to start in `cwd`, and the effect that starts it.
pub(crate) fn create(
    tx: &Connection,
    project: &str,
    worktree: &str,
    kind: &str,
    cwd: &str,
    now: i64,
) -> rusqlite::Result<(TerminalId, RunSeq, Effect)> {
    let terminal = TerminalId(ulid::Ulid::generate());
    let id = terminal.to_string();
    let run = RunSeq(1);
    tx.execute(
        "INSERT INTO terminals (terminal_id, project_id, worktree, kind, current_run, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, project, worktree, kind, run.to_string(), now],
    )?;
    reserve(tx, &id, run, cwd)?;
    let effect = Effect::Launch {
        terminal: id,
        run,
        cwd: cwd.into(),
    };
    Ok((terminal, run, effect))
}

/// Records reserved run `run` of `terminal`, which starts in `cwd`.
fn reserve(tx: &Connection, terminal: &str, run: RunSeq, cwd: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO terminal_runs (terminal_id, run_id, launch_cwd) VALUES (?1, ?2, ?3)",
        params![terminal, run.to_string(), cwd],
    )
    .map(drop)
}

/// Whether `cwd`, as a shell reported it, can be a directory of this host
/// to start a shell in: an absolute path without a NUL. The shim passes on
/// only directories of this host.
pub fn valid_cwd(cwd: &str) -> bool {
    Path::new(cwd).is_absolute() && !cwd.contains('\0')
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

/// Where a run after a terminal's run `run` would start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReopenCwd {
    /// The directory `run` last reported if it still is one, else the one
    /// `run` started in, which may be gone too.
    pub path: PathBuf,
    /// The directory `run` last reported, if it reported one that no
    /// longer is a directory.
    pub gone: Option<PathBuf>,
}

/// Where a run after run `run` of `terminal` would start; `None` if
/// chasmd reserved no such run.
pub fn reopen_cwd(
    db: &Connection,
    terminal: TerminalId,
    run: RunSeq,
) -> rusqlite::Result<Option<ReopenCwd>> {
    let row: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT launch_cwd, reported_cwd FROM terminal_runs \
             WHERE terminal_id = ?1 AND run_id = ?2",
            params![terminal.to_string(), run.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(
        row.map(|(launch, reported)| match reported.map(PathBuf::from) {
            Some(dir) if dir.is_dir() => ReopenCwd {
                path: dir,
                gone: None,
            },
            gone => ReopenCwd {
                path: launch.into(),
                gone,
            },
        }),
    )
}

/// Carries out a committed decision's effect.
pub(crate) fn apply(shared: &Arc<Shared>, effect: Effect) {
    match effect {
        Effect::Launch { terminal, run, cwd } => launch(shared, &terminal, run, &cwd),
        Effect::Close { terminal, run } => close(shared, &terminal, &run),
    }
}

fn status(terminal: &str, run: &str, state: RunState) -> RunStatus {
    RunStatus {
        kind: Some(ShimKind::Pty),
        ..recovery::status(terminal, run, state)
    }
}

/// Starts reserved run `run` of `terminal` in `cwd`; a start that fails
/// before its shim is spawned, for want of a shell or of `cwd`, is recorded
/// as failed.
fn launch(shared: &Arc<Shared>, terminal: &str, run: RunSeq, cwd: &Path) {
    let run = run.to_string();
    shared.set_run(status(terminal, &run, RunState::Starting));
    if let Err(detail) = start(shared, terminal, &run, cwd) {
        failed(shared, terminal, &run, &detail);
    }
}

fn start(shared: &Arc<Shared>, terminal: &str, run: &str, cwd: &Path) -> Result<(), String> {
    let shell = shell()?;
    if !cwd.is_dir() {
        return Err(format!("{} is not a directory", cwd.display()));
    }
    let shim = launch::shim_bin()?;
    let run_token = session_dir::new_run_token().map_err(|e| e.to_string())?;
    let mut env = launch::child_env(DEFAULT_PROFILE, Some(&run_token), std::env::vars_os())?;
    env.insert("SHELL".to_owned(), shell.clone());
    env.insert("TERM".to_owned(), "xterm-256color".to_owned());
    let intent = Intent {
        session_id: terminal.to_owned(),
        run_id: run.to_owned(),
        kind: ShimKind::Pty,
        run_token,
        channel: shared.paths.channel.to_string(),
        argv: vec![shell, "-l".to_owned()],
        cwd: Some(cwd.to_owned()),
        env: env
            .iter()
            .filter(|(key, _)| !launch::is_secret(key))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        size: Some(SIZE),
    };
    let dir = run_dir(&shared.paths, terminal, run);
    launch::create_dir_synced(&dir)
        .and_then(|()| session_dir::write_json_atomic(&dir, INTENT, &intent))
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

/// The shell to run: [`SHELL_BIN_ENV`], or the user's login shell, or
/// [`FALLBACK_SHELL`].
fn shell() -> Result<String, String> {
    let shell = match std::env::var_os(SHELL_BIN_ENV) {
        Some(shell) => PathBuf::from(shell),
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
    if !signal(shared, terminal, run, libc::SIGHUP) {
        return;
    }
    let (shared, terminal, run) = (shared.clone(), terminal.to_owned(), run.to_owned());
    thread::spawn(move || {
        thread::sleep(CLOSE_GRACE);
        signal(&shared, &terminal, &run, libc::SIGKILL);
    });
}

/// Sends `sig` to the shell of an attached, running run through chasmd's
/// controller connection. Returns whether it was attached.
fn signal(shared: &Shared, terminal: &str, run: &str, sig: i32) -> bool {
    let key = (terminal.to_owned(), run.to_owned());
    let link = {
        let st = shared.state();
        let attached = matches!(
            st.runs.get(&key).map(|r| &r.state),
            Some(RunState::Attached { .. })
        );
        match st.conns.get(&key) {
            Some(link) if attached && !st.closing && link.kind == ShimKind::Pty => link.clone(),
            _ => return false,
        }
    };
    let mut writer = link.writer.lock().unwrap();
    // A frame not written whole ends the connection; the run is hung up
    // again once chasmd attaches again.
    if write_msg(&mut *writer, &Request::Signal { sig }).is_err() {
        link.shutdown();
    }
    true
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

/// Every terminal's current run.
pub(crate) fn current_runs(db: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = db.prepare("SELECT terminal_id, current_run FROM terminals")?;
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
