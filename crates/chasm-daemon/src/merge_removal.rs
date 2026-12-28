//! Removal on merge: a worktree of a project `worktree.remove_on_merge`
//! names is removed once the pull request it had open merges, its HEAD is
//! that pull request's head, and nothing holds it.
//!
//! An open pull request arms an intent for the checkout, pinned by the
//! pull request's URL. Seeing that pull request merged makes it wait a
//! grace period, then a thread checks it: held, it is checked again later,
//! and after a day it gives up; clear, chasmd removes it with
//! [`Policy::OnMerge`](crate::worktree::Policy::OnMerge), which checks it all again under the
//! removal's fence. A pull request for a branch arms once: a worktree
//! restored after its removal stays.

use chasm_core::os::MetadataExt;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use chasm_model::{ActionId, SessionId, TerminalId};
use chasm_protocol::{
    ActResult, Action, Created, Hold, PrState, ProjectId, PullRequest, Rejection, RemovalPolicy,
    ServerMsg, WorktreeInspection, WorktreeRef,
};
use rusqlite::{OptionalExtension, params};

use crate::publish::global::GlobalMsg;
use crate::publish::out::ConnId;
use crate::{Shared, now_ms};

/// The scale of its waits: a minute, or less for tests.
fn unit() -> Duration {
    static UNIT: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *UNIT.get_or_init(|| {
        std::env::var("CHASM_TEST_MERGE_REMOVAL_UNIT_MS")
            .ok()
            .and_then(|ms| ms.parse().ok())
            .map_or(Duration::from_secs(60), Duration::from_millis)
    })
}

/// After the merge is seen, before the first check: a push or a reply
/// right after merging has time to land.
fn grace() -> i64 {
    2 * unit().as_millis() as i64
}

/// Activity this recent holds it, until the window ends.
fn quiet() -> i64 {
    10 * unit().as_millis() as i64
}

/// The waits between checks of a held worktree, the last repeated.
fn backoff(n: i64) -> i64 {
    [2, 5, 15][n.clamp(0, 2) as usize] * unit().as_millis() as i64
}

/// How long after the merge it gives up.
fn give_up() -> i64 {
    24 * 60 * unit().as_millis() as i64
}

/// What an app shows.
#[derive(Default)]
struct Shown {
    worktrees: Vec<String>,
    sessions: Vec<SessionId>,
    terminals: Vec<TerminalId>,
}

/// A hold that lapses when an app stops showing the worktree.
const SHOWN: &str = "you have it open";
/// A hold that lapses once each app says what it shows.
const UNSAID: &str = "an app hasn't said what it shows";
/// How long after an app's connection closes it may still show anything:
/// it may be reconnecting.
const RECONNECT: Duration = Duration::from_secs(30);

/// What each app connection shows, `None` until it says; the work queued
/// for the checker, which alone writes intents; and its wake-up.
#[derive(Default)]
pub(crate) struct State {
    showing: Mutex<Showing>,
    jobs: Mutex<Vec<Job>>,
    wake: Arc<Wake>,
}

#[derive(Default)]
struct Showing {
    apps: HashMap<ConnId, Option<Shown>>,
    /// When an app's connection last closed.
    closed: Option<Instant>,
}

#[derive(Default)]
struct Wake {
    woken: Mutex<bool>,
    cond: Condvar,
}

impl Wake {
    fn wake(&self) {
        *lock(&self.woken) = true;
        self.cond.notify_all();
    }
}

/// What the checker does before checking what is due.
enum Job {
    /// [`observed`].
    Observed {
        project: ProjectId,
        path: String,
        branch: String,
        pr: Box<PullRequest>,
    },
    /// [`listed`].
    Listed {
        project: ProjectId,
        worktrees: Vec<(String, Option<String>)>,
    },
    /// What an app shows changed: what it held is checked now.
    Unshown,
}

fn queue(shared: &Shared, job: Job) {
    lock(&shared.merge_removals.jobs).push(job);
    shared.merge_removals.wake.wake();
}

/// An app connected: until it says what it shows, it may show anything.
pub(crate) fn connected(shared: &Shared, conn: ConnId) {
    lock(&shared.merge_removals.showing).apps.insert(conn, None);
}

/// An app's connection closed.
pub(crate) fn closed(shared: &Shared, conn: ConnId) {
    let mut showing = lock(&shared.merge_removals.showing);
    if showing.apps.remove(&conn).is_some() {
        showing.closed = Some(Instant::now());
    }
}

/// [`chasm_protocol::ClientMsg::Showing`].
pub(crate) fn showing(
    shared: &Shared,
    conn: ConnId,
    worktrees: Vec<WorktreeRef>,
    sessions: Vec<SessionId>,
    terminals: Vec<TerminalId>,
) {
    let shown = Shown {
        worktrees: worktrees.into_iter().map(|w| w.path).collect(),
        sessions,
        terminals,
    };
    let mut showing = lock(&shared.merge_removals.showing);
    if !showing.apps.contains_key(&conn) {
        return;
    }
    showing.apps.insert(conn, Some(shown));
    // Once every connected app has reported what it shows, the disconnect
    // grace window for the previous connection no longer applies.
    if showing.apps.values().all(Option::is_some) {
        showing.closed = None;
    }
    drop(showing);
    crate::automation::tree::left(shared);
    queue(shared, Job::Unshown);
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The checkout at `path`, told apart from another made there later: its
/// `.git` file's device and inode.
fn checkout_id(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path.join(".git")).ok()?;
    Some(format!("{}:{}", meta.dev(), meta.ino()))
}

/// Whether `worktree.remove_on_merge` names `project`.
fn covered(shared: &Shared, project: &ProjectId) -> bool {
    let config = shared.settings.config();
    let names = &config.worktree.remove_on_merge;
    if names.is_empty() {
        return false;
    }
    let name: Option<String> = shared
        .with_db(|db| {
            db.query_row(
                "SELECT name FROM projects WHERE project_id = ?1",
                [&project.0],
                |r| r.get(0),
            )
            .optional()
        })
        .unwrap_or_else(|e| {
            eprintln!("chasmd: cannot read project {}: {e}", project.0);
            None
        });
    name.is_some_and(|name| names.contains(&name))
}

/// A pull request read for worktree `path` on `branch` of `project`, not
/// its main one: an open one arms an intent, the armed one merged starts
/// its wait.
pub(crate) fn observed(
    shared: &Shared,
    project: &ProjectId,
    path: &str,
    branch: &str,
    pr: &PullRequest,
) {
    queue(
        shared,
        Job::Observed {
            project: project.clone(),
            path: path.to_owned(),
            branch: branch.to_owned(),
            pr: Box::new(pr.clone()),
        },
    );
}

fn observe(shared: &Shared, project: &ProjectId, path: &str, branch: &str, pr: &PullRequest) {
    let now = now_ms();
    let result = match pr.state {
        PrState::Open | PrState::Draft => {
            if !covered(shared, project) {
                return;
            }
            let Some(checkout) = checkout_id(Path::new(path)) else {
                return;
            };
            shared.with_db(|db| {
                db.execute(
                    "INSERT INTO merge_removals \
                     (project, worktree_path, branch, checkout, pr_number, pr_url, state) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'armed') \
                     ON CONFLICT (project, pr_url, branch) DO UPDATE SET \
                     worktree_path = excluded.worktree_path, checkout = excluded.checkout, \
                     state = 'armed', hold = NULL, backoff = 0 \
                     WHERE merge_removals.state = 'ended'",
                    params![project.0, path, branch, checkout, pr.number, pr.url],
                )
                .map(|_| ())
            })
        }
        PrState::Merged if !covered(shared, project) => shared.with_db(|db| {
            db.execute(
                "UPDATE merge_removals SET state = 'ended', \
                 hold = 'worktree.remove_on_merge no longer names its project' \
                 WHERE project = ?1 AND pr_url = ?2 AND branch = ?3 AND state = 'armed'",
                params![project.0, pr.url, branch],
            )
            .map(|_| ())
        }),
        PrState::Merged => {
            let merged = shared.with_db(|db| {
                db.execute(
                    "UPDATE merge_removals SET state = 'waiting', merged_seen_ms = ?1, \
                     merged_head = ?2, next_check_ms = ?3 \
                     WHERE project = ?4 AND worktree_path = ?5 AND branch = ?6 \
                     AND pr_url = ?7 AND state = 'armed'",
                    params![
                        now,
                        pr.head_sha,
                        now + grace(),
                        project.0,
                        path,
                        branch,
                        pr.url
                    ],
                )
            });
            merged.map(|_| ())
        }
        PrState::Closed => shared.with_db(|db| {
            db.execute(
                "UPDATE merge_removals SET state = 'ended', hold = 'its pull request closed' \
                 WHERE project = ?1 AND pr_url = ?2 AND branch = ?3 AND state = 'armed'",
                params![project.0, pr.url, branch],
            )
            .map(|_| ())
        }),
    };
    if let Err(e) = result {
        eprintln!("chasmd: cannot record a merge removal in {path}: {e}");
    }
}

/// `project`'s worktrees as listed now, by path and branch: an intent
/// waiting on one that went, or now has another branch, ends.
pub(crate) fn listed(
    shared: &Shared,
    project: &ProjectId,
    worktrees: Vec<(String, Option<String>)>,
) {
    queue(
        shared,
        Job::Listed {
            project: project.clone(),
            worktrees,
        },
    );
}

fn list(shared: &Shared, project: &ProjectId, worktrees: &[(String, Option<String>)]) {
    let result = shared.with_db(|db| {
        let tx = db.unchecked_transaction()?;
        let rows: Vec<(i64, String, String)> = db
            .prepare_cached(
                "SELECT id, worktree_path, branch FROM merge_removals \
                 WHERE project = ?1 AND state IN ('armed', 'waiting')",
            )?
            .query_map([&project.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (id, path, branch) in rows {
            let there = worktrees
                .iter()
                .any(|(p, b)| *p == path && b.as_deref() == Some(branch.as_str()));
            if !there {
                end(db, id, "its checkout went or changed branch")?;
            }
        }
        tx.commit()
    });
    if let Err(e) = result {
        eprintln!("chasmd: cannot update merge removals: {e}");
    }
}

fn end(db: &rusqlite::Connection, id: i64, why: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE merge_removals SET state = 'ended', hold = ?2 WHERE id = ?1",
        params![id, why],
    )?;
    Ok(())
}

/// An intent the checker works on.
struct Intent {
    id: i64,
    project: ProjectId,
    path: String,
    branch: String,
    checkout: String,
    pr_number: u64,
    pr_url: String,
    merged_seen_ms: i64,
    merged_head: Option<String>,
    backoff: i64,
}

fn intent(r: &rusqlite::Row<'_>) -> rusqlite::Result<Intent> {
    Ok(Intent {
        id: r.get(0)?,
        project: ProjectId(r.get(1)?),
        path: r.get(2)?,
        branch: r.get(3)?,
        checkout: r.get(4)?,
        pr_number: r.get(5)?,
        pr_url: r.get(6)?,
        merged_seen_ms: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
        merged_head: r.get(8)?,
        backoff: r.get(9)?,
    })
}

const COLUMNS: &str = "id, project, worktree_path, branch, checkout, pr_number, pr_url, \
                       merged_seen_ms, merged_head, backoff";

/// Settles the removals a restart interrupted. Before the catalog's
/// first listing.
pub(crate) fn reconcile(shared: &Shared) {
    let rows = shared.with_db(|db| {
        db.prepare(&format!(
            "SELECT {COLUMNS}, removing_since FROM merge_removals WHERE state = 'removing'"
        ))?
        .query_map([], |r| Ok((intent(r)?, r.get::<_, Option<i64>>(10)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()
    });
    match rows {
        Ok(rows) => {
            for (intent, since) in rows {
                settle(shared, &intent, since.unwrap_or(i64::MAX));
            }
        }
        Err(e) => eprintln!("chasmd: cannot read merge removals: {e}"),
    }
}

/// Settles a removal whose result is unknown, started at `since`: removed
/// if its checkout went and this attempt's snapshot is there; waiting
/// again if the checkout is still there; else ended.
fn settle(shared: &Shared, intent: &Intent, since: i64) {
    let checkout = checkout_id(Path::new(&intent.path));
    let snapshot = taken(shared, intent, since);
    let result = shared.with_db(|db| match (checkout, snapshot) {
        (None, Ok(Some(snapshot))) => db
            .execute(
                "UPDATE merge_removals SET state = 'removed', hold = NULL, snapshot = ?2 \
                 WHERE id = ?1",
                params![intent.id, snapshot],
            )
            .map(|_| ()),
        (Some(id), _) if id == intent.checkout => db
            .execute(
                "UPDATE merge_removals SET state = 'waiting', op_id = NULL, \
                 removing_since = NULL, next_check_ms = ?2 WHERE id = ?1",
                params![intent.id, now_ms() + grace()],
            )
            .map(|_| ()),
        (_, Err(e)) => db
            .execute(
                "UPDATE merge_removals SET state = 'gave_up', hold = ?2 WHERE id = ?1",
                params![
                    intent.id,
                    format!("its removal's outcome couldn't be read: {e}")
                ],
            )
            .map(|_| ()),
        _ => end(db, intent.id, "its checkout went or changed"),
    });
    if let Err(e) = result {
        eprintln!("chasmd: cannot settle merge removal {}: {e}", intent.id);
    }
}

/// The snapshot this intent's removal took, at or after `since`.
fn taken(shared: &Shared, intent: &Intent, since: i64) -> Result<Option<String>, String> {
    let tools = crate::worktree::tools(shared)?;
    let Some(project) = crate::worktree::project_of(shared, &intent.project)? else {
        return Ok(None);
    };
    let snapshots = chasm_worktree::snapshot::list(&tools, &project.root)?;
    Ok(snapshots
        .into_iter()
        .find(|s| {
            s.path == Path::new(&intent.path)
                && s.removed_ms >= since
                && s.pr.as_deref() == Some(intent.pr_url.as_str())
        })
        .map(|s| s.reference))
}

/// Starts the checker, which does the queued work and checks each waiting
/// intent when due.
pub(crate) fn spawn(shared: Weak<Shared>) {
    let Some(wake) = shared.upgrade().map(|s| s.merge_removals.wake.clone()) else {
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("chasmd-merge-removal".into())
        .spawn(move || {
            loop {
                let wait = {
                    let Some(shared) = shared.upgrade() else {
                        return;
                    };
                    run_jobs(&shared);
                    let now = now_ms();
                    match next_due(&shared) {
                        Ok(Some(at)) if at <= now => match check_due(&shared) {
                            Ok(()) => continue,
                            Err(e) => {
                                eprintln!("chasmd: cannot read merge removals: {e}");
                                Duration::from_secs(60)
                            }
                        },
                        Ok(Some(at)) => Duration::from_millis((at - now) as u64),
                        Ok(None) => Duration::from_secs(3600),
                        Err(e) => {
                            eprintln!("chasmd: cannot read merge removals: {e}");
                            Duration::from_secs(60)
                        }
                    }
                };
                // chasmd isn't kept while this waits.
                let woken = lock(&wake.woken);
                let (mut woken, _) = wake
                    .cond
                    .wait_timeout_while(woken, wait.min(Duration::from_secs(3600)), |w| !*w)
                    .unwrap_or_else(|e| e.into_inner());
                *woken = false;
            }
        });
    if let Err(e) = spawned {
        eprintln!("chasmd: cannot start removing worktrees on merge: {e}");
    }
}

fn run_jobs(shared: &Shared) {
    let jobs = std::mem::take(&mut *lock(&shared.merge_removals.jobs));
    let mut unshown = false;
    for job in jobs {
        match job {
            Job::Observed {
                project,
                path,
                branch,
                pr,
            } => observe(shared, &project, &path, &branch, &pr),
            Job::Listed { project, worktrees } => list(shared, &project, &worktrees),
            Job::Unshown => unshown = true,
        }
    }
    if unshown {
        // What an app showing it held is checked again now, past its grace.
        let result = shared.with_db(|db| {
            db.execute(
                "UPDATE merge_removals \
                 SET next_check_ms = MAX(merged_seen_ms + ?1, ?2) \
                 WHERE state = 'waiting' AND next_check_ms > ?2 \
                 AND (instr(hold, ?3) > 0 OR instr(hold, ?4) > 0)",
                params![grace(), now_ms(), SHOWN, UNSAID],
            )
        });
        if let Err(e) = result {
            eprintln!("chasmd: cannot update merge removals: {e}");
        }
    }
}

fn next_due(shared: &Shared) -> rusqlite::Result<Option<i64>> {
    shared.with_db(|db| {
        db.query_row(
            "SELECT MIN(next_check_ms) FROM merge_removals WHERE state = 'waiting'",
            [],
            |r| r.get(0),
        )
    })
}

/// Checks the due intents, one at a time.
fn check_due(shared: &Arc<Shared>) -> rusqlite::Result<()> {
    let due = shared.with_db(|db| {
        db.prepare(&format!(
            "SELECT {COLUMNS} FROM merge_removals \
             WHERE state = 'waiting' AND next_check_ms <= ?1 ORDER BY next_check_ms"
        ))?
        .query_map([now_ms()], intent)?
        .collect::<rusqlite::Result<Vec<_>>>()
    })?;
    for intent in due {
        check(shared, &intent);
    }
    Ok(())
}

/// What a check decided.
enum Verdict {
    /// It can't go for this pull request any more.
    End(String),
    /// Held: checked again at the time given, or later.
    Held(String, Option<i64>),
    /// Clear: removed with the inspection's token.
    Remove(Box<WorktreeInspection>),
}

fn check(shared: &Arc<Shared>, intent: &Intent) {
    let now = now_ms();
    if now - intent.merged_seen_ms >= give_up() {
        let why = "held for a day after its pull request merged";
        return store(shared, intent.id, "gave_up", why, None);
    }
    match verdict(shared, intent) {
        Verdict::End(why) => store(shared, intent.id, "ended", &why, None),
        Verdict::Held(why, until) => hold(shared, intent, &why, until),
        Verdict::Remove(inspection) => remove(shared, intent, *inspection),
    }
}

/// Has `intent` wait again, held by `why`: until `until`, or backing off.
fn hold(shared: &Shared, intent: &Intent, why: &str, until: Option<i64>) {
    let now = now_ms();
    let (next, more) = match until {
        Some(until) => (until, 0),
        None => (now + backoff(intent.backoff), 1),
    };
    let result = shared.with_db(|db| {
        db.execute(
            "UPDATE merge_removals SET state = 'waiting', op_id = NULL, \
             removing_since = NULL, hold = ?2, next_check_ms = ?3, \
             backoff = backoff + ?4 WHERE id = ?1",
            params![intent.id, why, next.max(now + 1), more],
        )
    });
    if let Err(e) = result {
        eprintln!("chasmd: cannot update merge removal {}: {e}", intent.id);
        // Not checked again at once.
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn store(shared: &Shared, id: i64, state: &str, why: &str, snapshot: Option<&str>) {
    let result = shared.with_db(|db| {
        db.execute(
            "UPDATE merge_removals SET state = ?2, hold = ?3, \
             snapshot = COALESCE(?4, snapshot) WHERE id = ?1",
            params![id, state, why, snapshot],
        )
    });
    if let Err(e) = result {
        eprintln!("chasmd: cannot update merge removal {id}: {e}");
        // Not checked again at once.
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn verdict(shared: &Shared, intent: &Intent) -> Verdict {
    if !covered(shared, &intent.project) {
        return Verdict::End("worktree.remove_on_merge no longer names its project".into());
    }
    if checkout_id(Path::new(&intent.path)).as_deref() != Some(intent.checkout.as_str()) {
        return Verdict::End("its checkout went or was replaced".into());
    }
    let inspection = match inspect(shared, intent) {
        Ok(inspection) => inspection,
        Err(e) => return Verdict::Held(format!("it couldn't be checked: {e}"), None),
    };
    match refusals(shared, intent, &inspection, now_ms()) {
        Refusals::Ends(why) => Verdict::End(why),
        Refusals::Holds(holds, until) if !holds.is_empty() => {
            Verdict::Held(holds.join(", "), until)
        }
        Refusals::Holds(..) => Verdict::Remove(Box::new(inspection)),
    }
}

fn inspect(shared: &Shared, intent: &Intent) -> Result<WorktreeInspection, String> {
    let tools = crate::worktree::tools(shared)?;
    let project =
        crate::worktree::project_of(shared, &intent.project)?.ok_or("its project is gone")?;
    let found = chasm_worktree::inspect::inspect(&tools, &project, Path::new(&intent.path))?;
    crate::removal::inspection(shared, &intent.project, found, None, None)
}

enum Refusals {
    /// It can't go for this pull request any more.
    Ends(String),
    /// What holds it now, and when the last of those lapses on its own.
    Holds(Vec<String>, Option<i64>),
}

/// Why `intent`'s checkout, inspected as `now`, can't be removed on merge:
/// the checker's reasons and the removal's own under its fence.
fn refusals(shared: &Shared, intent: &Intent, now: &WorktreeInspection, at_ms: i64) -> Refusals {
    if now.branch.as_deref() != Some(intent.branch.as_str()) {
        return Refusals::Ends("it is on another branch".into());
    }
    // HEAD is the merged head, or in it as its pull request now answers.
    let at_head = intent.merged_head.is_some() && now.head == intent.merged_head;
    let in_head = now.merge.as_ref().is_some_and(|m| {
        m.merged_at_head() && m.pr.as_ref().is_some_and(|pr| pr.url == intent.pr_url)
    });
    if !at_head && !in_head {
        return Refusals::Ends("its HEAD isn't in its merged pull request".into());
    }
    let mut holds = Vec::new();
    let mut until = None;
    for hold in &now.holds {
        match hold {
            // Its own window, below.
            Hold::RecentActivity { .. } => {}
            hold => holds.push(hold.label()),
        }
    }
    if let Some(at) = now.last_activity_ms
        && at_ms - at < quiet()
    {
        holds.push("active lately".into());
        until = Some(at + quiet());
    }
    if now.processes_incomplete {
        holds.push("its processes couldn't all be seen".into());
    }
    if !now.terminals.is_empty() {
        holds.push("a terminal is open in it".into());
    }
    if let Some(why) = shown(shared, &intent.path, now, None) {
        holds.push(why);
    }
    if !holds.is_empty() {
        // Anything else lapses only when checked again.
        if holds.len() > 1 || until.is_none() {
            until = None;
        }
    }
    Refusals::Holds(holds, until)
}

/// Why an app may be showing the worktree at `path`: the worktree, one of
/// its sessions (archived ones too) or terminals; or an app that hasn't
/// said what it shows, or may be reconnecting.
pub(crate) fn shown(
    shared: &Shared,
    path: &str,
    now: &WorktreeInspection,
    but: Option<SessionId>,
) -> Option<String> {
    let mut sessions = Vec::new();
    {
        let showing = lock(&shared.merge_removals.showing);
        if showing.closed.is_some_and(|at| at.elapsed() < RECONNECT) {
            return Some(UNSAID.into());
        }
        for shown in showing.apps.values() {
            let Some(shown) = shown else {
                return Some(UNSAID.into());
            };
            // An app that shows a chat shows its worktree too.
            let with_it = but.is_some_and(|chat| shown.sessions.contains(&chat));
            let terminal =
                (shown.terminals.iter()).any(|t| now.terminals.iter().any(|w| w.terminal == *t));
            if terminal || !with_it && shown.worktrees.iter().any(|w| w == path) {
                return Some(SHOWN.into());
            }
            let others = shown.sessions.iter().filter(|s| Some(**s) != but);
            sessions.extend(others.map(|s| s.to_string()));
        }
    }
    for session in sessions {
        let cwd = shared.with_db(|db| crate::session_row::cwd(db, &session).optional());
        match cwd {
            Ok(Some(cwd)) if Path::new(&cwd).starts_with(path) => return Some(SHOWN.into()),
            Ok(_) => {}
            Err(e) => return Some(format!("the sessions shown couldn't be read: {e}")),
        }
    }
    None
}

/// The checks [`Policy::OnMerge`](crate::worktree::Policy::OnMerge) makes under the removal's fence,
/// for intent `id` its operation `op` runs: its pull request's URL, or
/// what refuses it now.
pub(crate) fn admit(
    shared: &Shared,
    id: i64,
    op: ActionId,
    path: &Path,
    now: &WorktreeInspection,
) -> Result<String, Vec<String>> {
    let found = shared.with_db(|db| {
        db.query_row(
            &format!(
                "SELECT {COLUMNS} FROM merge_removals \
                 WHERE id = ?1 AND state = 'removing' AND op_id = ?2"
            ),
            params![id, op.to_string()],
            intent,
        )
        .optional()
    });
    let intent = match found {
        Ok(Some(intent)) => intent,
        Ok(None) => return Err(vec!["it is no longer to be removed on merge".into()]),
        Err(e) => return Err(vec![format!("its merge removal couldn't be read: {e}")]),
    };
    if Path::new(&intent.path) != path {
        return Err(vec!["it is no longer to be removed on merge".into()]);
    }
    if !covered(shared, &intent.project) {
        return Err(vec![
            "worktree.remove_on_merge no longer names its project".into(),
        ]);
    }
    if checkout_id(path).as_deref() != Some(intent.checkout.as_str()) {
        return Err(vec!["its checkout was replaced".into()]);
    }
    match refusals(shared, &intent, now, now_ms()) {
        Refusals::Ends(why) => Err(vec![why]),
        Refusals::Holds(holds, _) if !holds.is_empty() => Err(holds),
        Refusals::Holds(..) => Ok(intent.pr_url),
    }
}

/// Removes `intent`'s checkout and its branch, and waits for the end.
fn remove(shared: &Arc<Shared>, intent: &Intent, inspection: WorktreeInspection) {
    let Some(token) = inspection.token else {
        return store(shared, intent.id, "ended", "it has merge conflicts", None);
    };
    let op = ActionId(chasm_core::clock::ulid());
    let since = now_ms();
    let claimed = shared.with_db(|db| {
        db.execute(
            "UPDATE merge_removals SET state = 'removing', op_id = ?2, removing_since = ?3 \
             WHERE id = ?1 AND state = 'waiting'",
            params![intent.id, op.to_string(), since],
        )
    });
    if !matches!(claimed, Ok(1)) {
        return;
    }
    let worktree = WorktreeRef {
        project: intent.project.clone(),
        path: intent.path.clone(),
    };
    let action = Action::RemoveWorktree {
        worktree: worktree.clone(),
        token,
        // Deleted only if its commits are in the merged pull request.
        delete_branch: true,
        policy: RemovalPolicy::Cleanup {},
    };
    match crate::worktree::remove_on_merge(shared, op, &action, intent.id).recv() {
        Ok(ActResult::Done {
            created: Some(Created::Removed { snapshot, .. }),
            ..
        }) => {
            store(shared, intent.id, "removed", "", Some(&snapshot));
            shared.publish(GlobalMsg::Broadcast(ServerMsg::WorktreeRemoved {
                worktree,
                branch: intent.branch.clone(),
                pr: intent.pr_number,
                pr_url: intent.pr_url.clone(),
                snapshot,
            }));
        }
        // Held now, or busy: checked again later.
        Ok(ActResult::Rejected {
            reason: Rejection::WorktreeChanged { changes, .. },
        }) => hold(shared, intent, &changes.join(", "), None),
        Ok(ActResult::Rejected {
            reason: Rejection::WorktreeBusy {} | Rejection::NotReady {} | Rejection::DaemonFailed {},
        }) => hold(shared, intent, "another operation was running on it", None),
        // The failed operation shows why.
        Ok(ActResult::Rejected {
            reason: Rejection::WorktreeFailed(f),
        }) => store(shared, intent.id, "gave_up", &f.message, None),
        // How it ended isn't known: what is there tells.
        Ok(_) | Err(_) => settle(shared, intent, since),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnecting_app_clears_disconnect_grace_window_immediately() {
        let state = State::default();
        let conn1: ConnId = 1;
        let conn2: ConnId = 2;

        // First app connects and reports what it shows.
        lock(&state.showing).apps.insert(
            conn1,
            Some(Shown {
                worktrees: vec!["/wt/a".into()],
                sessions: Vec::new(),
                terminals: Vec::new(),
            }),
        );

        // Connection drops: its Shown entry is removed immediately and the
        // reconnect grace timestamp is armed.
        {
            let mut showing = lock(&state.showing);
            assert!(showing.apps.remove(&conn1).is_some());
            showing.closed = Some(Instant::now());
            assert!(!showing.apps.contains_key(&conn1));
            assert!(showing.closed.is_some());
        }

        // Second app connects; before it reports Showing, grace stays armed.
        {
            let mut showing = lock(&state.showing);
            showing.apps.insert(conn2, None);
            assert!(showing.closed.is_some());
        }

        // Once the reconnected app reports Showing, `closed` clears so
        // post-PR cleanup is no longer stuck behind `UNSAID` for 30s.
        {
            let mut showing = lock(&state.showing);
            showing.apps.insert(conn2, Some(Shown::default()));
            if showing.apps.values().all(Option::is_some) {
                showing.closed = None;
            }
            assert!(showing.closed.is_none());
            assert!(!showing.apps.contains_key(&conn1));
        }
    }
}
