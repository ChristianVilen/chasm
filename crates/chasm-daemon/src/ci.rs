//! A watch belongs to one session and one immutable target URL: the open
//! pull request of the checkout's branch, else the GitHub branch it pushes
//! to. Either follows its head commit as it moves. A branch watch ends with
//! a report once its head shows no checks for [`NO_CHECKS`], as when every
//! workflow runs only on pull requests.
//! The last complete snapshot minus acknowledged attempts is the pending set.
mod model;
use crate::{
    Shared, now_ms,
    publish::{global::GlobalMsg, pr},
};
use chasm_catalog::{
    Catalog, Tools,
    github::{Checks, Refs, Repo, Subject, WatchReader},
};
use chasm_model::{ActionId, ChasmSource, PromptSource, SessionId};
use chasm_protocol::{CiCommand, CiWatcher, ProjectId};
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
    success: bool,
    history: History,
}

/// How long a branch head may show no checks before its watch ends.
const NO_CHECKS: Duration = Duration::from_secs(5 * 60);

fn url(base: &Repo, number: Option<u64>, branch: &str) -> String {
    match number {
        Some(n) => base.pull_url(n),
        None => base.branch_url(branch),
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
        url(&self.base, self.number, &self.remote_branch)
    }
    fn subject(&self) -> Subject {
        subject(self.number, &self.remote_branch)
    }
    /// The report that ends a branch watch whose head has shown no checks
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
        // A silent branch head is read again when its silence runs out.
        match self.history.quiet_for(now_ms() as u64) {
            Some(quiet) if self.number.is_none() => every.min(
                pr::scaled(NO_CHECKS)
                    .saturating_sub(quiet)
                    .max(pr::scaled(pr::PUSH_DELAY)),
            ),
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
    shared.publish(GlobalMsg::Ci);
    let _ = shared.publisher.prs.send(pr::PrMsg::Ci);
}
fn tools(shared: &Shared, project: &ProjectId) -> Result<Tools, String> {
    let p = crate::profile::of_project(shared, project)?;
    if p.is_configured() {
        crate::worktree::profile_tools(&p)
    } else {
        Ok(Tools::inherit())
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
    let (head, success, after, takeover) = match cmd {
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
        } => (head, success, after_run, takeover),
    };
    if head
        .as_ref()
        .is_some_and(|s| s.len() != 40 || !s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("expected a full 40-digit SHA".into());
    }
    let cwd: String = shared
        .db()
        .query_row("SELECT cwd FROM sessions WHERE session_id=?", [&id], |r| {
            r.get(0)
        })
        .map_err(sql)?;
    let initial = load(&shared.db(), &id)
        .map_err(sql)?
        .map(|w| (w.generation, w.revision));
    let cwd = chasm_core::os::canonicalize(cwd).map_err(|e| e.to_string())?;
    let catalog = Catalog::load(&Tools::inherit(), Path::new(&cwd)).map_err(|e| e.to_string())?;
    let path = catalog
        .checkout_at(&cwd)
        .ok_or("no worktree")?
        .path
        .to_string_lossy()
        .into_owned();
    let local = branch(&path).ok_or("detached HEAD")?;
    let selected = chasm_worktree::config::current(
        &cwd,
        Path::new(&path),
        &catalog.project.root,
        &shared.settings.config().worktree.defaults,
    )?;
    let project = shared
        .db()
        .query_row(
            "SELECT project_id FROM projects WHERE common_git_dir=?",
            [catalog.project.git_dir.to_string_lossy()],
            |r| Ok(ProjectId(r.get(0)?)),
        )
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
    let (base, number, remote_branch) = match refs.target(&local) {
        Some(t) => match reader.discover(&t.lookup)? {
            Some((base, n)) => (base, Some(n), t.lookup.branch),
            None => (t.lookup.head, None, t.lookup.branch),
        },
        None => {
            let (repo, name) = refs.pushed(&local).ok_or("no GitHub branch target")?;
            (repo, None, name)
        }
    };
    let subject = subject(number, &remote_branch);
    let url = url(&base, number, &remote_branch);
    let before = watcher(&shared.db(), &url);
    let owner = before.as_ref().map(|w| w.session);
    if let Some(other) = owner.filter(|o| *o != session) {
        if takeover.as_deref() != Some(&other.to_string()) {
            return Err(format!("CI watched by {other}, use --takeover {other}"));
        }
    } else if takeover.is_some() {
        return Err("watch owner changed".into());
    }
    let snapshot = reader.snapshot(&base, &subject)?.ok_or(match subject {
        Subject::Pull(_) => "pull request closed",
        Subject::Branch(_) => "branch not on GitHub",
    })?;
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql)?;
    if watcher(&tx, &url).map(|w| w.generation) != before.map(|w| w.generation)
        || branch(&path) != Some(local.clone())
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
    if existing.is_some() && owner != Some(session) {
        return Err("already watching another target, unwatch first".into());
    }
    if existing
        .as_ref()
        .is_some_and(|w| w.path != path || w.branch != local || w.project != project)
    {
        return Err("watch paused on another branch".into());
    }
    let mut w = existing.unwrap_or_else(|| Watch {
        session,
        project,
        git_dir: catalog.project.git_dir,
        remote_branch,
        revision: 0,
        path,
        branch: local,
        base,
        number,
        generation: String::new(),
        success: selected.project.notify_success,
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
        w.history.expect(h.to_ascii_lowercase())
    } else {
        w.history.expected = None;
        w.history.expired = false
    }
    w.history.observe(snapshot, true, after)?;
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
        let mut batches: HashMap<(ProjectId, Repo), Vec<Watch>> = HashMap::new();
        let now = Instant::now();
        let retry = pr::scaled(pr::PUSH_DELAY);
        for mut w in watches {
            let d = self
                .due
                .entry(w.generation.clone())
                .or_insert_with(|| Deadline {
                    project: w.project.clone(),
                    remote: w.remote_branch.clone(),
                    read: if self.started {
                        now + w.interval()
                    } else {
                        now
                    },
                    retry: None,
                });
            if d.read > now && d.retry.is_none_or(|at| at > now) {
                continue;
            }
            if !w.current() {
                d.read = now + retry;
                d.retry = None;
                continue;
            }
            if w.history.expired {
                d.read = now + retry;
                let text = w.history.describe(&w.url(), w.success, false);
                commit(shared, &mut w, false, false, text.as_deref()).map_err(sql)?;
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
                .entry((w.project.clone(), w.base.clone()))
                .or_default()
                .push(w);
        }
        self.started = true;
        for ((project, base), mut watches) in batches {
            let tools = tools(shared, &project);
            for batch in watches.chunks_mut(pr::BATCH) {
                let subjects = batch.iter().map(Watch::subject).collect::<Vec<_>>();
                let results = match &tools {
                    Ok(tools) => WatchReader {
                        tools,
                        gh: &pr::gh_bin(),
                        timeout: pr::GH_TIMEOUT,
                    }
                    .batch(&base, &subjects),
                    Err(e) => vec![Err(e.clone()); subjects.len()],
                };
                for (w, result) in batch.iter_mut().zip(results) {
                    let closed = matches!(result, Ok(None));
                    let mut silenced = None;
                    match result {
                        Ok(Some(s)) => {
                            w.history.observe(s, false, None)?;
                            silenced = w.silenced();
                        }
                        Err(_) => w.history.failures = w.history.failures.saturating_add(1),
                        Ok(None) => (),
                    }
                    let finish = silenced.is_some();
                    let pending =
                        silenced.or_else(|| w.history.describe(&w.url(), w.success, false));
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

/// Delivers `prompt` and saves `w`. The watch ends when `closed`, or once
/// the prompt is delivered after a head mismatch or when `finish`.
fn commit(
    shared: &Arc<Shared>,
    w: &mut Watch,
    closed: bool,
    finish: bool,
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
    if !closed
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
    let ended = closed || delivered && (w.history.expired || finish);
    if ended {
        if delivered {
            tx.execute("DELETE FROM ci_watches WHERE session=?", [&id])?;
            let why = if finish { "no checks" } else { "head mismatch" };
            notice(&tx, &id, format!("CI watch ended after {why}"))?;
        } else {
            stop(&tx, &id, None)?;
        }
    } else if old.history != w.history {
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
