//! Decides when each active watch runs its next check, and runs it.
//!
//! The [`crate::schedule`] deadline thread keeps the time for watches as for
//! heartbeats: the same wall-clock looks, hold-back after a sleep and
//! anchored slots ([`crate::schedule::next_slot`]). Each look claims the
//! due watches ([`store::claim`]) and runs every check on a thread of its
//! own, at most one per watch (its open claim, or its cancelled check not
//! yet stopped, keeps it from being claimed again) and [`GLOBAL`] at once. A check is the watch's own: it needs no
//! session, turn or prompt, so a busy parent never delays it.
//!
//! A check commits through [`store::finish`], which advances the watch to
//! its next slot after the commit time, so slots missed while it ran, while
//! the Mac slept or while chasmd was down collapse into one check. A watch
//! paused, stopped or replaced while its check runs no longer holds the
//! claim: the deadline thread's next wake cancels the check, which stops
//! its processes, and whatever it returns late commits nothing.

use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use chasm_protocol::{WatchRunOutcome, WatchStage};
use rusqlite::Connection;

use super::runner::{self, Failure, Scan};
use super::store::{self, Claim, Finished, Found, Outcome};
use crate::Shared;
use crate::schedule::TICK;

/// The most checks running at once.
pub(crate) const GLOBAL: usize = 2;

/// What the scheduler runs checks against: chasmd, or a fake in tests.
pub(crate) trait Host: Send + Sync + 'static {
    fn db(&self) -> MutexGuard<'_, Connection>;
    /// The checks running now.
    fn running(&self) -> &Running;
    /// Runs claimed check `claim` until it ends or `cancel` is set; `None`
    /// if it was cancelled.
    fn check(&self, claim: &Claim, cancel: &AtomicBool) -> Option<Outcome>;
    /// Publishes the sessions whose watches ended or paused when claimed.
    fn changed(&self, sessions: &[String]);
    /// Publishes what `claim` committed, read through `db`.
    fn committed(&self, db: &Connection, claim: &Claim, finished: &Finished);
    /// Wakes the deadline thread: a check ended, so another may start.
    fn wake(&self);
}

/// One running check.
struct Check {
    watch: String,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct Checks {
    /// By run ID: a cancelled check keeps its place until its thread ends.
    by_run: HashMap<i64, Check>,
    /// chasmd is stopping: no check starts.
    closed: bool,
}

/// The checks running now. Its lock is a leaf: nothing else is locked
/// while it is held, so it can be taken under the database's.
#[derive(Default)]
pub(crate) struct Running {
    checks: Mutex<Checks>,
    ended: Condvar,
    /// Held through a look, so two looks never claim past [`GLOBAL`].
    /// Taken before the database's lock.
    looking: Mutex<()>,
}

impl Running {
    fn lock(&self) -> MutexGuard<'_, Checks> {
        self.checks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts no more checks and cancels those running, stopping their
    /// processes. Returns their runs.
    fn close(&self) -> Vec<i64> {
        let mut checks = self.lock();
        checks.closed = true;
        for check in checks.by_run.values() {
            check.cancel.store(true, Ordering::Release);
        }
        checks.by_run.keys().copied().collect()
    }

    /// Waits until no check runs.
    fn wait_idle(&self) {
        let mut checks = self.lock();
        while !checks.by_run.is_empty() {
            checks = self.ended.wait(checks).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn end(&self, run: i64) {
        self.lock().by_run.remove(&run);
        self.ended.notify_all();
    }
}

/// The clock a pass and its checks read: the wall clock, or a fixed time.
#[derive(Clone, Copy)]
enum Now {
    Wall,
    At(i64),
}

impl Now {
    fn get(self) -> i64 {
        match self {
            Now::Wall => crate::now_ms(),
            Now::At(ms) => ms,
        }
    }
}

/// What a look did.
#[derive(Debug, PartialEq, Eq)]
struct Look {
    /// How long until the next look.
    next: Duration,
    started: usize,
    /// Every slot is taken.
    full: bool,
}

/// Stops checking for a clean stop of chasmd: starts no more checks,
/// cancels those running and closes their claims without penalty
/// ([`store::interrupt`]), so only a crash leaves a claim for
/// [`store::recover`] to count as failed. Waits for a look in progress, so
/// none claims after it, and for a commit in progress, so none commits a
/// check it cancels. Must not be called with the database's lock held.
pub(crate) fn stop<H: Host>(host: &H) {
    let running = host.running();
    let _looking = running.looking.lock().unwrap_or_else(|e| e.into_inner());
    let mut db = host.db();
    let runs = running.close();
    if runs.is_empty() {
        return;
    }
    if let Err(e) = store::interrupt(&mut db, &runs, crate::now_ms()) {
        eprintln!("chasmd: cannot close the watch checks running: {e}");
    }
}

/// One look at the watches as of now. Returns how long until the next look.
pub(crate) fn pass(shared: &Arc<Shared>) -> Result<Duration, String> {
    look(shared, Now::Wall).map(|l| l.next)
}

/// Looks at the watches as of `now`, with checks committing at `now`, and
/// waits for the checks running; again until nothing due is left waiting
/// for a slot. A check running already, as the clock's, is waited for and
/// its watch looked at again: it may be due once more.
pub(crate) fn run_due<H: Host>(host: &Arc<H>, now: i64) -> Result<(), String> {
    loop {
        let look = look(host, Now::At(now))?;
        if look.started == 0 && !look.full && host.running().lock().by_run.is_empty() {
            return Ok(());
        }
        host.running().wait_idle();
    }
}

/// Cancels the running checks whose claims no longer hold: their watch was
/// paused, stopped or replaced.
pub(crate) fn cancel_stale<H: Host>(host: &H) -> Result<(), String> {
    let running: Vec<(i64, Arc<AtomicBool>)> = (host.running().lock().by_run.iter())
        .map(|(run, check)| (*run, check.cancel.clone()))
        .collect();
    let db = host.db();
    for (run, cancel) in running {
        if !store::holds(&db, run).map_err(|e| e.to_string())? {
            cancel.store(true, Ordering::Release);
        }
    }
    Ok(())
}

/// Cancels the checks whose claims no longer hold, then claims due watches
/// up to [`GLOBAL`] running and starts their checks.
fn look<H: Host>(host: &Arc<H>, now: Now) -> Result<Look, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let running = host.running();
    let _looking = running.looking.lock().unwrap_or_else(|e| e.into_inner());
    cancel_stale(&**host)?;
    let busy = || -> Vec<String> {
        let checks = running.lock();
        checks.by_run.values().map(|c| c.watch.clone()).collect()
    };
    let mut started = 0;
    loop {
        let busy = {
            let checks = running.lock();
            if checks.closed {
                return Ok(Look {
                    next: TICK,
                    started,
                    full: false,
                });
            }
            if checks.by_run.len() >= GLOBAL {
                // A check ending wakes the thread; a due watch waiting for
                // a slot must not spin the clock.
                return Ok(Look {
                    next: TICK,
                    started,
                    full: true,
                });
            }
            checks
                .by_run
                .values()
                .map(|c| c.watch.clone())
                .collect::<Vec<_>>()
        };
        let at = now.get();
        let claimed = {
            let mut db = host.db();
            // Read first: claiming takes the write lock.
            if !store::next_due(&db, &busy)
                .map_err(sql)?
                .is_some_and(|due| due <= at)
            {
                break;
            }
            store::claim(&mut db, at, &busy).map_err(sql)?
        };
        host.changed(&claimed.changed);
        let Some(claim) = claimed.claim else {
            break;
        };
        let cancel = {
            let mut checks = running.lock();
            debug_assert!(!checks.closed, "stopping waits for the look");
            let cancel = Arc::new(AtomicBool::new(false));
            checks.by_run.insert(
                claim.run,
                Check {
                    watch: claim.watch.clone(),
                    cancel: cancel.clone(),
                },
            );
            cancel
        };
        started += 1;
        spawn(host, claim, cancel, now);
    }
    let next = store::next_due(&host.db(), &busy()).map_err(sql)?;
    let at = now.get();
    let until = next.map_or(TICK, |due| {
        Duration::from_millis(u64::try_from(due.saturating_sub(at).max(0)).unwrap_or(0))
    });
    Ok(Look {
        next: until.min(TICK),
        started,
        full: false,
    })
}

/// Ends a check's place in [`Running`] however its thread ends.
struct Ended<H: Host> {
    host: Weak<H>,
    run: i64,
}

impl<H: Host> Drop for Ended<H> {
    fn drop(&mut self) {
        if let Some(host) = self.host.upgrade() {
            host.running().end(self.run);
            host.wake();
        }
    }
}

/// Runs `claim`'s check on a thread of its own and commits it. A check
/// that can't start fails, closing its claim.
fn spawn<H: Host>(host: &Arc<H>, claim: Claim, cancel: Arc<AtomicBool>, now: Now) {
    let weak = Arc::downgrade(host);
    let claim = Arc::new(claim);
    let ran = thread::Builder::new()
        .name(format!("chasmd-watch-{}", claim.watch))
        .spawn({
            let claim = claim.clone();
            move || {
                let _ended = Ended {
                    host: weak.clone(),
                    run: claim.run,
                };
                let Some(host) = weak.upgrade() else {
                    return;
                };
                let outcome = panic::catch_unwind(AssertUnwindSafe(|| host.check(&claim, &cancel)))
                    .unwrap_or_else(|_| {
                        Some(Outcome::Failed {
                            stage: WatchStage::Lookup {},
                            reason: "the check crashed".into(),
                        })
                    });
                commit(&*host, &claim, outcome, now);
            }
        });
    if let Err(e) = ran {
        host.running().end(claim.run);
        let outcome = Outcome::Failed {
            stage: WatchStage::Lookup {},
            reason: format!("cannot start the check: {e}"),
        };
        commit(&**host, &claim, Some(outcome), now);
    }
}

/// Commits `claim`'s `outcome` and publishes it. A cancelled check commits
/// nothing: its claim was closed, or chasmd is stopping and [`stop`]
/// closes it.
fn commit<H: Host>(host: &H, claim: &Claim, outcome: Option<Outcome>, now: Now) {
    let Some(outcome) = outcome else {
        return;
    };
    let mut db = host.db();
    // Read after the lock: a slot that passed while waiting for it is past.
    let at = now.get();
    let finished = store::finish(&mut db, claim, outcome, at).or_else(|e| {
        eprintln!(
            "chasmd: watch {}: cannot commit its check: {e}",
            claim.watch
        );
        store::abandon(&mut db, claim, e.to_string(), at)
    });
    match finished {
        Ok(finished) => host.committed(&db, claim, &finished),
        Err(e) => eprintln!("chasmd: watch {}: cannot close its check: {e}", claim.watch),
    }
}

/// What a check's result commits as; `None` for a cancelled check.
fn outcome(result: Result<Scan, Failure>) -> Option<Outcome> {
    let failure = match result {
        Ok(scan) => {
            return Some(Outcome::Scan(
                scan.items
                    .into_iter()
                    .map(|i| Found {
                        key: i.key,
                        verdict: i.verdict,
                        summary: i.summary,
                        reason: i.reason,
                        link: i.link,
                    })
                    .collect(),
            ));
        }
        Err(failure) => failure,
    };
    let (stage, reason) = match failure.outcome {
        WatchRunOutcome::Cancelled {} | WatchRunOutcome::Interrupted {} => return None,
        WatchRunOutcome::Blocked { reason } if failure.pause.is_some() => {
            return Some(Outcome::Blocked(reason));
        }
        // A model's own `blocked` reply is an ordinary failure.
        WatchRunOutcome::Blocked { reason } => (WatchStage::Model {}, reason),
        WatchRunOutcome::Failed { stage, reason } => (stage, reason),
        WatchRunOutcome::TimedOut { stage } => match failure.pause {
            None => return Some(Outcome::TimedOut(stage)),
            Some(_) => (stage, "timed out".to_owned()),
        },
        WatchRunOutcome::Ok { .. } | WatchRunOutcome::Inconclusive { .. } => (
            WatchStage::Validate {},
            "a failed check reported a scan".to_owned(),
        ),
    };
    Some(match failure.pause {
        Some(pause) => Outcome::Halt {
            stage,
            reason,
            pause,
        },
        None => Outcome::Failed { stage, reason },
    })
}

impl Host for Shared {
    fn db(&self) -> MutexGuard<'_, Connection> {
        Shared::db(self)
    }

    fn running(&self) -> &Running {
        &self.watch_checks
    }

    fn check(&self, claim: &Claim, cancel: &AtomicBool) -> Option<Outcome> {
        let spec = match store::parse_spec(&claim.spec) {
            Ok(spec) => spec,
            Err(reason) => {
                return Some(Outcome::Failed {
                    stage: WatchStage::Lookup {},
                    reason,
                });
            }
        };
        let config = self.settings.config();
        let result = runner::prepare(&config, &spec, &self.paths.data_dir)
            .and_then(|check| runner::check(&check, Instant::now() + runner::DEADLINE, cancel));
        outcome(result)
    }

    fn changed(&self, sessions: &[String]) {
        crate::publish::publish_changed(self, sessions);
    }

    fn committed(&self, db: &Connection, claim: &Claim, finished: &Finished) {
        crate::publish::publish_committed(self, db, claim, finished);
    }

    fn wake(&self) {
        self.wake_schedule();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use chasm_protocol::{WatchKey, WatchPause};
    use serde_json::json;

    use super::*;

    const S: &str = "01JEB6Q8Z3M4N5P6Q7R8S9T001";
    const MIN: i64 = 60_000;
    const T0: i64 = 1_000_000;

    /// A host whose checks return `found`, waiting while `hold` is set.
    struct Fake {
        db: Mutex<Connection>,
        running: Running,
        hold: Mutex<bool>,
        release: Condvar,
        started: Mutex<Vec<String>>,
        /// Checks that saw their cancel flag when let go.
        cancelled: Mutex<Vec<String>>,
        committed: Mutex<Vec<Finished>>,
        wakes: AtomicUsize,
        /// Checks of this watch panic.
        panics: Mutex<Option<String>>,
    }

    impl Fake {
        fn new(dir: &tempfile::TempDir) -> Arc<Self> {
            let db = crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap();
            Arc::new(Fake {
                db: Mutex::new(db),
                running: Running::default(),
                hold: Mutex::new(false),
                release: Condvar::new(),
                started: Mutex::default(),
                cancelled: Mutex::default(),
                committed: Mutex::default(),
                wakes: AtomicUsize::new(0),
                panics: Mutex::default(),
            })
        }

        fn hold(&self, on: bool) {
            *self.hold.lock().unwrap() = on;
            self.release.notify_all();
        }

        fn started(&self) -> Vec<String> {
            self.started.lock().unwrap().clone()
        }

        fn wait_started(&self, n: usize) {
            let until = Instant::now() + Duration::from_secs(10);
            while self.started.lock().unwrap().len() < n {
                assert!(Instant::now() < until, "{n} checks didn't start");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn look(self: &Arc<Self>, now: i64) -> (Duration, usize) {
            let l = look(self, Now::At(now)).unwrap();
            (l.next, l.started)
        }

        fn query<T: rusqlite::types::FromSql>(&self, sql: &str) -> T {
            self.db
                .lock()
                .unwrap()
                .query_row(sql, [], |r| r.get(0))
                .unwrap()
        }
    }

    impl Host for Fake {
        fn db(&self) -> MutexGuard<'_, Connection> {
            self.db.lock().unwrap()
        }

        fn running(&self) -> &Running {
            &self.running
        }

        fn check(&self, claim: &Claim, cancel: &AtomicBool) -> Option<Outcome> {
            self.started.lock().unwrap().push(claim.watch.clone());
            if self.panics.lock().unwrap().as_ref() == Some(&claim.watch) {
                panic!("a check of {} panicked", claim.watch);
            }
            let mut hold = self.hold.lock().unwrap();
            while *hold {
                hold = self.release.wait(hold).unwrap();
            }
            if cancel.load(Ordering::Acquire) {
                self.cancelled.lock().unwrap().push(claim.watch.clone());
            }
            // Even a cancelled check answers, as a late worker would.
            Some(Outcome::Scan(vec![Found {
                key: WatchKey {
                    source: "tori".into(),
                    id: "1".into(),
                },
                verdict: Some(true),
                summary: "€70".into(),
                reason: "available".into(),
                link: None,
            }]))
        }

        fn changed(&self, _: &[String]) {}

        fn committed(&self, _: &Connection, _: &Claim, finished: &Finished) {
            self.committed.lock().unwrap().push(match finished {
                Finished::Committed { session, batch_id } => Finished::Committed {
                    session: session.clone(),
                    batch_id: *batch_id,
                },
                Finished::Stale => Finished::Stale,
            });
        }

        fn wake(&self) {
            self.wakes.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn setup() -> (tempfile::TempDir, Arc<Fake>) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake::new(&dir);
        fake.db()
            .execute(
                "INSERT INTO sessions (session_id, profile_id, cwd, created_at) \
                 VALUES (?1, 'default', '/w', 0)",
                [S],
            )
            .unwrap();
        (dir, fake)
    }

    fn start(fake: &Fake, id: &str, now: i64) {
        let spec = json!({
            "rev": 1,
            "profile": "default",
            "proposal": {
                "title": "Pikler triangles",
                "brief": "Only in Uusimaa.",
                "matches": "new listings",
                "trigger": { "New": {} },
                "lifetime": { "Ongoing": {} },
                "every_ms": MIN,
                "sources": [],
            },
            "executables": [],
        })
        .to_string();
        let db = fake.db();
        store::insert_draft(&db, id, S, &spec, now).unwrap();
        assert!(store::activate(&db, id, now).unwrap());
    }

    fn next_ms(fake: &Fake, id: &str) -> Option<i64> {
        fake.db()
            .query_row("SELECT next_ms FROM watches WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }

    fn results(fake: &Fake, id: &str) -> Vec<String> {
        let db = fake.db();
        let mut stmt = db
            .prepare("SELECT coalesce(result, 'open') FROM watch_runs WHERE watch = ?1 ORDER BY id")
            .unwrap();
        stmt.query_map([id], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| {
                let text = r.unwrap();
                serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|v| v.as_object()?.keys().next().cloned())
                    .unwrap_or(text)
            })
            .collect()
    }

    #[test]
    fn a_watch_checks_at_once_then_on_its_anchored_interval() {
        let (_dir, fake) = setup();
        start(&fake, "w", T0);
        run_due(&fake, T0).unwrap();
        assert_eq!(fake.started(), ["w"]);
        assert_eq!(next_ms(&fake, "w"), Some(T0 + MIN));
        // Not due yet: the look sleeps until the slot.
        assert_eq!(fake.look(T0 + 20_000), (Duration::from_secs(30), 0));
        assert_eq!(fake.look(T0 + 45_000), (Duration::from_secs(15), 0));
        // A check committed late in its slot keeps the anchor.
        run_due(&fake, T0 + MIN + 7_000).unwrap();
        assert_eq!(fake.started().len(), 2);
        assert_eq!(next_ms(&fake, "w"), Some(T0 + 2 * MIN));
    }

    #[test]
    fn running_the_due_checks_waits_for_one_running_already_then_runs_it_again() {
        let (_dir, fake) = setup();
        start(&fake, "w", T0);
        fake.hold(true);
        assert_eq!(fake.look(T0).1, 1);
        fake.wait_started(1);
        let due = thread::spawn({
            let fake = fake.clone();
            move || run_due(&fake, T0 + MIN).unwrap()
        });
        thread::sleep(Duration::from_millis(50));
        assert!(!due.is_finished());
        fake.hold(false);
        due.join().unwrap();
        assert_eq!(fake.started(), ["w", "w"]);
        assert_eq!(next_ms(&fake, "w"), Some(T0 + 2 * MIN));
    }

    #[test]
    fn slots_missed_in_a_sleep_collapse_into_one_check() {
        let (_dir, fake) = setup();
        start(&fake, "w", T0);
        run_due(&fake, T0).unwrap();
        run_due(&fake, T0 + 10 * MIN + 5_000).unwrap();
        assert_eq!(fake.started().len(), 2);
        assert_eq!(next_ms(&fake, "w"), Some(T0 + 11 * MIN));
        run_due(&fake, T0 + 10 * MIN + 6_000).unwrap();
        assert_eq!(fake.started().len(), 2);
    }

    #[test]
    fn after_a_restart_an_interrupted_check_runs_once_and_its_late_result_is_ignored() {
        let (dir, before) = setup();
        start(&before, "w", T0);
        before.hold(true);
        assert_eq!(before.look(T0).1, 1);
        before.wait_started(1);
        // chasmd stops with the check open; the next one recovers it.
        let after = Fake::new(&dir);
        let later = T0 + 5 * MIN + 1_000;
        assert_eq!(store::recover(&mut after.db(), later).unwrap(), 1);
        // A crash counts as a failed check, and its attempt stays counted.
        let counts: (i64, i64) = after
            .db()
            .query_row("SELECT failures, attempts FROM watches", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(counts, (1, 1));
        run_due(&after, later).unwrap();
        assert_eq!(after.started(), ["w"]);
        assert_eq!(next_ms(&after, "w"), Some(T0 + 6 * MIN));
        before.hold(false);
        before.running.wait_idle();
        assert_eq!(*before.committed.lock().unwrap(), [Finished::Stale]);
        assert_eq!(results(&after, "w"), ["Interrupted", "Ok"]);
    }

    #[test]
    fn a_clean_stop_during_a_check_is_no_failure_and_it_runs_once_after() {
        let (dir, mut fake) = setup();
        start(&fake, "w", T0);
        let mut later = T0;
        // More clean stops in a row than pause a watch for failures.
        for n in 0..store::PAUSE_AFTER + 1 {
            fake.hold(true);
            assert_eq!(fake.look(later).1, 1);
            fake.wait_started(1);
            stop(&*fake);
            let (failures, attempts): (i64, i64) = fake
                .db()
                .query_row("SELECT failures, attempts FROM watches", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap();
            // The attempt stays counted: its model call may have cost.
            assert_eq!((failures, attempts), (0, i64::from(n) + 1), "stop {n}");
            // Still due at its slot: nothing backed it off.
            assert!(next_ms(&fake, "w").is_some_and(|due| due <= later));
            fake.hold(false);
            fake.running.wait_idle();
            assert_eq!(*fake.committed.lock().unwrap(), [Finished::Stale]);

            fake = Fake::new(&dir);
            assert_eq!(store::recover(&mut fake.db(), later).unwrap(), 0);
            later += 5 * MIN + 1_000;
        }
        let state: String = fake.query("SELECT state FROM watches");
        assert_eq!(state, "active");
        run_due(&fake, later).unwrap();
        assert_eq!(fake.started(), ["w"]);
        let interrupted = vec!["Interrupted"; store::PAUSE_AFTER as usize + 1];
        assert_eq!(results(&fake, "w"), [interrupted, vec!["Ok"]].concat());
        assert!(next_ms(&fake, "w").is_some_and(|due| due > later));
    }

    #[test]
    fn a_busy_parent_neither_delays_a_check_nor_gets_a_prompt() {
        let (_dir, fake) = setup();
        fake.db()
            .execute(
                "INSERT INTO prompts (action_id, session_id, text, mode, status, queued_at) \
                 VALUES ('a', ?1, 'go on', 'queue', 'queued', 0)",
                [S],
            )
            .unwrap();
        start(&fake, "w", T0);
        run_due(&fake, T0).unwrap();
        assert_eq!(results(&fake, "w"), ["Ok"]);
        let prompts: i64 = fake.query("SELECT count(*) FROM prompts");
        assert_eq!(prompts, 1);
        let beats: i64 = fake.query("SELECT count(*) FROM schedules");
        assert_eq!(beats, 0);
    }

    #[test]
    fn one_check_runs_per_watch_and_two_at_once() {
        let (_dir, fake) = setup();
        for id in ["a", "b", "c"] {
            start(&fake, id, T0);
        }
        fake.hold(true);
        // Full, a due watch waits for a check to end rather than spin.
        assert_eq!(fake.look(T0), (TICK, 2));
        fake.wait_started(2);
        assert_eq!(fake.look(T0 + 5 * MIN), (TICK, 0));
        fake.hold(false);
        fake.running.wait_idle();
        let mut started = fake.started();
        started.sort();
        assert_eq!(started, ["a", "b"]);
        // Each running watch was claimed once, though its slot came again.
        assert_eq!(results(&fake, "a"), ["Ok"]);
        run_due(&fake, T0).unwrap();
        assert_eq!(fake.started()[2], "c");
    }

    #[test]
    fn pausing_a_running_check_cancels_it_and_drops_its_result() {
        let (_dir, fake) = setup();
        start(&fake, "w", T0);
        fake.hold(true);
        fake.look(T0);
        fake.wait_started(1);
        let paused = store::pause(&fake.db(), "w", &WatchPause::User {}, T0 + 1_000).unwrap();
        assert!(paused);
        fake.look(T0 + 1_000);
        fake.hold(false);
        fake.running.wait_idle();
        assert_eq!(*fake.cancelled.lock().unwrap(), ["w"]);
        assert_eq!(*fake.committed.lock().unwrap(), [Finished::Stale]);
        assert_eq!(results(&fake, "w"), ["Cancelled"]);
        let items: i64 = fake.query("SELECT count(*) FROM watch_items");
        assert_eq!(items, 0);
    }

    #[test]
    fn a_watch_resumed_while_its_cancelled_check_drains_waits_for_it() {
        let (_dir, fake) = setup();
        start(&fake, "a", T0);
        fake.hold(true);
        fake.look(T0);
        fake.wait_started(1);
        for id in ["b", "c"] {
            start(&fake, id, T0);
        }
        {
            let db = fake.db();
            assert!(store::pause(&db, "a", &WatchPause::User {}, T0).unwrap());
            assert!(store::resume(&db, "a", T0).unwrap());
        }
        // `a`'s old check still runs: `b` takes the free slot, not `a`.
        assert_eq!(fake.look(T0 + 1_000), (TICK, 1));
        fake.wait_started(2);
        let mut started = fake.started();
        started.sort();
        assert_eq!(started, ["a", "b"]);
        assert_eq!(fake.running.lock().by_run.len(), 2);
        // A pass with every slot taken still runs what is due once they end.
        fake.hold(false);
        run_due(&fake, T0 + 1_000).unwrap();
        let mut started = fake.started();
        started.sort();
        assert_eq!(started, ["a", "a", "b", "c"]);
        assert_eq!(*fake.cancelled.lock().unwrap(), ["a"]);
    }

    #[test]
    fn once_closed_no_check_starts_and_running_ones_are_cancelled() {
        let (_dir, fake) = setup();
        start(&fake, "a", T0);
        fake.hold(true);
        fake.look(T0);
        fake.wait_started(1);
        start(&fake, "b", T0);
        stop(&*fake);
        assert_eq!(fake.look(T0), (TICK, 0));
        fake.hold(false);
        fake.running.wait_idle();
        assert_eq!(fake.started(), ["a"]);
        assert_eq!(*fake.cancelled.lock().unwrap(), ["a"]);
    }

    #[test]
    fn a_check_that_panics_fails_and_frees_its_slot() {
        let (_dir, fake) = setup();
        *fake.panics.lock().unwrap() = Some("a".into());
        start(&fake, "a", T0);
        run_due(&fake, T0).unwrap();
        assert_eq!(results(&fake, "a"), ["Failed"]);
        assert!(fake.running.lock().by_run.is_empty());
        // Backed off, not stuck: it runs again two intervals on.
        *fake.panics.lock().unwrap() = None;
        run_due(&fake, T0 + 2 * MIN).unwrap();
        assert_eq!(results(&fake, "a"), ["Failed", "Ok"]);
    }

    #[test]
    fn check_failures_map_to_store_outcomes() {
        let fail = |result, pause| {
            outcome(Err(Failure {
                outcome: result,
                pause,
            }))
        };
        let stage = WatchStage::Lookup {};
        assert!(fail(WatchRunOutcome::Cancelled {}, None).is_none());
        let blocked = || WatchRunOutcome::Blocked {
            reason: "sign in".into(),
        };
        let pause = WatchPause::Blocked {
            detail: "sign in".into(),
        };
        assert!(matches!(
            fail(blocked(), Some(pause.clone())),
            Some(Outcome::Blocked(r)) if r == "sign in"
        ));
        assert!(matches!(
            fail(blocked(), None),
            Some(Outcome::Failed {
                stage: WatchStage::Model {},
                ..
            })
        ));
        assert!(matches!(
            fail(WatchRunOutcome::TimedOut { stage }, None),
            Some(Outcome::TimedOut(WatchStage::Lookup {}))
        ));
        let failed = || WatchRunOutcome::Failed {
            stage,
            reason: "exit 1".into(),
        };
        assert!(matches!(fail(failed(), None), Some(Outcome::Failed { .. })));
        assert!(matches!(
            fail(failed(), Some(pause)),
            Some(Outcome::Halt { .. })
        ));
        assert!(matches!(
            outcome(Ok(Scan::default())),
            Some(Outcome::Scan(found)) if found.is_empty()
        ));
    }
}
