//! Bounded worker pools for daemon request domains.
//!
//! Each pool bounds both its live worker threads and its waiting FIFO queue.
//! Workers start on demand up to `workers` and exit after sitting idle for
//! `idle_timeout`. Jobs never run inline on the submitting thread: when a pool
//! is saturated, shut down, or cannot spawn a worker, submission returns an
//! explicit [`SubmitError`] so callers answer the client immediately instead of
//! blocking a socket reader or silently dropping work.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How long an idle worker waits for more work before exiting.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// A unit of work run by a [`Pool`].
pub(crate) type Job = Box<dyn FnOnce() + Send>;

/// Why a [`Pool`] refused a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubmitError {
    /// Every worker is busy and the waiting queue is at capacity.
    Full,
    /// The pool has been shut down.
    Closed,
    /// No worker could be started to serve the job within queue bounds.
    SpawnFailed,
}

impl SubmitError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Full => "chasmd is busy; try again",
            Self::Closed => "chasmd is shutting down",
            Self::SpawnFailed => "chasmd cannot start a worker",
        }
    }
}

/// Runs jobs on at most `workers` threads, queuing at most `max_queue` waiting
/// jobs in FIFO order.
pub(crate) struct Pool {
    state: Mutex<PoolState>,
    wake: Condvar,
    workers: usize,
    max_queue: usize,
    idle_timeout: Duration,
    /// Its threads' name.
    name: &'static str,
    #[cfg(test)]
    fail_spawn: AtomicBool,
    #[cfg(test)]
    on_idle_timeout: Mutex<Option<Box<dyn FnMut() + Send>>>,
}

/// A queued entry: the work to run and an optional cancellation callback run
/// outside the pool mutex if [`Pool::shutdown`] discards the entry before it
/// starts.
struct Queued {
    run: Job,
    on_cancel: Option<Job>,
}

#[derive(Default)]
struct PoolState {
    waiting: VecDeque<Queued>,
    /// Live worker threads.
    running: usize,
    /// Workers currently executing a job (not parked in `wait_timeout`).
    active: usize,
    closed: bool,
}

impl Pool {
    pub(crate) fn new(workers: usize, max_queue: usize, name: &'static str) -> Self {
        Self::with_idle_timeout(workers, max_queue, IDLE_TIMEOUT, name)
    }

    fn with_idle_timeout(
        workers: usize,
        max_queue: usize,
        idle_timeout: Duration,
        name: &'static str,
    ) -> Self {
        assert!(workers > 0, "pool {name} must allow at least one worker");
        Self {
            state: Mutex::default(),
            wake: Condvar::new(),
            workers,
            max_queue,
            idle_timeout,
            name,
            #[cfg(test)]
            fail_spawn: AtomicBool::new(false),
            #[cfg(test)]
            on_idle_timeout: Mutex::default(),
        }
    }

    /// Submits `job` without blocking. Never runs `job` inline on the caller
    /// thread.
    pub(crate) fn try_submit(self: &Arc<Self>, job: Job) -> Result<(), SubmitError> {
        self.submit_inner(0, job, None)
    }

    /// Submits `job` with an `on_cancel` callback that runs outside the pool
    /// mutex if [`Self::shutdown`] discards the job before a worker starts it.
    /// Leaves at least `reserve` waiting slots free after admission. Neither
    /// `job` nor `on_cancel` runs if submission returns `Err`.
    pub(crate) fn try_submit_with_cancel(
        self: &Arc<Self>,
        reserve: usize,
        job: Job,
        on_cancel: Job,
    ) -> Result<(), SubmitError> {
        self.submit_inner(reserve, job, Some(on_cancel))
    }

    /// Submits `job` only if at least `reserve` waiting slots remain after it
    /// is admitted. Used for speculative background warming so it cannot fill
    /// a pool ahead of foreground requests.
    pub(crate) fn try_submit_reserved(
        self: &Arc<Self>,
        reserve: usize,
        job: Job,
    ) -> Result<(), SubmitError> {
        self.submit_inner(reserve, job, None)
    }

    fn submit_inner(
        self: &Arc<Self>,
        reserve: usize,
        job: Job,
        on_cancel: Option<Job>,
    ) -> Result<(), SubmitError> {
        let mut spawn_err = None;
        let result = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                Err(SubmitError::Closed)
            } else {
                let in_flight = state.active + state.waiting.len();
                let limit = self.workers.saturating_add(self.max_queue);
                if in_flight.saturating_add(reserve) >= limit {
                    Err(SubmitError::Full)
                } else {
                    let needed = in_flight + 1;
                    let mut ok = Ok(());
                    if needed > state.running && state.running < self.workers {
                        match self.spawn_worker() {
                            Ok(()) => {
                                state.running += 1;
                            }
                            Err(e) => {
                                spawn_err = Some(e);
                                // Only accept onto the queue if an existing
                                // live worker can drain it without exceeding
                                // `max_queue`.
                                if state.running == 0 || state.waiting.len() >= self.max_queue {
                                    ok = Err(SubmitError::SpawnFailed);
                                }
                            }
                        }
                    }
                    if ok.is_ok() {
                        state.waiting.push_back(Queued {
                            run: job,
                            on_cancel,
                        });
                        self.wake.notify_one();
                    }
                    ok
                }
            }
        };
        if let Some(e) = spawn_err {
            eprintln!("chasmd: cannot start a {} worker: {e}", self.name);
        }
        result
    }

    fn spawn_worker(self: &Arc<Self>) -> std::io::Result<()> {
        #[cfg(test)]
        if self.fail_spawn.load(Ordering::Acquire) {
            return Err(std::io::Error::other("injected spawn failure"));
        }
        let pool = self.clone();
        std::thread::Builder::new()
            .name(self.name.into())
            .spawn(move || pool.work())
            .map(|_| ())
    }

    /// Stops accepting new jobs, wakes all idle workers, and drops any queued
    /// jobs outside the pool mutex, running each queued job's cancellation
    /// callback so waiting clients receive an explicit error.
    pub(crate) fn shutdown(&self) {
        let dropped = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            let dropped = std::mem::take(&mut state.waiting);
            self.wake.notify_all();
            dropped
        };
        for queued in dropped {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                drop(queued.run);
            }));
            if let Some(cancel) = queued.on_cancel {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(cancel));
            }
        }
    }

    fn work(&self) {
        // Fallback guard for unexpected unwinds only; normal retirement
        // decrements `running` atomically under `self.state` and disarms this
        // guard so no submitter can ever enqueue a job for a retiring worker.
        struct WorkerGuard<'a> {
            pool: &'a Pool,
            armed: bool,
        }
        impl Drop for WorkerGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    let mut state = self.pool.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.running -= 1;
                    if state.running == 0 {
                        self.pool.wake.notify_all();
                    }
                }
            }
        }

        struct ActiveGuard<'a>(&'a Pool);
        impl Drop for ActiveGuard<'_> {
            fn drop(&mut self) {
                let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                state.active -= 1;
            }
        }

        let mut worker = WorkerGuard {
            pool: self,
            armed: true,
        };
        let retire_locked = |state: &mut PoolState, worker: &mut WorkerGuard<'_>| {
            state.running -= 1;
            worker.armed = false;
            if state.running == 0 {
                self.wake.notify_all();
            }
        };

        loop {
            let queued = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if state.closed {
                        retire_locked(&mut state, &mut worker);
                        return;
                    }
                    if let Some(queued) = state.waiting.pop_front() {
                        state.active += 1;
                        break queued;
                    }
                    let (guard, timeout) = self
                        .wake
                        .wait_timeout(state, self.idle_timeout)
                        .unwrap_or_else(|e| e.into_inner());
                    state = guard;
                    if state.closed {
                        retire_locked(&mut state, &mut worker);
                        return;
                    }
                    if let Some(queued) = state.waiting.pop_front() {
                        state.active += 1;
                        break queued;
                    }
                    if timeout.timed_out() {
                        retire_locked(&mut state, &mut worker);
                        drop(state);
                        #[cfg(test)]
                        if let Some(mut cb) = self.on_idle_timeout.lock().unwrap().take() {
                            cb();
                        }
                        return;
                    }
                }
            };
            let _active = ActiveGuard(self);
            drop(queued.on_cancel);
            // A job that panics loses only its own work, never the worker.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(queued.run)).is_err() {
                eprintln!("chasmd: a {} job panicked", self.name);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_workers_exit(&self, timeout: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + timeout;
        while state.running > 0 {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (guard, _) = self
                .wake
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner());
            state = guard;
        }
        true
    }
}

/// Queue slots reserved in [`Pools::ctl_lifecycle`] for `StopRun` ahead of
/// `Status` probes.
pub(crate) const LIFECYCLE_STOP_RESERVE: usize = 4;

/// All bounded request worker pools owned by [`crate::Shared`], partitioned by
/// latency and blocking dependencies so slow or re-entrant operations cannot
/// starve or deadlock unrelated traffic.
pub(crate) struct Pools {
    closed: AtomicBool,
    /// Diff, changed-file, rewind-preview, and best-effort neighbour warming.
    pub(crate) changes: Arc<Pool>,
    /// Worktree inspections, cleanup candidate scans, and checkout sizing.
    pub(crate) inspections: Arc<Pool>,
    /// Repository picker listings (bounds concurrent SQLite readers).
    pub(crate) repo_listings: Arc<Pool>,
    /// Ordinary read-only fetches (`PromptHistory`, `Heartbeats`, worktree
    /// queries, `SessionInfo`).
    pub(crate) fetches: Arc<Pool>,
    /// Subprocess and shim private RPC fetches (`StartModels`, `Mcp`).
    pub(crate) mcp: Arc<Pool>,
    /// Interactive consent fetches (`Interaction`); isolated from `mcp` because
    /// a provider waiting for consent can hold an MCP poll open.
    pub(crate) interactions: Arc<Pool>,
    /// Long-polling `FilesMoved` watches (25s); isolated from ordinary fetches
    /// with zero queue depth so a 25s wait never queues behind another.
    pub(crate) file_watches: Arc<Pool>,
    /// Short and medium `chasm ctl` requests, independent of fetch traffic.
    pub(crate) ctl: Arc<Pool>,
    /// `Request::RunScript` and `FetchReq::RunScript` executions; isolated from both `ctl` and
    /// `ctl_browser` because scripts can call back into `chasm ctl` or
    /// `chasm browser`, with zero queue depth so scripts never start after a
    /// client has timed out.
    pub(crate) ctl_scripts: Arc<Pool>,
    /// `Request::Browser` waits (up to 30s); isolated from `ctl` and
    /// `ctl_scripts` with zero queue depth so a 30s wait never queues past
    /// the client's 45s timeout.
    pub(crate) ctl_browser: Arc<Pool>,
    /// `BrowserCommand::Wait`, up to two minutes each; isolated from
    /// `ctl_browser` so that waits never hold up other browser calls.
    pub(crate) ctl_browser_wait: Arc<Pool>,
    /// `Request::Machines` waits for another machine's answer; isolated so
    /// that a slow machine holds up nothing else.
    pub(crate) ctl_machines: Arc<Pool>,
    /// `Request::Device`: each may wait for its device for minutes.
    pub(crate) ctl_device: Arc<Pool>,
    /// Essential lifecycle `chasm ctl` requests (`Status`, `StopRun`); isolated
    /// from ordinary `ctl` and reserves headroom for `StopRun` ahead of
    /// `Status` floods.
    pub(crate) ctl_lifecycle: Arc<Pool>,
    /// Bounded dispatch pool for due shim write retries so a stalled shim
    /// never delays retries for unrelated runs on the deadline timer thread.
    pub(crate) retries: Arc<Pool>,
}

impl Default for Pools {
    fn default() -> Self {
        Self {
            closed: AtomicBool::new(false),
            changes: Arc::new(Pool::new(crate::changes::WORKERS, 64, "chasmd-changes")),
            inspections: Arc::new(Pool::new(2, 32, "chasmd-inspect")),
            repo_listings: Arc::new(Pool::new(2, 16, "chasmd-repos")),
            fetches: Arc::new(Pool::new(6, 64, "chasmd-fetch")),
            mcp: Arc::new(Pool::new(4, 32, "chasmd-mcp")),
            interactions: Arc::new(Pool::new(2, 16, "chasmd-interaction")),
            file_watches: Arc::new(Pool::new(16, 0, "chasmd-files-moved")),
            ctl: Arc::new(Pool::new(8, 64, "chasmd-ctl")),
            ctl_scripts: Arc::new(Pool::new(4, 0, "chasmd-ctl-script")),
            ctl_browser: Arc::new(Pool::new(8, 0, "chasmd-ctl-browser")),
            ctl_browser_wait: Arc::new(Pool::new(32, 0, "chasmd-ctl-page-wait")),
            ctl_machines: Arc::new(Pool::new(16, 0, "chasmd-ctl-machines")),
            ctl_device: Arc::new(Pool::new(24, 0, "chasmd-ctl-device")),
            ctl_lifecycle: Arc::new(Pool::new(4, 16, "chasmd-ctl-life")),
            retries: Arc::new(Pool::new(4, 64, "chasmd-retry-kick")),
        }
    }
}

impl Pools {
    pub(crate) fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.changes.shutdown();
        self.inspections.shutdown();
        self.repo_listings.shutdown();
        self.fetches.shutdown();
        self.mcp.shutdown();
        self.interactions.shutdown();
        self.file_watches.shutdown();
        self.ctl.shutdown();
        self.ctl_scripts.shutdown();
        self.ctl_browser.shutdown();
        self.ctl_browser_wait.shutdown();
        self.ctl_machines.shutdown();
        self.ctl_device.shutdown();
        self.ctl_lifecycle.shutdown();
        self.retries.shutdown();
    }

    /// Lock-free shutdown check safe to call while holding unrelated locks
    /// (such as `Watches::state`).
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier, mpsc};
    use std::time::Duration;

    use super::{Pool, SubmitError};

    /// However many jobs are given within capacity, no more than `workers` run
    /// together, and every accepted one runs.
    #[test]
    fn runs_every_job_within_worker_bound() {
        const WORKERS: usize = 4;
        let pool = Arc::new(Pool::new(WORKERS, 3 * WORKERS, "test-bound"));
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let full = Arc::new(Barrier::new(WORKERS + 1));
        let (done, finished) = mpsc::channel();
        let jobs = 3 * WORKERS;
        for i in 0..jobs {
            let (running, most, full, done) =
                (running.clone(), most.clone(), full.clone(), done.clone());
            pool.try_submit(Box::new(move || {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                if i < WORKERS {
                    full.wait();
                }
                running.fetch_sub(1, Ordering::SeqCst);
                done.send(i).unwrap();
            }))
            .unwrap();
        }
        full.wait();
        let mut ran: Vec<usize> = (0..jobs)
            .map(|_| finished.recv_timeout(Duration::from_secs(10)).unwrap())
            .collect();
        ran.sort();
        assert_eq!(ran, (0..jobs).collect::<Vec<_>>());
        assert_eq!(most.load(Ordering::SeqCst), WORKERS);
        pool.shutdown();
        assert!(pool.wait_workers_exit(Duration::from_secs(5)));
    }

    /// Blocking all workers and filling the queue causes immediate `Full`
    /// rejection without running the rejected job inline.
    #[test]
    fn rejects_overload_without_inline_execution() {
        let pool = Arc::new(Pool::new(2, 1, "test-full"));
        let entered = Arc::new(Barrier::new(3));
        let release = Arc::new(Barrier::new(3));
        for _ in 0..2 {
            let (entered, release) = (entered.clone(), release.clone());
            pool.try_submit(Box::new(move || {
                entered.wait();
                release.wait();
            }))
            .unwrap();
        }
        entered.wait();

        // One job fits in the queue.
        let (queued_tx, queued_rx) = mpsc::channel();
        pool.try_submit(Box::new(move || queued_tx.send(()).unwrap()))
            .unwrap();

        // Next submission overflows immediately and must not execute inline.
        let ran_inline = Arc::new(AtomicBool::new(false));
        let flag = ran_inline.clone();
        let err = pool.try_submit(Box::new(move || {
            flag.store(true, Ordering::SeqCst);
        }));
        assert_eq!(err, Err(SubmitError::Full));
        assert!(!ran_inline.load(Ordering::SeqCst));

        release.wait();
        queued_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        pool.shutdown();
        assert!(pool.wait_workers_exit(Duration::from_secs(5)));
    }

    /// A zero-queue pool rejects immediately once all workers are occupied.
    #[test]
    fn zero_queue_rejects_when_all_workers_busy() {
        let pool = Arc::new(Pool::new(2, 0, "test-zero-queue"));
        let entered = Arc::new(Barrier::new(3));
        let release = Arc::new(Barrier::new(3));
        for _ in 0..2 {
            let (entered, release) = (entered.clone(), release.clone());
            pool.try_submit(Box::new(move || {
                entered.wait();
                release.wait();
            }))
            .unwrap();
        }
        entered.wait();
        assert_eq!(pool.try_submit(Box::new(|| {})), Err(SubmitError::Full));
        release.wait();
        pool.shutdown();
        assert!(pool.wait_workers_exit(Duration::from_secs(5)));
    }

    /// Reserved submissions back off before filling the queue.
    #[test]
    fn reserved_submission_leaves_headroom_for_foreground() {
        let pool = Arc::new(Pool::new(1, 2, "test-reserve"));
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let (e, r) = (entered.clone(), release.clone());
        pool.try_submit(Box::new(move || {
            e.wait();
            r.wait();
        }))
        .unwrap();
        entered.wait();

        // Queue capacity is 2; reserving 1 allows 1 background job, then blocks
        // the second background job while still allowing a foreground job.
        pool.try_submit_reserved(1, Box::new(|| {})).unwrap();
        assert_eq!(
            pool.try_submit_reserved(1, Box::new(|| {})),
            Err(SubmitError::Full)
        );
        pool.try_submit(Box::new(|| {})).unwrap();
        assert_eq!(pool.try_submit(Box::new(|| {})), Err(SubmitError::Full));

        release.wait();
        pool.shutdown();
        assert!(pool.wait_workers_exit(Duration::from_secs(5)));
    }

    /// Jobs that panic leave the pool running the jobs after them.
    #[test]
    fn panicking_jobs_keep_their_workers() {
        const WORKERS: usize = 2;
        let pool = Arc::new(Pool::new(WORKERS, 8, "test-panic"));
        for _ in 0..2 * WORKERS {
            pool.try_submit(Box::new(|| panic!("a bug"))).unwrap();
        }
        let (done, finished) = mpsc::channel();
        pool.try_submit(Box::new(move || done.send(()).unwrap()))
            .unwrap();
        finished.recv_timeout(Duration::from_secs(10)).unwrap();
        pool.shutdown();
        assert!(pool.wait_workers_exit(Duration::from_secs(5)));
    }

    /// Spawn failure returns `SpawnFailed` without running the job inline.
    #[test]
    fn spawn_failure_returns_error_without_inline_execution() {
        let pool = Arc::new(Pool::new(2, 4, "test-spawn-fail"));
        pool.fail_spawn.store(true, Ordering::Release);
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        assert_eq!(
            pool.try_submit(Box::new(move || {
                flag.store(true, Ordering::SeqCst);
            })),
            Err(SubmitError::SpawnFailed)
        );
        assert!(!ran.load(Ordering::SeqCst));
    }

    /// Submitting a job while the last worker is retiring after an idle timeout
    /// must spawn a replacement worker and never strand the job.
    #[test]
    fn submitting_during_last_worker_retirement_never_strands_job() {
        let pool = Arc::new(Pool::with_idle_timeout(
            1,
            4,
            Duration::from_millis(15),
            "test-retire-race",
        ));
        let retiring = Arc::new(Barrier::new(2));
        let resume_retire = Arc::new(Barrier::new(2));
        {
            let (retiring, resume_retire) = (retiring.clone(), resume_retire.clone());
            let mut hook = pool.on_idle_timeout.lock().unwrap();
            *hook = Some(Box::new(move || {
                retiring.wait();
                resume_retire.wait();
            }));
        }

        let (first_tx, first_rx) = mpsc::channel();
        pool.try_submit(Box::new(move || first_tx.send(()).unwrap()))
            .unwrap();
        first_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // Pause the sole worker right after it decided to retire (before its
        // thread function finishes).
        retiring.wait();

        // Submit a new job while the retiring worker is still on its way out.
        let (second_tx, second_rx) = mpsc::channel();
        pool.try_submit(Box::new(move || second_tx.send(()).unwrap()))
            .unwrap();
        resume_retire.wait();

        // Because `running` was decremented atomically under `state` before
        // retirement released the lock, the submitter spawned a new worker and
        // the job runs immediately.
        second_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        pool.shutdown();
        assert!(pool.wait_workers_exit(Duration::from_secs(5)));
    }

    /// Shutdown drops queued jobs outside the lock (isolating drop panics),
    /// rejects new submissions, and wakes idle workers to exit.
    #[test]
    fn shutdown_drops_queued_jobs_and_exits_workers() {
        let pool = Arc::new(Pool::new(1, 3, "test-shutdown"));
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let (e, r) = (entered.clone(), release.clone());
        pool.try_submit(Box::new(move || {
            e.wait();
            r.wait();
        }))
        .unwrap();
        entered.wait();

        // First queued job panics when dropped; second queued job must still
        // receive its cancellation callback.
        struct PanicOnDrop;
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("drop boom");
            }
        }
        let guard = PanicOnDrop;
        let (first_cancel_tx, first_cancel_rx) = mpsc::channel();
        pool.try_submit_with_cancel(
            0,
            Box::new(move || {
                let _keep = guard;
            }),
            Box::new(move || {
                first_cancel_tx.send(()).unwrap();
            }),
        )
        .unwrap();

        let (second_cancel_tx, second_cancel_rx) = mpsc::channel();
        pool.try_submit_with_cancel(
            0,
            Box::new(|| {}),
            Box::new(move || {
                second_cancel_tx.send(()).unwrap();
            }),
        )
        .unwrap();

        pool.shutdown();
        first_cancel_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        second_cancel_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(pool.try_submit(Box::new(|| {})), Err(SubmitError::Closed));

        release.wait();
        assert!(pool.wait_workers_exit(Duration::from_secs(5)));
    }

    /// `try_submit_with_cancel` runs `on_cancel` only when shutdown discards
    /// a queued job, never when a job runs normally or is rejected at submit.
    #[test]
    fn cancel_callback_runs_only_for_shutdown_discarded_jobs() {
        let pool = Arc::new(Pool::new(1, 1, "test-cancel"));
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let ran_cancel = Arc::new(AtomicBool::new(false));
        let (e, r, c) = (entered.clone(), release.clone(), ran_cancel.clone());
        pool.try_submit_with_cancel(
            0,
            Box::new(move || {
                e.wait();
                r.wait();
            }),
            Box::new(move || {
                c.store(true, Ordering::SeqCst);
            }),
        )
        .unwrap();
        entered.wait();

        let (cancelled_tx, cancelled_rx) = mpsc::channel();
        pool.try_submit_with_cancel(
            0,
            Box::new(|| {}),
            Box::new(move || {
                cancelled_tx.send(()).unwrap();
            }),
        )
        .unwrap();

        // Queue is now full: neither work nor cancel callback should run.
        let overflow_cancel = Arc::new(AtomicBool::new(false));
        let oc = overflow_cancel.clone();
        assert_eq!(
            pool.try_submit_with_cancel(
                0,
                Box::new(|| {}),
                Box::new(move || {
                    oc.store(true, Ordering::SeqCst);
                }),
            ),
            Err(SubmitError::Full)
        );
        assert!(!overflow_cancel.load(Ordering::SeqCst));

        pool.shutdown();
        cancelled_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        release.wait();
        assert!(pool.wait_workers_exit(Duration::from_secs(5)));
        assert!(!ran_cancel.load(Ordering::SeqCst));
    }
}
