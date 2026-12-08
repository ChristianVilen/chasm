//! A job's CPU and memory over time, and when it counts as running away.
//! No system calls: the readings and the clock come from the caller.
//!
//! A job's CPU is the sum of what its processes ran since their last
//! reading, a process first read counting what it ran since it started if
//! that was after the job's last reading. A process's reading includes the
//! children it reaped, so a build's short-lived compilers count; one of
//! the job's own processes it reaped is taken out again, as it was counted
//! while it lived, along with what it had reaped of its own. A deduction
//! its parent's next readings can't take yet waits for later ones, so
//! what was counted twice is taken back. What runs and ends between two
//! readings outside such a parent isn't seen.
//!
//! A job runs away when, sampled for five minutes:
//!
//! - its five-minute CPU average reaches a quarter of the Mac's cores and
//!   at least 300%;
//! - its footprint reaches 12% of the Mac's memory and at least 4 GiB;
//! - or its footprint is above 2 GiB and grew steadily for five minutes.
//!
//! It stays flagged until what flagged it stays below two-thirds of its
//! threshold, or for growth stops growing, for a minute, and no other
//! reason holds. A sampling gap, such as the Mac sleeping, starts the five
//! minutes again and drops the flag.

use std::collections::{HashMap, VecDeque};

use chasm_protocol::{Runaway, RunawayKind};
use chasm_run::sample::Usage;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;
/// The window of the CPU and growth averages.
const WINDOW_MS: i64 = 5 * 60_000;
/// How much of [`WINDOW_MS`] the samples must cover: one full-cadence
/// sample may be late.
const COVERED_MS: i64 = WINDOW_MS - 15_000;
/// The interval the short CPU average spans, when samples come that often.
const SHORT_MS: i64 = 10_000;
/// The shortest interval a CPU average spans.
const MIN_SPAN_MS: i64 = 1_000;
/// A longer wait between samples breaks the series.
const GAP_MS: i64 = 60_000;
/// How long what flagged a job must stay below its release for the flag
/// to go.
const RELEASE_MS: i64 = 60_000;
/// The least growth over the window that counts as growing.
const GROWTH: u64 = 128 * MIB;

/// When a job runs away, for this Mac.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Thresholds {
    /// Five-minute CPU average, in percent of one core.
    pub cpu5: f32,
    pub memory: u64,
    /// Footprint above which growth counts.
    pub growth: u64,
}

impl Thresholds {
    pub fn for_host(cpus: u32, memory: u64) -> Self {
        Self {
            cpu5: (cpus as f32 * 25.0).max(300.0),
            memory: (memory / 100 * 12).max(4 * GIB),
            growth: 2 * GIB,
        }
    }
}

/// The time of a sample: steady for spans, wall for what is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Now {
    pub steady_ms: i64,
    pub wall_ms: i64,
}

/// A process: its pid and when it started.
type Ident = (i32, u64);

/// A process's identity and reading.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reading {
    pub pid: i32,
    pub start_us: u64,
    /// Its parent, as the table has it.
    pub parent: Ident,
    pub usage: Usage,
}

#[derive(Clone, Copy, Debug)]
struct Last {
    parent: Ident,
    cpu_ns: u64,
    child_ns: u64,
}

/// Each process's last reading, to count what it ran since.
#[derive(Default)]
pub(crate) struct Counters {
    last: HashMap<Ident, Last>,
    /// CPU counted of ended processes that a live parent reaps into its
    /// children's CPU, so counts again, by the parent.
    reaped: HashMap<Ident, u64>,
}

impl Counters {
    /// Forgets the processes not in `alive`, each `(pid, start_us)` of
    /// the latest table, and keeps their CPU against their parents', or
    /// for a parent that ended too, its parent's: an ended process's CPU
    /// includes what it reaped.
    pub fn prune(&mut self, alive: &impl Fn(i32, u64) -> bool) {
        let mut ended: HashMap<Ident, Last> = HashMap::new();
        self.last.retain(|&id, last| {
            let keep = alive(id.0, id.1);
            if !keep {
                ended.insert(id, *last);
            }
            keep
        });
        let mut moved: Vec<(Ident, u64)> = ended
            .iter()
            .map(|(id, last)| {
                let own = self.reaped.remove(id).unwrap_or(0);
                (last.parent, last.cpu_ns + last.child_ns + own)
            })
            .collect();
        // Up through ended parents; a chain can't be longer than they are.
        for _ in 0..=ended.len() {
            let mut up = false;
            for (to, _) in &mut moved {
                if let Some(parent) = ended.get(to) {
                    *to = parent.parent;
                    up = true;
                }
            }
            if !up {
                break;
            }
        }
        for (to, cpu) in moved {
            *self.reaped.entry(to).or_default() += cpu;
        }
        // A parent that is gone counts nothing more.
        let last = &self.last;
        self.reaped.retain(|id, _| last.contains_key(id));
    }

    /// The CPU in nanoseconds `readings`, one job's processes, ran since
    /// their last reading; a process not read before counts from its
    /// start if that was after `since_us`, the job's last reading.
    pub fn advance(&mut self, readings: &[Reading], since_us: Option<u64>) -> u64 {
        let mut total = 0u64;
        for r in readings {
            let id = (r.pid, r.start_us);
            let now = Last {
                parent: r.parent,
                cpu_ns: r.usage.cpu_ns,
                child_ns: r.usage.child_cpu_ns,
            };
            let ran = match self.last.insert(id, now) {
                Some(last) => {
                    let child = now.child_ns.saturating_sub(last.child_ns);
                    let mut counted = 0;
                    if let Some(owed) = self.reaped.get_mut(&id) {
                        counted = (*owed).min(child);
                        *owed -= counted;
                        if *owed == 0 {
                            self.reaped.remove(&id);
                        }
                    }
                    now.cpu_ns.saturating_sub(last.cpu_ns) + child - counted
                }
                None if since_us.is_some_and(|since| r.start_us > since) => {
                    now.cpu_ns + now.child_ns
                }
                None => 0,
            };
            total = total.saturating_add(ran);
        }
        total
    }
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    steady_ms: i64,
    cpu_ns: u64,
    footprint: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Cpu,
    Memory,
    Growth,
}

impl Reason {
    fn rank(self) -> u8 {
        match self {
            Reason::Cpu => 0,
            Reason::Growth => 1,
            Reason::Memory => 2,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Flag {
    reason: Reason,
    since_ms: i64,
    /// Since when what flagged it stayed below its release.
    below_ms: Option<i64>,
}

/// One job's samples and flag.
#[derive(Default)]
pub(crate) struct Track {
    /// CPU it ran since first seen, in nanoseconds.
    cpu_ns: u64,
    samples: VecDeque<Sample>,
    /// The wall time of the latest sample, in microseconds.
    pub last_us: Option<u64>,
    flag: Option<Flag>,
}

/// What a job used, as published.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Figures {
    pub cpu: Option<f32>,
    pub cpu5: Option<f32>,
    pub growing: bool,
    pub runaway: Option<Runaway>,
}

impl Track {
    /// Adds a sample: `ran` more CPU, the job's footprint now. `spared`
    /// keeps it from being flagged.
    pub fn sample(
        &mut self,
        now: Now,
        ran: u64,
        footprint: u64,
        spared: bool,
        limits: &Thresholds,
    ) -> Figures {
        self.cpu_ns = self.cpu_ns.saturating_add(ran);
        if self
            .samples
            .back()
            .is_some_and(|s| now.steady_ms - s.steady_ms > GAP_MS)
        {
            self.samples.clear();
            self.flag = None;
        }
        self.samples.push_back(Sample {
            steady_ms: now.steady_ms,
            cpu_ns: self.cpu_ns,
            footprint,
        });
        self.last_us = Some(now.wall_ms as u64 * 1000);
        self.thin(now.steady_ms);
        let cpu = self.cpu();
        let cpu5 = self.cpu5();
        let growing = self.growing();
        let runaway = self.flag(now, footprint, cpu5, growing, spared, limits);
        Figures {
            cpu,
            cpu5,
            growing,
            runaway,
        }
    }

    /// Keeps the samples of the last [`SHORT_MS`] and twice that, and
    /// older ones at most one per 14 s, back to a little over the window.
    fn thin(&mut self, now_ms: i64) {
        while self
            .samples
            .get(1)
            .is_some_and(|s| now_ms - s.steady_ms >= WINDOW_MS + 15_000)
        {
            self.samples.pop_front();
        }
        let mut kept: VecDeque<Sample> = VecDeque::with_capacity(self.samples.len());
        for s in self.samples.drain(..) {
            let recent = now_ms - s.steady_ms <= 2 * SHORT_MS;
            if recent
                || kept
                    .back()
                    .is_none_or(|k| s.steady_ms - k.steady_ms >= 14_000)
            {
                kept.push_back(s);
            }
        }
        self.samples = kept;
    }

    fn rate(from: &Sample, to: &Sample) -> Option<f32> {
        let ms = to.steady_ms - from.steady_ms;
        (ms >= MIN_SPAN_MS).then(|| (to.cpu_ns - from.cpu_ns) as f32 / (ms as f32 * 1e6) * 100.0)
    }

    /// Over the newest interval of at least [`SHORT_MS`], or the longest
    /// there is if at least [`MIN_SPAN_MS`].
    fn cpu(&self) -> Option<f32> {
        let last = self.samples.back()?;
        let from = self
            .samples
            .iter()
            .rev()
            .find(|s| last.steady_ms - s.steady_ms >= SHORT_MS)
            .or(self.samples.front())?;
        Self::rate(from, last)
    }

    fn cpu5(&self) -> Option<f32> {
        let last = self.samples.back()?;
        let from = self
            .samples
            .iter()
            .find(|s| last.steady_ms - s.steady_ms <= WINDOW_MS + 15_000)?;
        (last.steady_ms - from.steady_ms >= COVERED_MS)
            .then(|| Self::rate(from, last))
            .flatten()
    }

    /// Its footprint rose by at least [`GROWTH`] over the window, and is
    /// near its highest; and of the window's minutes, at least three of
    /// the four after the first were above the one before on average, so
    /// one step up isn't growth.
    fn growing(&self) -> bool {
        let Some(last) = self.samples.back() else {
            return false;
        };
        let start = last.steady_ms - WINDOW_MS;
        let window: Vec<&Sample> = self
            .samples
            .iter()
            .filter(|s| s.steady_ms >= start - 15_000)
            .collect();
        let Some(first) = window.first() else {
            return false;
        };
        if last.steady_ms - first.steady_ms < COVERED_MS
            || last.footprint < first.footprint.saturating_add(GROWTH)
        {
            return false;
        }
        const PARTS: i64 = 5;
        let span = last.steady_ms - first.steady_ms;
        let part = |n: i64| {
            let lo = first.steady_ms + span * n / PARTS;
            let hi = first.steady_ms + span * (n + 1) / PARTS;
            let part: Vec<u64> = window
                .iter()
                .filter(|s| s.steady_ms >= lo && (s.steady_ms < hi || n == PARTS - 1))
                .map(|s| s.footprint)
                .collect();
            (!part.is_empty()).then(|| part.iter().sum::<u64>() / part.len() as u64)
        };
        let Some(means) = (0..PARTS).map(part).collect::<Option<Vec<u64>>>() else {
            return false;
        };
        let rises = means.windows(2).filter(|w| w[1] > w[0]).count();
        let peak = window.iter().map(|s| s.footprint).max().unwrap_or(0);
        rises >= 3 && last.footprint >= peak / 100 * 95
    }

    fn flag(
        &mut self,
        now: Now,
        footprint: u64,
        cpu5: Option<f32>,
        growing: bool,
        spared: bool,
        limits: &Thresholds,
    ) -> Option<Runaway> {
        if spared {
            self.flag = None;
            return None;
        }
        // Highest rank first: memory outranks CPU.
        let hit = if footprint >= limits.memory {
            Some(Reason::Memory)
        } else if growing && footprint >= limits.growth {
            Some(Reason::Growth)
        } else if cpu5.is_some_and(|c| c >= limits.cpu5) {
            Some(Reason::Cpu)
        } else {
            None
        };
        let Some(flag) = &mut self.flag else {
            self.flag = hit.map(|reason| Flag {
                reason,
                since_ms: now.wall_ms,
                below_ms: None,
            });
            return self.runaway(footprint, cpu5, limits);
        };
        if let Some(reason) = hit.filter(|r| r.rank() > flag.reason.rank()) {
            flag.reason = reason;
            flag.below_ms = None;
        }
        let holds = match flag.reason {
            Reason::Memory => Some(footprint >= limits.memory / 3 * 2),
            Reason::Growth => Some(growing && footprint >= limits.growth / 3 * 2),
            Reason::Cpu => cpu5.map(|c| c >= limits.cpu5 * 2.0 / 3.0),
        };
        match holds {
            Some(false) => {
                let below = *flag.below_ms.get_or_insert(now.steady_ms);
                if now.steady_ms - below >= RELEASE_MS {
                    // Released, unless another reason holds it.
                    match hit {
                        Some(reason) => {
                            flag.reason = reason;
                            flag.below_ms = None;
                        }
                        None => self.flag = None,
                    }
                }
            }
            // Unknown isn't below.
            Some(true) | None => flag.below_ms = None,
        }
        self.runaway(footprint, cpu5, limits)
    }

    fn runaway(&self, footprint: u64, cpu5: Option<f32>, limits: &Thresholds) -> Option<Runaway> {
        let flag = self.flag?;
        let (kind, over) = match flag.reason {
            Reason::Cpu => (
                RunawayKind::Cpu {},
                cpu5.unwrap_or(limits.cpu5) / limits.cpu5,
            ),
            Reason::Memory => (
                RunawayKind::Memory {},
                footprint as f32 / limits.memory as f32,
            ),
            Reason::Growth => (
                RunawayKind::Memory {},
                footprint as f32 / limits.growth as f32,
            ),
        };
        Some(Runaway {
            kind,
            since_ms: flag.since_ms,
            over,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Thresholds = Thresholds {
        cpu5: 300.0,
        memory: 4 * GIB,
        growth: 2 * GIB,
    };

    fn at(s: i64) -> Now {
        Now {
            steady_ms: s * 1000,
            wall_ms: 1_000_000 + s * 1000,
        }
    }

    /// Samples every `every` seconds from `from` to `to`, running at
    /// `pct` percent with footprint `mem(t)`.
    fn run(
        t: &mut Track,
        from: i64,
        to: i64,
        every: i64,
        pct: u64,
        mem: impl Fn(i64) -> u64,
    ) -> Figures {
        let mut last = None;
        let mut s = from;
        while s <= to {
            let ran = if t.samples.is_empty() {
                0
            } else {
                pct * every as u64 * 10_000_000
            };
            last = Some(t.sample(at(s), ran, mem(s), false, &LIMITS));
            s += every;
        }
        last.unwrap()
    }

    #[test]
    fn short_cpu_spans_ten_seconds_when_sampled_often() {
        let mut t = Track::default();
        let f = run(&mut t, 0, 30, 15, 200, |_| GIB);
        assert_eq!(f.cpu, Some(200.0));
        assert_eq!(f.cpu5, None, "not five minutes yet");
        let f = run(&mut t, 32, 40, 2, 50, |_| GIB);
        // The last 10 s at 50%, not the 15 s interval before them.
        assert_eq!(f.cpu, Some(50.0));
    }

    #[test]
    fn a_busy_job_is_flagged_after_five_minutes_and_released_after_one_below() {
        let mut t = Track::default();
        let f = run(&mut t, 0, 270, 15, 400, |_| GIB);
        assert!(f.runaway.is_none(), "five minutes aren't covered yet");
        let f = run(&mut t, 285, 300, 15, 400, |_| GIB);
        let runaway = f.runaway.expect("flagged");
        assert_eq!(runaway.kind, RunawayKind::Cpu {});
        assert_eq!(runaway.since_ms, at(285).wall_ms);
        assert!((runaway.over - 4.0 / 3.0).abs() < 0.01);
        // 250% stays above two-thirds of 300%: no flicker.
        let f = run(&mut t, 315, 600, 15, 250, |_| GIB);
        assert!(f.runaway.is_some());
        // Idle: the average falls below 200% within a while, then a
        // minute later the flag goes.
        let mut released = None;
        for s in (615..=1200).step_by(15) {
            if t.sample(at(s), 0, GIB, false, &LIMITS).runaway.is_none() {
                released = Some(s);
                break;
            }
        }
        let released = released.expect("released");
        assert!(released > 615 + 60, "{released}");
    }

    #[test]
    fn a_spared_job_is_not_flagged_and_a_gap_starts_over() {
        let mut t = Track::default();
        run(&mut t, 0, 300, 15, 400, |_| GIB);
        assert!(
            t.sample(at(315), 60_000_000_000, GIB, true, &LIMITS)
                .runaway
                .is_none()
        );
        // Ten minutes asleep: the five minutes start again.
        let f = t.sample(at(915), 60_000_000_000, GIB, false, &LIMITS);
        assert_eq!(f.cpu5, None);
        assert!(f.runaway.is_none());
    }

    #[test]
    fn memory_over_the_limit_flags_at_once() {
        let mut t = Track::default();
        let f = t.sample(at(0), 0, 5 * GIB, false, &LIMITS);
        assert_eq!(f.runaway.unwrap().kind, RunawayKind::Memory {});
    }

    #[test]
    fn steady_growth_above_two_gib_flags_and_a_plateau_releases() {
        let mut t = Track::default();
        let grow = |s: i64| 2 * GIB + (s as u64) * MIB;
        let f = run(&mut t, 0, 300, 15, 0, grow);
        assert!(f.growing);
        assert_eq!(f.runaway.unwrap().kind, RunawayKind::Memory {});
        // A plateau: no longer growing once the window is flat enough.
        let mut released = false;
        for s in (315..=1200).step_by(15) {
            if t.sample(at(s), 0, grow(300), false, &LIMITS)
                .runaway
                .is_none()
            {
                released = true;
                break;
            }
        }
        assert!(released);
        // A single step up isn't growth.
        let mut t = Track::default();
        let f = run(&mut t, 0, 300, 15, 0, |s| {
            if s < 150 { 2 * GIB } else { 3 * GIB }
        });
        assert!(!f.growing);
    }

    /// A process whose start is its pid times ten.
    fn reading(pid: i32, ppid: i32, cpu: u64, child: u64) -> Reading {
        Reading {
            pid,
            start_us: pid as u64 * 10,
            parent: (ppid, ppid as u64 * 10),
            usage: Usage {
                cpu_ns: cpu,
                child_cpu_ns: child,
                footprint: 0,
            },
        }
    }

    #[test]
    fn counters_count_new_processes_and_reaped_children_once() {
        let mut c = Counters::default();
        // First reading: a baseline, nothing counted.
        assert_eq!(
            c.advance(&[reading(1, 0, 500, 0), reading(2, 1, 300, 0)], None),
            0
        );
        // 2 ends and 1 reaps it: its 300 were counted, its last 50 not.
        c.prune(&|pid, _| pid == 1);
        assert_eq!(c.advance(&[reading(1, 0, 600, 350)], Some(5)), 100 + 50);
        // A process that started after the last reading counts from its
        // start; one that started before doesn't.
        assert_eq!(c.advance(&[reading(30, 1, 70, 0)], Some(100)), 70);
        assert_eq!(c.advance(&[reading(4, 1, 70, 0)], Some(100)), 0);
    }

    #[test]
    fn a_child_reaped_before_its_parent_is_read_is_taken_back_later() {
        let mut c = Counters::default();
        c.advance(&[reading(1, 0, 0, 0), reading(2, 1, 300, 0)], None);
        // 2 is still in the table, but 1 reaped it before being read.
        c.prune(&|_, _| true);
        assert_eq!(c.advance(&[reading(1, 0, 0, 300)], Some(5)), 300);
        // Then 2 is gone: the 300 counted twice come off what 1 reaps next.
        c.prune(&|pid, _| pid == 1);
        assert_eq!(c.advance(&[reading(1, 0, 0, 300)], Some(5)), 0);
        assert_eq!(c.advance(&[reading(1, 0, 0, 800)], Some(5)), 200);
        assert_eq!(c.advance(&[reading(1, 0, 0, 900)], Some(5)), 100);
    }

    #[test]
    fn a_grandchild_reaped_by_an_ended_child_counts_once() {
        let mut c = Counters::default();
        c.advance(
            &[
                reading(1, 0, 0, 0),
                reading(2, 1, 100, 0),
                reading(3, 2, 50, 0),
            ],
            None,
        );
        // 3 ends, 2 reaps it and ends, 1 reaps 2: 1's children ran 150
        // that were counted, and 20 more.
        c.prune(&|pid, _| pid == 1);
        assert_eq!(c.advance(&[reading(1, 0, 0, 170)], Some(5)), 20);
    }

    #[test]
    fn a_runaway_changes_reason_rather_than_lapse() {
        // Memory, then CPU: the flag stays when memory falls.
        let mut t = Track::default();
        assert!(run(&mut t, 0, 285, 15, 400, |_| 5 * GIB).runaway.is_some());
        let mut f = None;
        for s in (300..=450).step_by(15) {
            let figures = t.sample(at(s), 60_000_000_000, GIB, false, &LIMITS);
            assert!(figures.runaway.is_some(), "lapsed at {s}");
            f = Some(figures);
        }
        let runaway = f.unwrap().runaway.unwrap();
        assert_eq!(runaway.kind, RunawayKind::Cpu {});
        assert_eq!(runaway.since_ms, at(0).wall_ms);
        // Growth, then a jump to over the memory limit that stays.
        let mut t = Track::default();
        let grow = |s: i64| 2 * GIB + (s as u64) * MIB;
        assert_eq!(
            run(&mut t, 0, 300, 15, 0, grow).runaway.unwrap().kind,
            RunawayKind::Memory {}
        );
        for s in (315..=600).step_by(15) {
            let f = t.sample(at(s), 0, 5 * GIB, false, &LIMITS);
            let runaway = f.runaway.expect("still flagged");
            assert!((runaway.over - 5.0 / 4.0).abs() < 0.01, "{runaway:?}");
        }
    }

    #[test]
    fn a_gap_drops_the_flag() {
        let mut t = Track::default();
        assert!(run(&mut t, 0, 300, 15, 400, |_| GIB).runaway.is_some());
        let f = t.sample(at(400), 0, GIB, false, &LIMITS);
        assert!(f.runaway.is_none());
    }
}
