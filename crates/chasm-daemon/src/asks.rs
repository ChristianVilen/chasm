//! Questions about places that may not answer, such as a folder on a
//! network drive that is disconnected. A call into such a place can block
//! for good, and a process stuck in one may outlive even SIGKILL, so nothing
//! that has other work waits for either: the question is asked on a thread
//! of its own, which is left behind if it takes too long.
//!
//! [`Asks`] asks many places at once, for callers on any thread. [`Aside`]
//! runs one thread's jobs in order, going on past one that is stuck.

use std::collections::HashMap;
use std::hash::Hash;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// How long a place has to answer.
pub(crate) fn limit() -> Duration {
    crate::test_time::or_env("CHASM_TEST_ASK_LIMIT_MS", Duration::from_secs(5))
}
/// How long one that didn't answer the last time is waited for. It still
/// has [`limit`] to answer, which makes the next wait a full one again.
pub(crate) const LATE_WAIT: Duration = Duration::from_millis(500);
/// Questions started at once.
const AT_ONCE: usize = 8;
/// How long a question counts towards [`AT_ONCE`]. One that takes longer
/// mostly waits, and mustn't keep the others from being asked.
const COUNTED: Duration = Duration::from_millis(200);

type Question<V> = Arc<dyn Fn(Instant) -> V + Send + Sync>;

/// Questions by the place they are about. Each place is asked one at a
/// time: callers that come while it is being asked share the next answer,
/// so an answer is never older than the call it is given to, and a place
/// that is stuck holds one thread however often it is asked about.
pub(crate) struct Asks<K, V> {
    inner: Arc<Inner<K, V>>,
}

struct Inner<K, V> {
    limit: Duration,
    places: Mutex<HashMap<K, Place<V>>>,
    answered: Condvar,
    /// When each question that counts towards [`AT_ONCE`] started.
    slots: Mutex<(u64, Vec<(u64, Instant)>)>,
    freed: Condvar,
}

struct Place<V> {
    question: Question<V>,
    /// The rounds asked for, and the one being asked or asked last.
    wanted: u64,
    round: u64,
    running: bool,
    /// When the running round was asked, once it was.
    at: Option<Instant>,
    /// The last round that ended, and its answer if it came in time.
    answer: Option<(u64, Option<V>)>,
    /// It didn't answer in time when last asked.
    late: bool,
    waiting: usize,
    /// The latest any caller waits until.
    until: Instant,
}

/// A question asked, to be [waited for](Asks::wait).
pub(crate) struct Asked<K> {
    key: K,
    round: u64,
    until: Instant,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl<K, V> Default for Asks<K, V> {
    fn default() -> Self {
        Self::with_limit(limit())
    }
}

impl<K, V> Asks<K, V> {
    fn with_limit(limit: Duration) -> Self {
        Self {
            inner: Arc::new(Inner {
                limit,
                places: Mutex::default(),
                answered: Condvar::new(),
                slots: Mutex::default(),
                freed: Condvar::new(),
            }),
        }
    }
}

impl<K, V> Asks<K, V>
where
    K: Eq + Hash + Clone + Send + 'static,
    V: Clone + Send + 'static,
{
    /// Asks `question` about the place `key`, given when it must be done
    /// by. The answer is waited for until `until` at most.
    pub(crate) fn begin(
        &self,
        key: K,
        until: Instant,
        question: impl Fn(Instant) -> V + Send + Sync + 'static,
    ) -> Asked<K> {
        let question: Question<V> = Arc::new(question);
        let mut places = lock(&self.inner.places);
        let place = places.entry(key.clone()).or_insert_with(|| Place {
            question: question.clone(),
            wanted: 0,
            round: 0,
            running: false,
            at: None,
            answer: None,
            late: false,
            waiting: 0,
            until,
        });
        place.until = place.until.max(until);
        place.question = question;
        place.wanted = place.round + 1;
        place.waiting += 1;
        let asked = Asked {
            key: key.clone(),
            round: place.wanted,
            until: match place.late {
                true => until.min(Instant::now() + LATE_WAIT),
                false => until,
            },
        };
        if !place.running {
            place.running = true;
            place.at = None;
            let inner = self.inner.clone();
            let started = thread::Builder::new()
                .name("chasmd-ask".into())
                .spawn(move || inner.run(&key));
            if let Err(e) = started {
                eprintln!("chasmd: cannot start a thread: {e}");
                place.running = false;
                place.round = place.wanted;
                place.answer = Some((place.round, None));
            }
        }
        asked
    }

    /// The answer, or `None` if it doesn't come in time.
    pub(crate) fn wait(&self, asked: Asked<K>) -> Option<V> {
        let mut places = lock(&self.inner.places);
        let answer = loop {
            let place = places.get_mut(&asked.key).expect("waited for");
            if let Some((round, answer)) = &place.answer
                && *round >= asked.round
            {
                break answer.clone();
            }
            let over = place.at.map(|at| at + self.inner.limit);
            let now = Instant::now();
            if over.is_some_and(|over| now >= over) {
                place.late = true;
                break None;
            }
            if now >= asked.until {
                break None;
            }
            let until = over.map_or(asked.until, |over| over.min(asked.until));
            places = (self.inner.answered)
                .wait_timeout(places, until - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        };
        let place = places.get_mut(&asked.key).expect("waited for");
        place.waiting -= 1;
        if place.done() {
            places.remove(&asked.key);
        }
        answer
    }

    /// [`Asks::begin`] and [`Asks::wait`].
    pub(crate) fn ask(
        &self,
        key: K,
        until: Instant,
        question: impl Fn(Instant) -> V + Send + Sync + 'static,
    ) -> Option<V> {
        self.wait(self.begin(key, until, question))
    }
}

impl<V> Place<V> {
    /// Whether nothing of it needs keeping.
    fn done(&self) -> bool {
        !self.running && self.waiting == 0 && !self.late
    }
}

impl<K: Eq + Hash, V> Inner<K, V> {
    /// Asks about `key` until no caller wants a newer answer.
    fn run(&self, key: &K) {
        loop {
            let late = lock(&self.places)[key].late;
            // One that was stuck mostly waits, and has a thread already.
            let slot = (!late).then(|| self.slot());
            let (question, at, longer) = {
                let mut places = lock(&self.places);
                let place = places.get_mut(key).expect("running");
                let at = Instant::now();
                place.round = place.wanted;
                place.at = Some(at);
                (place.question.clone(), at, place.until > at + self.limit)
            };
            // Who would wait longer than the question may take learns when
            // that is. Nobody else needs waking for it.
            if longer {
                self.answered.notify_all();
            }
            let answer = catch_unwind(AssertUnwindSafe(|| question(at + self.limit))).ok();
            drop(question);
            if let Some(slot) = slot {
                lock(&self.slots).1.retain(|(id, _)| *id != slot);
                self.freed.notify_one();
            }
            let mut places = lock(&self.places);
            let place = places.get_mut(key).expect("running");
            place.late = at.elapsed() >= self.limit;
            place.answer = Some((place.round, answer.filter(|_| !place.late)));
            place.at = None;
            let again = place.wanted > place.round && place.waiting > 0;
            if !again {
                place.running = false;
                if place.done() {
                    places.remove(key);
                }
            }
            drop(places);
            self.answered.notify_all();
            if !again {
                return;
            }
        }
    }

    /// Waits until fewer than [`AT_ONCE`] questions count.
    fn slot(&self) -> u64 {
        let mut slots = lock(&self.slots);
        loop {
            slots.1.retain(|(_, at)| at.elapsed() < COUNTED);
            if slots.1.len() < AT_ONCE {
                slots.0 += 1;
                let id = slots.0;
                slots.1.push((id, Instant::now()));
                return id;
            }
            let oldest = slots.1.iter().map(|(_, at)| at.elapsed()).max();
            let left = COUNTED.saturating_sub(oldest.unwrap_or_default());
            slots = (self.freed)
                .wait_timeout(slots, left.max(Duration::from_millis(1)))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

type Job<T> = Box<dyn FnOnce() -> T + Send>;

/// Runs one thread's jobs on another, in order. A job that takes too long
/// is left behind on its thread, and the next runs on a new one; what it
/// comes to is had [later](Aside::late).
pub(crate) struct Aside<T> {
    name: &'static str,
    worker: Option<Sender<(u64, Job<T>)>>,
    next: u64,
    tx: Sender<(u64, T)>,
    rx: Receiver<(u64, T)>,
    late: Vec<(u64, T)>,
}

impl<T: Send + 'static> Aside<T> {
    pub(crate) fn new(name: &'static str) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            name,
            worker: None,
            next: 0,
            tx,
            rx,
            late: Vec::new(),
        }
    }

    /// Runs `job`, waiting for it for `patience`: what it came to, or the
    /// number [`Aside::late`] gives it by.
    pub(crate) fn run(
        &mut self,
        patience: Duration,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, u64> {
        self.next += 1;
        let id = self.next;
        let mut job: Job<T> = Box::new(job);
        // A worker is gone if a job of it panicked.
        if let Some(worker) = &self.worker {
            match worker.send((id, job)) {
                Ok(()) => return self.wait(id, patience),
                Err(mpsc::SendError((_, unsent))) => job = unsent,
            }
        }
        let (worker, jobs) = mpsc::channel::<(u64, Job<T>)>();
        let tx = self.tx.clone();
        let started = thread::Builder::new()
            .name(self.name.into())
            .spawn(move || {
                for (id, job) in jobs {
                    if tx.send((id, job())).is_err() {
                        return;
                    }
                }
            });
        if let Err(e) = started {
            eprintln!("chasmd: cannot start a thread: {e}");
            return Ok(job());
        }
        let _ = worker.send((id, job));
        self.worker = Some(worker);
        self.wait(id, patience)
    }

    fn wait(&mut self, id: u64, patience: Duration) -> Result<T, u64> {
        let until = Instant::now() + patience;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok((of, done)) if of == id => return Ok(done),
                Ok(other) => self.late.push(other),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    // Its thread ends once the job does.
                    self.worker = None;
                    return Err(id);
                }
            }
        }
    }

    /// What the jobs left behind have come to since, by their numbers.
    pub(crate) fn late(&mut self) -> Vec<(u64, T)> {
        self.late.extend(self.rx.try_iter());
        std::mem::take(&mut self.late)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

    use super::*;

    const SHORT: Duration = Duration::from_millis(400);

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    /// Blocks until `open` is set, as a call into a dead drive does.
    fn stuck(open: &AtomicBool) {
        while !open.load(SeqCst) {
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_stuck_place_holds_one_thread_and_answers_again() {
        let asks = Asks::<&str, u32>::with_limit(SHORT);
        let (open, calls) = (Arc::new(AtomicBool::new(false)), Arc::default());
        let ask = |calls: &Arc<AtomicUsize>| {
            let (open, calls) = (open.clone(), calls.clone());
            asks.ask("dead", soon(), move |_| {
                calls.fetch_add(1, SeqCst);
                stuck(&open);
                7
            })
        };
        let start = Instant::now();
        assert_eq!(ask(&calls), None);
        assert!(start.elapsed() >= SHORT);
        // Known to be stuck, it isn't waited for again.
        let start = Instant::now();
        for _ in 0..50 {
            assert_eq!(ask(&calls), None);
        }
        assert!(start.elapsed() < SHORT, "{:?}", start.elapsed());
        assert_eq!(calls.load(SeqCst), 1);
        assert_eq!(asks.ask("alive", soon(), |_| 1), Some(1));

        open.store(true, SeqCst);
        let until = soon();
        while ask(&calls) != Some(7) {
            assert!(Instant::now() < until);
        }
        assert_eq!(ask(&calls), Some(7));
        assert!(lock(&asks.inner.places).is_empty());
    }

    #[test]
    fn an_answer_is_never_older_than_its_call() {
        let asks = Asks::<(), usize>::default();
        let now = Arc::new(AtomicUsize::new(0));
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..50 {
                        let before = now.fetch_add(1, SeqCst) + 1;
                        let read = now.clone();
                        let got = asks.ask((), soon(), move |_| read.load(SeqCst));
                        assert!(got.unwrap() >= before);
                    }
                });
            }
        });
        assert!(lock(&asks.inner.places).is_empty());
    }

    #[test]
    fn stuck_places_leave_room_for_the_others() {
        let asks = Asks::<usize, usize>::with_limit(Duration::from_secs(20));
        let open = Arc::new(AtomicBool::new(false));
        let asked: Vec<_> = (0..3 * AT_ONCE)
            .map(|n| {
                let open = open.clone();
                asks.begin(n, soon(), move |_| {
                    stuck(&open);
                    n
                })
            })
            .collect();
        assert_eq!(asks.ask(100, soon(), |_| 100), Some(100));
        open.store(true, SeqCst);
        for (n, asked) in asked.into_iter().enumerate() {
            assert_eq!(asks.wait(asked), Some(n));
        }
    }

    #[test]
    fn a_question_that_panics_has_no_answer() {
        let asks = Asks::<(), u32>::default();
        assert_eq!(asks.ask((), soon(), |_| panic!("asked for")), None);
        assert_eq!(asks.ask((), soon(), |_| 1), Some(1));
    }

    #[test]
    fn a_job_left_behind_is_had_later() {
        let mut aside = Aside::new("test");
        let patient = Duration::from_secs(30);
        assert_eq!(aside.run(patient, || 1), Ok(1));
        let open = Arc::new(AtomicBool::new(false));
        let job = {
            let open = open.clone();
            move || {
                stuck(&open);
                2
            }
        };
        let id = aside.run(Duration::from_millis(20), job).unwrap_err();
        assert_eq!(aside.run(patient, || 3), Ok(3));
        assert!(aside.late().is_empty());
        open.store(true, SeqCst);
        let until = soon();
        loop {
            let late = aside.late();
            if !late.is_empty() {
                assert_eq!(late, [(id, 2)]);
                break;
            }
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(aside.run(patient, || 4), Ok(4));
    }
}
