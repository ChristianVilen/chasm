//! A watch belongs to one session and one immutable target URL: the open
//! pull request of the checkout's branch, else the GitHub branch it pushes
//! to. Either follows its head commit as it moves. A branch watch ends with
//! a report once its head shows no checks for [`NO_CHECKS`], as when every
//! workflow runs only on pull requests.
//!
//! A target named outright, a branch, a tag or a workflow run, is followed
//! whatever is checked out, and its watch ends with a report once GitHub no
//! longer has it. A branch's or tag's checks can start at any time, so
//! theirs have to stay green for [`HOLD`] before that is told.
//!
//! The last complete snapshot minus acknowledged attempts is the pending set.
mod model;
use crate::{
    Shared, now_ms,
    publish::{global::GlobalMsg, pr},
};
use chasm_catalog::{
    Catalog, Tools,
    github::{Checks, Local, Named, Reading, Refs, Repo, Snapshot, Subject, WatchReader},
};
use chasm_model::{ActionId, ChasmSource, PromptSource, SessionId};
use chasm_protocol::{CiCommand, CiTarget, CiWatcher, ProjectId};
use model::History;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
struct Watch {
    generation: String,
    session: SessionId,
    project: ProjectId,
    git_dir: std::path::PathBuf,
    remote_branch: String,
    revision: u64,
    path: String,
    branch: String,
    /// The pull request's repository, or the branch's.
    base: Repo,
    /// The pull request, or None for a watch of branch `remote_branch`.
    number: Option<u64>,
    /// What the watch was asked to follow, or None for what `branch`, the
    /// checkout's, leads to. With one, `branch` is empty and `path` only
    /// says where the session is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<CiTarget>,
    success: bool,
    /// A restore of its session brought it back, and GitHub hasn't shown its
    /// target since. If that is gone, the watch ends without a word to the
    /// agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    restored: bool,
    history: History,
}

/// How long a branch head may show no checks before its watch ends.
const NO_CHECKS: Duration = Duration::from_secs(5 * 60);

/// How long every check of a named branch or tag must have passed, with none
/// added, before that is told: workflows of one push don't all start at once.
const HOLD: Duration = Duration::from_secs(60);

fn url(base: &Repo, number: Option<u64>, branch: &str, target: Option<&CiTarget>) -> String {
    match (target, number) {
        (Some(CiTarget::Branch { name }), _) => base.branch_url(name),
        (Some(CiTarget::Tag { name }), _) => base.tag_url(name),
        (Some(CiTarget::Run { id }), _) => base.run_url(*id),
        (None, Some(n)) => base.pull_url(n),
        (None, None) => base.branch_url(branch),
    }
}
fn named(target: &CiTarget) -> Named {
    match target {
        CiTarget::Branch { name } => Named::Branch(name.clone()),
        CiTarget::Tag { name } => Named::Tag(name.clone()),
        CiTarget::Run { id } => Named::Run(*id),
    }
}
/// A target as messages name it.
fn label(target: &CiTarget) -> String {
    match target {
        CiTarget::Branch { name } => format!("branch {name}"),
        CiTarget::Tag { name } => format!("tag {name}"),
        CiTarget::Run { id } => format!("workflow run {id}"),
    }
}
fn subject(number: Option<u64>, branch: &str) -> Subject {
    match number {
        Some(n) => Subject::Pull(n),
        None => Subject::Branch(branch.into()),
    }
}

impl Watch {
    fn url(&self) -> String {
        url(
            &self.base,
            self.number,
            &self.remote_branch,
            self.target.as_ref(),
        )
    }
    fn subject(&self) -> Subject {
        subject(self.number, &self.remote_branch)
    }
    /// Takes in what a named target was read as, and starts or ends the
    /// time its checks must stay green.
    fn follow(&mut self, r: Reading, after: Option<String>) -> Result<(), String> {
        let tag = matches!(self.target, Some(CiTarget::Tag { .. }));
        self.history.follow(r, after, tag)?;
        if !matches!(self.target, Some(CiTarget::Run { .. })) {
            self.history.hold(now_ms() as u64, pr::scaled(HOLD));
        }
        Ok(())
    }
    /// The report that ends the watch of a named target GitHub no longer has.
    fn gone(&self) -> Option<String> {
        let target = label(self.target.as_ref()?);
        let head = (self.history.snapshot.as_ref())
            .map(|s| format!(", last seen at {}", s.head))
            .unwrap_or_default();
        Some(format!(
            "{} · {target} is no longer on GitHub{head}, CI watch ended",
            self.url()
        ))
    }
    /// The report that ends a branch or tag watch whose head has shown no checks
    /// for long enough.
    fn silenced(&mut self) -> Option<String> {
        if self.number.is_some() {
            return None;
        }
        let quiet = self.history.silent(now_ms() as u64)?;
        let head = &self.history.snapshot.as_ref()?.head;
        (quiet >= pr::scaled(NO_CHECKS)).then(|| {
            format!(
                "{} · {head} · no checks after {} minutes, CI watch ended",
                self.url(),
                NO_CHECKS.as_secs() / 60
            )
        })
    }
    fn current(&self) -> bool {
        if self.target.is_some() {
            return true;
        }
        crate::publish::catalog::checks_out(Path::new(&self.path), &self.git_dir)
            && branch(&self.path).as_ref() == Some(&self.branch)
    }
    fn interval(&self) -> Duration {
        if self.history.failures > 0 {
            return pr::retry(self.history.failures);
        }
        if self.history.expected.is_some() {
            return pr::scaled(pr::PUSH_DELAY);
        }
        let running = self.history.snapshot.as_ref().is_some_and(|s| {
            s.rollup == Some(Checks::Pending) || s.runs.iter().any(|r| r.state == Checks::Pending)
        });
        let every = pr::scaled(Duration::from_secs(if running { 30 } else { 120 }));
        let now = now_ms() as u64;
        let soon = |left: Duration| every.min(left.max(pr::scaled(pr::PUSH_DELAY)));
        if let Some(held) = self.history.held_for(now) {
            return soon(pr::scaled(HOLD).saturating_sub(held));
        }
        // A silent branch head is read again when its silence runs out.
        match self.history.quiet_for(now) {
            Some(quiet) if self.number.is_none() => {
                soon(pr::scaled(NO_CHECKS).saturating_sub(quiet))
            }
            _ => every,
        }
    }
}
fn sql(e: rusqlite::Error) -> String {
    e.to_string()
}
fn valid(row: rusqlite::Result<Watch>) -> Option<Watch> {
    row.map_err(|e| eprintln!("chasmd: invalid CI watch: {e}"))
        .ok()
}
fn decode(s: String) -> rusqlite::Result<Watch> {
    serde_json::from_str(&s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })
}
fn load(db: &Connection, id: &str) -> rusqlite::Result<Option<Watch>> {
    db.query_row("SELECT state FROM ci_watches WHERE session=?", [id], |r| {
        decode(r.get(0)?)
    })
    .optional()
}
/// Whether `session` watches CI, its checkout on the branch watched.
pub(crate) fn watching(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    let state: Option<String> = db
        .prepare_cached("SELECT state FROM ci_watches WHERE session=?")?
        .query_row([session], |r| r.get(0))
        .optional()?;
    Ok(state
        .and_then(|s| valid(decode(s)))
        .is_some_and(|w| w.current()))
}
/// Whether what `session` watches on CI is yet to wake its agent: it is
/// undecided, or its result wasn't told.
pub(crate) fn will_wake(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    let state: Option<String> = db
        .prepare_cached("SELECT state FROM ci_watches WHERE session=?")?
        .query_row([session], |r| r.get(0))
        .optional()?;
    let Some(w) = state.and_then(|s| valid(decode(s))) else {
        return Ok(false);
    };
    let h = &w.history;
    let undecided = h.snapshot.as_ref().is_none_or(|s| {
        s.rollup.is_none()
            || s.rollup == Some(Checks::Pending)
            || s.runs.iter().any(|r| r.state == Checks::Pending)
    });
    Ok(w.current()
        && (undecided
            || h.failures > 0
            || h.expected.is_some()
            || h.held_for(now_ms() as u64).is_some()
            || h.describe(&w.url(), w.success, false).is_some()))
}
pub fn watcher(db: &Connection, url: &str) -> Option<CiWatcher> {
    let w = db
        .query_row(
            "SELECT state FROM ci_watches WHERE url=? COLLATE NOCASE",
            [url],
            |r| decode(r.get(0)?),
        )
        .ok()?;
    Some(CiWatcher {
        session: w.session,
        generation: w.generation,
        interrupted: w.history.failures >= 3,
    })
}
fn notice(tx: &Connection, id: &str, text: String) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO ci_notices VALUES(?,?,?)",
        params![id, now_ms(), text],
    )?;
    Ok(())
}
fn cancel_queued(tx: &Connection, id: &str) -> rusqlite::Result<()> {
    let source = crate::prompts::source_text(&PromptSource::Chasm {
        reason: ChasmSource::Ci {},
    });
    tx.execute(
        "DELETE FROM prompts WHERE session_id=? AND source=? AND status='queued'",
        params![id, source],
    )?;
    Ok(())
}
pub fn stop(tx: &Connection, id: &str, generation: Option<&str>) -> rusqlite::Result<bool> {
    let url: Option<String> = tx
        .query_row(
            "DELETE FROM ci_watches WHERE session=?1 AND (?2 IS NULL OR generation=?2)
 RETURNING url",
            params![id, generation],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(url) = url {
        cancel_queued(tx, id)?;
        notice(tx, id, format!("Stopped watching CI · {url}"))?;
        Ok(true)
    } else {
        Ok(false)
    }
}
/// Ends the CI watch of `session`, which is archived, for
/// [`restore_session`] to bring back. Whether it was watching, rather than
/// paused on another branch.
pub(crate) fn hold_session(tx: &Connection, session: &str) -> rusqlite::Result<bool> {
    let state: Option<String> = tx
        .query_row(
            "SELECT state FROM ci_watches WHERE session=?",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    let Some(state) = state else {
        return Ok(false);
    };
    tx.execute(
        "INSERT OR REPLACE INTO ci_held VALUES(?,?)",
        [session, &state],
    )?;
    stop(tx, session, None)?;
    Ok(valid(decode(state)).is_some_and(|w| w.current()))
}

/// Brings back the CI watch the archive of `session` ended. Its target is
/// read at once. With the session's folder `gone`, or another session
/// watching the target since, it stays ended, and a notice says why.
pub(crate) fn restore_session(tx: &Connection, session: &str, gone: bool) -> rusqlite::Result<()> {
    let state: Option<String> = tx
        .query_row(
            "DELETE FROM ci_held WHERE session=? RETURNING state",
            [session],
            |r| r.get(0),
        )
        .optional()?;
    let Some(mut w) = state.and_then(|s| valid(decode(s))) else {
        return Ok(());
    };
    let url = w.url();
    if gone || !Path::new(&w.path).is_dir() {
        return notice(
            tx,
            session,
            format!("CI watch ended, its folder is gone · {url}"),
        );
    }
    if let Some(other) = watcher(tx, &url) {
        let text = format!("CI watch ended, {} watches it now · {url}", other.session);
        return notice(tx, session, text);
    }
    w.generation = ulid::Ulid::generate().to_string();
    w.restored = true;
    w.history.restart();
    save(tx, &w)?;
    notice(tx, session, format!("Watching CI again · {url}"))
}

/// Has the CI watches read again, and shown where they changed.
pub(crate) fn reread(shared: &Shared) {
    shared.publish(GlobalMsg::Ci);
    let _ = shared.publisher.prs.send(pr::PrMsg::Ci);
}
fn save(tx: &Connection, w: &Watch) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO ci_watches VALUES(?,?,?,?)
 ON CONFLICT(url) DO UPDATE SET session=excluded.session,
 generation=excluded.generation,state=excluded.state",
        params![
            w.url(),
            w.session.to_string(),
            w.generation,
            serde_json::to_string(w).expect("serializable watch")
        ],
    )?;
    Ok(())
}
fn branch(path: &str) -> Option<String> {
    let git = Path::new(path).join(".git");
    let dir = if git.is_file() {
        Path::new(path).join(
            std::fs::read_to_string(&git)
                .ok()?
                .trim()
                .strip_prefix("gitdir: ")?,
        )
    } else {
        git
    };
    Some(
        std::fs::read_to_string(dir.join("HEAD"))
            .ok()?
            .trim()
            .strip_prefix("ref: refs/heads/")?
            .into(),
    )
}
fn changed(shared: &Shared, id: &str) {
    shared.engine().control_changed(id);
    reread(shared);
}
pub(crate) fn tools(shared: &Shared, project: &ProjectId) -> Result<Tools, String> {
    let p = crate::profile::of_project(shared, project)?;
    if p.is_configured() {
        crate::worktree::profile_tools(&p)
    } else {
        Ok(Tools::inherit())
    }
}
/// A read of a pull request or an ordinary branch watch.
fn plain(snapshot: Snapshot) -> Reading {
    Reading {
        snapshot,
        attempt: None,
        unrun: Default::default(),
        earlier: Default::default(),
    }
}
fn status(w: &Watch) -> String {
    let paused = !w.current();
    format!(
        "Watcher {} · success {}{}{}\n{}",
        w.session,
        w.success,
        if paused { " · paused" } else { "" },
        if w.history.failures >= 3 {
            " · interrupted"
        } else if w.history.failures > 0 {
            " · last known"
        } else {
            ""
        },
        w.history
            .describe(&w.url(), w.success, true)
            .unwrap_or_default()
    )
}

pub fn listed(
    shared: &Shared,
    project: &ProjectId,
    paths: &[(String, Option<String>)],
) -> rusqlite::Result<()> {
    let missing = {
        let db = shared.db();
        db.prepare("SELECT state FROM ci_watches")?
            .query_map([], |r| decode(r.get(0)?))?
            .filter_map(valid)
            .filter(|w| &w.project == project && !paths.iter().any(|(path, _)| *path == w.path))
            .collect::<Vec<_>>()
    };
    // The filesystem is asked without the database held.
    let gone = missing
        .into_iter()
        .filter(|w| matches!(Path::new(&w.path).try_exists(), Ok(false)))
        .collect::<Vec<_>>();
    if gone.is_empty() {
        return Ok(());
    }
    let mut db = shared.db();
    let tx = db.transaction()?;
    let mut stopped = Vec::new();
    for w in gone {
        if stop(&tx, &w.session.to_string(), Some(&w.generation))? {
            stopped.push(w);
        }
    }
    tx.commit()?;
    drop(db);
    for w in stopped {
        changed(shared, &w.session.to_string());
    }
    Ok(())
}

pub fn command(shared: &Arc<Shared>, session: SessionId, cmd: CiCommand) -> Result<String, String> {
    let id = session.to_string();
    let (target, head, success, after, takeover) = match cmd {
        CiCommand::Status => {
            return Ok(load(&shared.db(), &id)
                .map_err(sql)?
                .as_ref()
                .map(status)
                .unwrap_or_else(|| "Not watching CI".into()));
        }
        CiCommand::Stop { generation } => {
            let mut db = shared.db();
            let tx = db.transaction().map_err(sql)?;
            if !stop(&tx, &id, generation.as_deref()).map_err(sql)? {
                return Err("no matching CI watch".into());
            }
            tx.commit().map_err(sql)?;
            drop(db);
            changed(shared, &id);
            return Ok("Stopped watching CI".into());
        }
        CiCommand::Watch {
            head,
            success,
            after_run,
            takeover,
        } => (None, head, success, after_run, takeover),
        CiCommand::WatchTarget {
            target,
            dir,
            head,
            success,
            after_run,
            takeover,
        } => (Some((target, dir)), head, success, after_run, takeover),
    };
    let head = head.map(|h| h.to_ascii_lowercase());
    if head
        .as_ref()
        .is_some_and(|s| s.len() != 40 || !s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("expected a full 40-digit SHA".into());
    }
    let cwd = crate::session_row::cwd(&shared.db(), &id).map_err(sql)?;
    let initial = load(&shared.db(), &id)
        .map_err(sql)?
        .map(|w| (w.generation, w.revision));
    let home = chasm_core::os::canonicalize(cwd).map_err(|e| e.to_string())?;
    let (target, cwd) = match target {
        Some((target, dir)) => {
            let dir = chasm_core::os::canonicalize(&dir).map_err(|e| format!("{dir}: {e}"))?;
            (Some(target), dir)
        }
        None => (None, home.clone()),
    };
    let catalog = Catalog::load(&Tools::inherit(), Path::new(&cwd)).map_err(|e| e.to_string())?;
    let path = catalog
        .checkout_at(&cwd)
        .ok_or("no worktree")?
        .path
        .to_string_lossy()
        .into_owned();
    let local = match &target {
        Some(CiTarget::Branch { name }) => name.clone(),
        Some(_) => String::new(),
        None => branch(&path).ok_or(
            "detached HEAD: name what to watch with --branch NAME, --tag NAME or --run ID",
        )?,
    };
    let selected = chasm_worktree::config::current(
        &cwd,
        Path::new(&path),
        &catalog.project.root,
        &shared.settings.config().worktree.defaults,
    )?;
    let stored = |git_dir: &Path| {
        shared.db().query_row(
            "SELECT project_id FROM projects WHERE common_git_dir=?",
            [git_dir.to_string_lossy()],
            |r| Ok(ProjectId(r.get(0)?)),
        )
    };
    let project = match stored(&catalog.project.git_dir) {
        // A separate clone is read with the accounts of the session's project.
        Err(rusqlite::Error::QueryReturnedNoRows) if target.is_some() => {
            let own = Catalog::load(&Tools::inherit(), &home).map_err(|e| e.to_string())?;
            stored(&own.project.git_dir)
        }
        found => found,
    }
    .map_err(sql)?;
    let tools = tools(shared, &project)?;
    let refs = Refs::read(
        &tools,
        shared.settings.hosts(),
        Path::new(&path),
        pr::REFS_TIMEOUT,
    )?;
    let gh = pr::gh_bin();
    let reader = WatchReader {
        tools: &tools,
        gh: &gh,
        timeout: pr::GH_TIMEOUT,
    };
    // An open pull request wins; without one, the branch it would come
    // from. A default branch has no pull request lookup: the branch it
    // pushes to is watched.
    // A named target is in the checkout's repository.
    let (base, number, remote_branch) = if target.is_some() {
        let repo = refs
            .home()
            .ok_or_else(|| format!("{path} has no origin or only remote on GitHub"))?;
        (repo, None, local.clone())
    } else {
        match refs.target(&local) {
            Some(t) => match reader.discover(&t.lookup)? {
                Some((base, n)) => (base, Some(n), t.lookup.branch),
                None => (t.lookup.head, None, t.lookup.branch),
            },
            None => {
                let (repo, name) = refs.pushed(&local).ok_or("no GitHub branch target")?;
                (repo, None, name)
            }
        }
    };
    let url = url(&base, number, &remote_branch, target.as_ref());
    let before = watcher(&shared.db(), &url);
    let owner = before.as_ref().map(|w| w.session);
    if let Some(other) = owner.filter(|o| *o != session) {
        if takeover.as_deref() != Some(&other.to_string()) {
            return Err(format!("CI watched by {other}, use --takeover {other}"));
        }
    } else if takeover.is_some() {
        return Err("watch owner changed".into());
    }
    let reading = match &target {
        Some(t) => reader
            .follow(&base, &named(t))?
            .ok_or_else(|| format!("no {} in {base} on GitHub", label(t)))?,
        None => plain(
            reader
                .snapshot(&base, &subject(number, &remote_branch))?
                .ok_or(match number {
                    Some(_) => "pull request closed",
                    None => "branch not on GitHub",
                })?,
        ),
    };
    if let Some(head) = head.as_ref().filter(|h| **h != reading.snapshot.head) {
        let known = Local {
            tools: &tools,
            dir: Path::new(&path),
            refs: &refs,
            // A pull request's branch can be a fork's.
            repo: &refs
                .target(&local)
                .filter(|_| target.is_none())
                .map_or(base.clone(), |t| t.lookup.head),
            timeout: pr::REFS_TIMEOUT,
        };
        let shown = &reading.snapshot.head;
        let awaited = match &target {
            Some(CiTarget::Run { .. }) => false,
            Some(CiTarget::Tag { name }) => known.tag(name).as_ref() == Some(head),
            Some(CiTarget::Branch { .. }) | None => {
                known.awaits(&remote_branch, &local, head, shown)
            }
        };
        if !awaited {
            let followed = match &target {
                Some(t) => format!("{} is at {shown}", label(t)),
                None => format!(
                    "this watch would follow {url}, from the branch {path} has \
                     checked out, which is at {shown}"
                ),
            };
            let mut options = known.suggest(head);
            if options.is_empty() {
                options.push("--branch NAME, --tag NAME".into());
            }
            return Err(format!(
                "not watching: {followed}, not {head}. Name what to watch: {} or --run ID",
                options.join(", ")
            ));
        }
    }
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql)?;
    if watcher(&tx, &url).map(|w| w.generation) != before.map(|w| w.generation)
        || target.is_none() && branch(&path) != Some(local.clone())
        || crate::disposition::is_archived(&tx, &id).map_err(sql)?
    {
        return Err("watch or session changed during signup".into());
    }
    let existing = load(&tx, &id).map_err(sql)?;
    if existing
        .as_ref()
        .map(|w| (w.generation.clone(), w.revision))
        != initial
    {
        return Err("watch changed during signup".into());
    }
    if existing
        .as_ref()
        .is_some_and(|w| owner != Some(session) || w.target != target)
    {
        return Err("already watching another target, unwatch first".into());
    }
    if existing
        .as_ref()
        .is_some_and(|w| w.path != path || w.branch != local || w.project != project)
        && target.is_none()
    {
        return Err("watch paused on another branch".into());
    }
    let mut w = existing.unwrap_or_else(|| Watch {
        session,
        project,
        git_dir: catalog.project.git_dir,
        remote_branch,
        revision: 0,
        path: match &target {
            Some(_) => home.to_string_lossy().into_owned(),
            None => path,
        },
        branch: match &target {
            Some(_) => String::new(),
            None => local,
        },
        base,
        number,
        target,
        generation: String::new(),
        success: selected.project.notify_success,
        restored: false,
        history: History::default(),
    });
    if !w.current() {
        return Err("checkout changed during signup".into());
    }
    w.generation = ulid::Ulid::generate().to_string();
    if let Some(s) = success {
        w.success = s
    }
    if let Some(h) = head {
        w.history.expect(h)
    } else {
        w.history.expected = None;
        w.history.expired = false
    }
    if w.target.is_some() {
        w.follow(reading, after)?;
        w.history.ack();
    } else {
        w.history.observe(reading.snapshot, true, after)?;
    }
    // Starts the silence timer of a head without checks.
    w.history.silent(now_ms() as u64);
    let other = owner.filter(|o| *o != session);
    if let Some(old) = other {
        cancel_queued(&tx, &old.to_string()).map_err(sql)?;
        let text = format!("CI watch transferred from {old} to {id} · {url}");
        notice(&tx, &old.to_string(), text.clone()).map_err(sql)?;
        notice(&tx, &id, text).map_err(sql)?;
    } else if owner.is_none() {
        notice(&tx, &id, format!("Watching CI · {url}")).map_err(sql)?
    }
    save(&tx, &w).map_err(sql)?;
    tx.commit().map_err(sql)?;
    drop(db);
    changed(shared, &id);
    if let Some(old) = other {
        shared.engine().control_changed(&old.to_string())
    }
    Ok(status(&w))
}

struct Deadline {
    project: ProjectId,
    remote: String,
    read: Instant,
    retry: Option<Instant>,
    /// Its checkout was on another branch when last looked at.
    paused: bool,
}

#[derive(Default)]
pub struct Polls {
    due: HashMap<String, Deadline>,
    started: bool,
}

impl Polls {
    pub fn next(&self) -> Option<Instant> {
        self.due
            .values()
            .map(|d| d.retry.map_or(d.read, |r| r.min(d.read)))
            .min()
    }
    pub fn pushed(&mut self, project: &ProjectId, branch: &str, now: Instant) {
        for d in self.due.values_mut() {
            if &d.project == project && d.remote == branch {
                d.read = now + pr::scaled(pr::PUSH_DELAY);
                d.retry = None;
            }
        }
    }

    pub fn pass(&mut self, shared: &Arc<Shared>, db: &Connection) -> Result<(), String> {
        let watches = db
            .prepare("SELECT state FROM ci_watches")
            .map_err(sql)?
            .query_map([], |r| decode(r.get(0)?))
            .map_err(sql)?
            .filter_map(valid)
            .collect::<Vec<_>>();
        let old = self.due.len();
        self.due
            .retain(|g, _| watches.iter().any(|w| w.generation == *g));
        if old != self.due.len() {
            shared.publish(GlobalMsg::Ci)
        }
        let mut batches: HashMap<(ProjectId, Repo, bool), Vec<Watch>> = HashMap::new();
        let now = Instant::now();
        let retry = pr::scaled(pr::PUSH_DELAY);
        for mut w in watches {
            let paused = !w.current();
            let d = self
                .due
                .entry(w.generation.clone())
                .or_insert_with(|| Deadline {
                    project: w.project.clone(),
                    remote: w.remote_branch.clone(),
                    read: if self.started && !w.restored {
                        now + w.interval()
                    } else {
                        now
                    },
                    retry: None,
                    paused,
                });
            // The session's row shows only a watch that isn't paused.
            if std::mem::replace(&mut d.paused, paused) != paused {
                shared.engine().control_changed(&w.session.to_string());
            }
            if d.read > now && d.retry.is_none_or(|at| at > now) {
                continue;
            }
            if paused {
                d.read = now + retry;
                d.retry = None;
                continue;
            }
            if w.history.expired {
                d.read = now + retry;
                let text = w.history.describe(&w.url(), w.success, false);
                commit(shared, &mut w, None, None, text.as_deref()).map_err(sql)?;
                continue;
            }
            if d.read > now {
                d.retry = Some(now + retry);
                let id = w.session.to_string();
                let Ok(live) = shared.engine().live(&id) else {
                    continue;
                };
                if queued(db, &id).map_err(sql)?
                    || !crate::schedule::ready(shared, db, &id, &live, now_ms()).map_err(sql)?
                {
                    continue;
                }
            }
            d.retry = None;
            d.read = now + retry;
            batches
                .entry((w.project.clone(), w.base.clone(), w.target.is_some()))
                .or_default()
                .push(w);
        }
        self.started = true;
        for ((project, base, explicit), mut watches) in batches {
            let tools = tools(shared, &project);
            // Named targets are read one at a time.
            for batch in watches.chunks_mut(if explicit { 1 } else { pr::BATCH }) {
                let results = match &tools {
                    Ok(tools) => {
                        let gh = pr::gh_bin();
                        let reader = WatchReader {
                            tools,
                            gh: &gh,
                            timeout: pr::GH_TIMEOUT,
                        };
                        match batch {
                            [
                                Watch {
                                    target: Some(target),
                                    ..
                                },
                            ] => vec![reader.follow(&base, &named(target))],
                            _ => {
                                let subjects = batch.iter().map(Watch::subject).collect::<Vec<_>>();
                                (reader.batch(&base, &subjects).into_iter())
                                    .map(|r| r.map(|s| s.map(plain)))
                                    .collect()
                            }
                        }
                    }
                    Err(e) => vec![Err(e.clone()); batch.len()],
                };
                for (w, result) in batch.iter_mut().zip(results) {
                    let mut closed = None;
                    let mut last = None;
                    match result {
                        Ok(Some(r)) => {
                            w.restored = false;
                            if w.target.is_some() {
                                w.follow(r, None)?;
                            } else {
                                w.history.observe(r.snapshot, false, None)?;
                            }
                            last = w.silenced().map(|text| (text, "no checks"));
                        }
                        Err(_) => w.history.failures = w.history.failures.saturating_add(1),
                        Ok(None) => {
                            last = (w.gone().filter(|_| !w.restored))
                                .map(|text| (text, "its target left GitHub"));
                            closed = last.is_none().then_some(match w.number {
                                Some(_) => "the pull request was closed or merged",
                                None => "its target is no longer on GitHub",
                            });
                        }
                    }
                    let (pending, finish) = match last {
                        Some((text, why)) => (Some(text), Some(why)),
                        None => (w.history.describe(&w.url(), w.success, false), None),
                    };
                    let delivered =
                        commit(shared, w, closed, finish, pending.as_deref()).map_err(sql)?;
                    let d = self.due.get_mut(&w.generation).expect("scheduled watch");
                    let now = Instant::now();
                    d.read = now + w.interval();
                    if pending.is_some() && !delivered {
                        d.retry = Some(now + retry)
                    }
                }
            }
        }
        Ok(())
    }
}

fn queued(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM prompts WHERE session_id=?1 AND status='queued')
 OR EXISTS(SELECT 1 FROM outbox WHERE session_id=?1 AND status='pending'
 AND kind IN ('user','raw'))",
        [id],
        |r| r.get(0),
    )
}

/// Delivers `prompt` and saves `w`. The watch ends for the reason `closed`, or once
/// the prompt is delivered after a head mismatch or for the reason `finish`.
fn commit(
    shared: &Arc<Shared>,
    w: &mut Watch,
    closed: Option<&str>,
    finish: Option<&str>,
    prompt: Option<&str>,
) -> rusqlite::Result<bool> {
    let id = w.session.to_string();
    let mark = crate::idle_stop::writes_mark(&shared.db(), &id)?;
    let live = prompt.and_then(|_| shared.engine().live(&id).ok());
    let mut db = shared.db();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(old) = load(&tx, &id)? else {
        return Ok(false);
    };
    if old.generation != w.generation || old.revision != w.revision || !w.current() {
        return Ok(false);
    }
    let now = now_ms();
    let mut delivered = false;
    if closed.is_none()
        && let (Some(text), Some(live)) = (prompt, live)
        && shared.state().session_blockers(&id).is_empty()
        && !shared.resuming(&id)
        && crate::idle_stop::writes_mark(&tx, &id)? == mark
        && !queued(&tx, &id)?
        && crate::schedule::ready(shared, &tx, &id, &live, now)?
    {
        let source = PromptSource::Chasm {
            reason: ChasmSource::Ci {},
        };
        let prompt = crate::command::SystemPrompt {
            session: w.session,
            action_id: ActionId(ulid::Ulid::generate()),
            text,
            source: &source,
            mode: chasm_protocol::SendMode::Queue,
        };
        if crate::command::queue_system_prompt(
            &tx,
            &shared.settings.config(),
            &shared.paths,
            &live,
            now,
            prompt,
        )?
        .is_ok()
        {
            w.history.ack();
            delivered = true;
        }
    }
    let ended = closed.is_some() || delivered && (w.history.expired || finish.is_some());
    if ended {
        if delivered {
            tx.execute("DELETE FROM ci_watches WHERE session=?", [&id])?;
            let why = finish.unwrap_or("head mismatch");
            notice(&tx, &id, format!("CI watch ended after {why}"))?;
        } else if let Some(why) = closed {
            tx.execute("DELETE FROM ci_watches WHERE session=?", [&id])?;
            cancel_queued(&tx, &id)?;
            notice(&tx, &id, format!("CI watch ended, {why} · {}", w.url()))?;
        }
    } else if old.history != w.history || old.restored != w.restored {
        w.revision += 1;
        save(&tx, w)?
    }
    tx.commit()?;
    drop(db);
    if ended || old.history.failures != w.history.failures {
        shared.publish(GlobalMsg::Ci)
    }
    if ended || delivered {
        shared.engine().control_changed(&id)
    }
    if delivered {
        shared.poke(&id)
    }
    Ok(delivered)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn user_prompts_take_priority_until_written() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE prompts(session_id,status);
 CREATE TABLE outbox(session_id,status,kind);
 INSERT INTO prompts VALUES('s','queued');",
        )
        .unwrap();
        assert!(queued(&db, "s").unwrap());
        assert!(!queued(&db, "other").unwrap());
        db.execute_batch(
            "UPDATE prompts SET status='sent';
 INSERT INTO outbox VALUES('s','pending','user');",
        )
        .unwrap();
        assert!(queued(&db, "s").unwrap());
        db.execute_batch("UPDATE outbox SET status='written'")
            .unwrap();
        assert!(!queued(&db, "s").unwrap());
    }
    #[test]
    fn stop_cancels_only_queued_ci_prompts() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE ci_watches(session,generation,url);
 CREATE TABLE ci_notices(session,at_ms,text);
 CREATE TABLE prompts(session_id,source,status);
 INSERT INTO ci_watches VALUES('s','g','url');
 INSERT INTO prompts VALUES('s',NULL,'queued');",
        )
        .unwrap();
        let source = crate::prompts::source_text(&PromptSource::Chasm {
            reason: ChasmSource::Ci {},
        });
        db.execute(
            "INSERT INTO prompts VALUES('s',?1,'queued'),('s',?1,'sent')",
            [source],
        )
        .unwrap();
        assert!(stop(&db, "s", Some("g")).unwrap());
        assert_eq!(
            db.query_row("SELECT count(*) FROM prompts", [], |r| r.get::<_, usize>(0))
                .unwrap(),
            2
        );
    }
    #[test]
    fn tracked_remote_push_respects_delay() {
        let project = ProjectId("p".into());
        let now = Instant::now();
        let mut polls = Polls::default();
        let later = now + Duration::from_secs(120);
        polls.due.insert(
            "g".into(),
            Deadline {
                project: project.clone(),
                remote: "review".into(),
                read: later,
                retry: None,
                paused: false,
            },
        );
        polls.pushed(&project, "feature", now);
        assert_eq!(polls.next(), Some(later));
        polls.pushed(&project, "review", now);
        assert_eq!(polls.next(), Some(now + pr::scaled(pr::PUSH_DELAY)));
    }
    #[test]
    fn previous_release_watches_decode_as_pull_requests() {
        let mut w = serde_json::json!({
            "generation":"g","session":"01MA7X53FMW4S64GQQ6MWF0YP9","project":"p",
            "git_dir":"/r/.git","remote_branch":"topic","revision":1,"path":"/r",
            "branch":"topic","base":{"host":"github.com","owner":"a","name":"b"},
            "number":7,"success":false,"history":History::default()
        });
        w["history"].as_object_mut().unwrap().remove("quiet");
        let w = decode(w.to_string()).unwrap();
        assert_eq!(w.url(), "https://github.com/a/b/pull/7");
        assert_eq!(w.subject(), Subject::Pull(7));
        assert_eq!(w.target, None);
        assert_eq!(w.history, History::default());
    }
    #[test]
    fn replacement_checkout_is_not_the_original() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("tree");
        std::fs::create_dir_all(path.join(".git")).unwrap();
        std::fs::write(path.join(".git/HEAD"), "ref: refs/heads/main").unwrap();
        assert_eq!(branch(path.to_str().unwrap()).as_deref(), Some("main"));
        assert!(!crate::publish::catalog::checks_out(
            &path,
            &tmp.path().join("original")
        ));
    }
}
