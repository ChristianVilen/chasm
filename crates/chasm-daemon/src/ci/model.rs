use chasm_catalog::github::{Checks, Reading, Snapshot};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, time::Duration};

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct History {
    pub snapshot: Option<Snapshot>,
    pub expected: Option<String>,
    mismatch: Option<String>,
    misses: u8,
    pub expired: bool,
    suppressed: BTreeSet<String>,
    delivered: BTreeSet<String>,
    green: bool,
    pub failures: u32,
    warned: bool,
    /// The head shown without checks and when it was first seen so, in
    /// milliseconds since the epoch.
    #[serde(default)]
    quiet: Option<(String, u64)>,
    /// The attempt of a watched workflow run `snapshot` is of.
    #[serde(default)]
    attempt: Option<u64>,
    /// Checks of `snapshot` that are jobs no runner took, and those a run's
    /// attempt took over from an earlier one.
    #[serde(default)]
    unrun: BTreeSet<String>,
    #[serde(default)]
    earlier: BTreeSet<String>,
    /// The commit a tag was on before it moved, until that is told.
    #[serde(default)]
    moved: Option<String>,
    /// For a target whose checks can start at any time.
    #[serde(default)]
    hold: Option<Hold>,
}

/// Which checks have all passed, and since when that was first seen, in
/// milliseconds since the epoch.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Hold {
    passed: Option<(BTreeSet<String>, u64)>,
    /// They passed for long enough to say so.
    over: bool,
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(512).collect()
}

impl History {
    pub fn expect(&mut self, head: String) {
        self.expected = Some(head);
        self.mismatch = None;
        self.misses = 0;
        self.expired = false;
    }

    /// Forgets what it timed and the reads that failed, for a watch that goes
    /// on after a break. What was delivered stays so.
    pub fn restart(&mut self) {
        self.failures = 0;
        self.warned = false;
        self.quiet = None;
        if let Some(hold) = &mut self.hold {
            hold.passed = None;
            hold.over = false;
        }
    }

    pub fn observe(
        &mut self,
        s: Snapshot,
        baseline: bool,
        after: Option<String>,
    ) -> Result<(), String> {
        self.failures = 0;
        self.warned = false;
        if self.expected.as_ref().is_some_and(|h| *h != s.head) {
            if after.is_some() {
                return Err("cannot identify a rerun until GitHub shows the expected head".into());
            }
            self.misses += 1;
            self.expired = self.misses >= 3 || self.mismatch.as_ref().is_some_and(|h| *h != s.head);
            self.mismatch = Some(s.head);
            return Ok(());
        }
        self.expected = None;
        if self.snapshot.as_ref().is_none_or(|old| old.head != s.head) {
            self.delivered.clear();
            self.suppressed.clear();
            self.green = false;
        }
        if let Some(id) = after {
            if !s
                .runs
                .iter()
                .chain(self.snapshot.iter().flat_map(|x| &x.runs))
                .any(|r| r.id == id)
            {
                return Err("unknown previous run ID".into());
            }
            self.suppressed.insert(id);
        }
        self.suppressed.retain(|id| {
            let Some(old) = s.runs.iter().find(|r| r.id == *id) else {
                return false;
            };
            old.state != Checks::Pending
                && !s.runs.iter().any(|r| {
                    r.id != *id
                        && r.suite == old.suite
                        && r.name == old.name
                        && self
                            .snapshot
                            .as_ref()
                            .is_some_and(|prev| !prev.runs.iter().any(|p| p.id == r.id))
                })
        });
        for r in &s.runs {
            if r.state == Checks::Pending || (r.suite.is_none() && r.state != Checks::Failing) {
                self.delivered.remove(&r.id);
            }
        }
        if s.rollup != Some(Checks::Passing) || s.runs.is_empty() {
            self.green = false
        }
        self.snapshot = Some(s);
        if baseline {
            self.ack()
        }
        Ok(())
    }

    /// [`Self::observe`] for a target named outright. `tag` says that its
    /// commit isn't expected to change.
    pub fn follow(&mut self, r: Reading, after: Option<String>, tag: bool) -> Result<(), String> {
        if self.attempt != r.attempt {
            // An earlier attempt's results say nothing of this one.
            self.delivered.clear();
            self.suppressed.clear();
            self.green = false;
        }
        let was = self.snapshot.as_ref().map(|s| s.head.clone());
        let awaited = self.expected.is_some();
        self.observe(r.snapshot, false, after)?;
        if self.expected.is_some() {
            return Ok(());
        }
        self.attempt = r.attempt;
        self.unrun = r.unrun;
        self.earlier = r.earlier;
        let now = self.snapshot.as_ref().map(|s| &s.head);
        if tag && !awaited && was.is_some() && was.as_ref() != now {
            self.moved = self.moved.take().or(was);
        }
        if self.moved.as_ref() == now {
            self.moved = None;
        }
        Ok(())
    }

    /// Has green wait until the same checks have passed for `enough`, as of
    /// `now`. Returns how long is left of that, if it is running.
    pub fn hold(&mut self, now: u64, enough: Duration) -> Option<Duration> {
        let hold = self.hold.get_or_insert(Hold {
            passed: None,
            over: false,
        });
        let passed = (self.snapshot.as_ref())
            .filter(|s| self.expected.is_none() && s.rollup == Some(Checks::Passing))
            .map(|s| s.runs.iter().map(|r| r.id.clone()).collect::<BTreeSet<_>>())
            .filter(|ids| !ids.is_empty());
        let Some(ids) = passed else {
            hold.passed = None;
            hold.over = false;
            return None;
        };
        let since = match &hold.passed {
            Some((held, since)) if *held == ids => *since,
            _ => now,
        };
        if since == now {
            self.green = false;
        }
        hold.passed = Some((ids, since));
        let left = enough.saturating_sub(Duration::from_millis(now.saturating_sub(since)));
        hold.over = left.is_zero();
        (!hold.over).then_some(left)
    }

    /// When [`Self::hold`] began, while it runs.
    pub fn held_for(&self, now: u64) -> Option<Duration> {
        let hold = self.hold.as_ref().filter(|h| !h.over)?;
        let (_, since) = hold.passed.as_ref()?;
        Some(Duration::from_millis(now.saturating_sub(*since)))
    }

    /// Whether green can be told: all has passed, for long enough.
    fn passed(&self) -> bool {
        self.hold.as_ref().is_none_or(|h| h.over)
            && (self.snapshot.as_ref())
                .is_some_and(|s| s.rollup == Some(Checks::Passing) && !s.runs.is_empty())
    }

    /// How long the current head has shown no checks at all, as of `now`.
    pub fn silent(&mut self, now: u64) -> Option<Duration> {
        let head = self
            .snapshot
            .as_ref()
            .filter(|s| self.expected.is_none() && s.rollup.is_none() && s.runs.is_empty())
            .map(|s| s.head.clone());
        let Some(head) = head else {
            self.quiet = None;
            return None;
        };
        let since = match &self.quiet {
            Some((quiet, since)) if *quiet == head => *since,
            _ => {
                self.quiet = Some((head, now));
                now
            }
        };
        Some(Duration::from_millis(now.saturating_sub(since)))
    }

    /// How long the head recorded silent by [`Self::silent`] has been so.
    pub fn quiet_for(&self, now: u64) -> Option<Duration> {
        let (_, since) = self.quiet.as_ref()?;
        Some(Duration::from_millis(now.saturating_sub(*since)))
    }

    pub fn ack(&mut self) {
        if self.failures > 0 {
            self.warned = true;
            return;
        }
        if self.expected.is_some() {
            return;
        }
        if let Some(s) = &self.snapshot {
            self.delivered.extend(
                s.runs
                    .iter()
                    .filter(|r| r.state == Checks::Failing)
                    .map(|r| r.id.clone()),
            );
            self.green = self.passed();
            self.moved = None;
        }
    }

    pub fn describe(&self, url: &str, success: bool, status: bool) -> Option<String> {
        if !self.expired && self.failures > 0 && !status {
            return (self.failures >= 3 && !self.warned).then(|| {
                format!(
                    "CI monitoring interrupted for {url} after {} failed reads",
                    self.failures
                )
            });
        }
        if let Some(head) = &self.expected {
            let state = if self.expired {
                "head mismatch, watch ended"
            } else {
                "waiting"
            };
            return (status || self.expired).then(|| {
                format!(
                    "{url} · {state} · expected {head}, GitHub shows {}",
                    self.mismatch.as_deref().unwrap_or("unknown")
                )
            });
        }
        let s = self.snapshot.as_ref()?;
        let mut lines = Vec::new();
        let mut failed = 0;
        let mut passed = 0;
        let mut unrun = 0;
        for r in &s.runs {
            match r.state {
                Checks::Failing if self.unrun.contains(&r.id) => unrun += 1,
                Checks::Failing => failed += 1,
                Checks::Passing => passed += 1,
                _ => (),
            }
            let suppressed = self.suppressed.contains(&r.id);
            let earlier = self.earlier.contains(&r.id);
            if status
                || (r.state == Checks::Failing
                    && !self.delivered.contains(&r.id)
                    && !suppressed
                    && !earlier)
            {
                let hint = if suppressed {
                    " · rerun unconfirmed"
                } else if earlier {
                    " · from an earlier attempt"
                } else {
                    ""
                };
                let state = match self.unrun.contains(&r.id) {
                    true => "cancelled before a runner took it, nothing ran".into(),
                    false => format!("{:?}", r.state),
                };
                lines.push(format!(
                    "{} · {state} · run {} · suite {} {}{hint}",
                    clean(&r.name),
                    clean(&r.id),
                    r.suite
                        .as_deref()
                        .map(clean)
                        .unwrap_or_else(|| "legacy".into()),
                    clean(r.url.as_deref().unwrap_or(""))
                ))
            }
        }
        let green = success && !self.green && self.passed() && self.suppressed.is_empty();
        if !status && lines.is_empty() && !green && self.moved.is_none() {
            return None;
        }
        if !status && lines.len() > 128 {
            let more = lines.len() - 128;
            lines.truncate(128);
            lines.push(format!("… and {more} more failed checks"));
        }
        if let Some(was) = &self.moved {
            lines.insert(0, format!("The tag moved from {was} to {}", s.head));
        }
        let remaining = s.runs.len() - passed - failed - unrun;
        let mut roll = s.rollup.map_or("no checks".into(), |c| format!("{c:?}"));
        if s.rollup == Some(Checks::Passing) && self.hold.as_ref().is_some_and(|h| !h.over) {
            roll.push_str(" so far");
        }
        if let Some(n) = self.attempt {
            roll = format!("attempt {n} · {roll}");
        }
        let unrun = match unrun {
            0 => String::new(),
            n => format!("{n} never ran, "),
        };
        Some(format!(
            "{url} · {} · {roll} · {passed} passed, {failed} failed, {unrun}{remaining} running\n{}",
            s.head,
            lines.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Checks::*;
    use chasm_catalog::github::Attempt;
    fn snap(head: &str, states: &[Checks]) -> Snapshot {
        Snapshot {
            head: head.into(),
            rollup: states
                .iter()
                .copied()
                .find(|c| *c == Failing)
                .or_else(|| states.iter().copied().find(|c| *c == Pending))
                .or(states.first().copied()),
            runs: states
                .iter()
                .enumerate()
                .map(|(i, state)| Attempt {
                    id: i.to_string(),
                    suite: Some("suite".into()),
                    name: "test".into(),
                    url: None,
                    state: *state,
                })
                .collect(),
        }
    }
    fn wake(h: &History) -> Option<String> {
        h.describe("url", true, false)
    }

    #[test]
    fn signup_is_the_baseline_and_each_new_head_is_live() {
        for initial in [
            &[][..],
            &[Passing],
            &[Pending],
            &[Failing],
            &[Passing, Failing],
        ] {
            let mut h = History::default();
            h.observe(snap("a", initial), true, None).unwrap();
            assert_eq!(wake(&h), None);
            for head in ["b", "c", "d", "e"] {
                h.observe(snap(head, &[Failing, Pending]), false, None)
                    .unwrap();
                assert!(wake(&h).unwrap().contains("1 running"));
                h.ack();
                assert_eq!(wake(&h), None);
                h.observe(snap(head, &[Failing, Failing]), false, None)
                    .unwrap();
                assert_eq!(wake(&h).unwrap().matches("test").count(), 1);
                h.observe(snap(head, &[Passing, Passing]), false, None)
                    .unwrap();
                assert!(h.describe("url", false, false).is_none());
                assert!(wake(&h).is_some());
                h.ack();
                assert!(wake(&h).is_none());
            }
        }
    }
    #[test]
    fn expected_head_is_live_or_expires() {
        for heads in [vec!["a", "b"], vec!["a", "a", "a"], vec!["a", "c"]] {
            let mut h = History::default();
            h.expect("b".into());
            for (i, head) in heads.iter().enumerate() {
                h.observe(snap(head, &[Failing]), i == 0, None).unwrap();
                assert_eq!(wake(&h).is_some(), i + 1 == heads.len());
            }
            assert_eq!(h.expired, heads.last() != Some(&"b"));
        }
    }
    #[test]
    fn reruns_and_busy_changes_survive_restart() {
        for legacy in [true, false] {
            let mut h = History::default();
            let read = |states: &[Checks]| {
                let mut s = snap("a", states);
                if legacy {
                    s.runs[0].suite = None;
                }
                s
            };
            h.observe(read(&[Failing, Pending]), true, Some("0".into()))
                .unwrap();
            assert!(
                h.describe("url", false, true)
                    .unwrap()
                    .contains("unconfirmed")
            );
            h.observe(read(&[Failing, Failing]), false, None).unwrap();
            assert_eq!(wake(&h).unwrap().matches("test").count(), 1);
            h.observe(read(&[Pending, Passing]), false, None).unwrap();
            assert!(wake(&h).is_none());
            h.observe(read(&[Failing, Passing]), false, None).unwrap();
            let restart = |h: &History| {
                serde_json::from_str::<History>(&serde_json::to_string(h).unwrap()).unwrap()
            };
            assert!(wake(&restart(&h)).is_some());
            h.ack();
            assert!(wake(&restart(&h)).is_none());
            let mut replaced = read(&[Failing, Passing]);
            replaced.runs[0].id = "replacement".into();
            h.observe(replaced, false, None).unwrap();
            assert!(wake(&h).unwrap().contains("replacement"));
        }
    }
    #[test]
    fn expiry_outlives_failed_reads() {
        let mut h = History::default();
        h.expect("b".into());
        for _ in 0..3 {
            h.observe(snap("a", &[]), false, None).unwrap()
        }
        h.failures = 1;
        assert!(wake(&h).unwrap().contains("expected b"));
    }
    #[test]
    fn matched_replacement_allows_green() {
        let mut h = History::default();
        h.observe(snap("a", &[Failing]), true, Some("0".into()))
            .unwrap();
        h.observe(snap("a", &[Passing, Passing]), false, None)
            .unwrap();
        assert!(wake(&h).is_some());
    }
    #[test]
    fn silence_is_timed_per_head() {
        let mut h = History::default();
        assert_eq!(h.silent(5), None);
        h.observe(snap("a", &[]), true, None).unwrap();
        assert_eq!(h.silent(10), Some(Duration::ZERO));
        assert_eq!(h.silent(70), Some(Duration::from_millis(60)));
        h.observe(snap("b", &[]), false, None).unwrap();
        assert_eq!(h.silent(80), Some(Duration::ZERO));
        h.observe(snap("b", &[Pending]), false, None).unwrap();
        assert_eq!(h.silent(90), None);
        h.observe(snap("b", &[]), false, None).unwrap();
        assert_eq!(h.silent(100), Some(Duration::ZERO));
        h.expect("c".into());
        assert_eq!(h.silent(200), None);
    }
    #[test]
    fn delayed_rerun_is_explicit() {
        let mut h = History::default();
        h.expect("new".into());
        assert!(
            h.observe(snap("old", &[Failing]), true, Some("0".into()))
                .is_err()
        );
    }
    #[test]
    fn many_failures_fit_the_wire() {
        let mut h = History::default();
        let mut s = snap("a", &vec![Failing; 17000]);
        for r in &mut s.runs {
            r.name = "é".repeat(512);
        }
        h.observe(s, false, None).unwrap();
        assert!(wake(&h).unwrap().len() < chasm_shim_protocol::MAX_WRITE);
    }
    #[test]
    fn outage_warning_once_and_recovery_discards_pending() {
        let mut h = History::default();
        for delivered in [false, true] {
            for i in 1..=3 {
                h.failures = i;
                assert_eq!(wake(&h).is_some(), i == 3)
            }
            if delivered {
                h.ack();
                assert!(wake(&h).is_none())
            }
            h.observe(snap("a", &[]), false, None).unwrap();
            assert!(wake(&h).is_none());
        }
    }
    fn reading(head: &str, attempt: Option<u64>, states: &[Checks]) -> Reading {
        let mut snapshot = snap(head, states);
        for r in &mut snapshot.runs {
            r.id = format!("{}-{}", attempt.unwrap_or(0), r.id);
        }
        Reading {
            snapshot,
            attempt,
            unrun: BTreeSet::new(),
            earlier: BTreeSet::new(),
        }
    }
    #[test]
    fn each_attempt_of_a_run_is_told_by_itself() {
        let mut h = History::default();
        h.follow(reading("a", Some(1), &[Failing]), None, false)
            .unwrap();
        h.ack();
        // The new attempt still lists a job the first one failed.
        let mut second = reading("a", Some(2), &[Failing, Pending]);
        second.snapshot.rollup = Some(Pending);
        second.earlier.insert("2-0".into());
        h.follow(second, None, false).unwrap();
        assert_eq!(wake(&h), None);
        assert!(
            h.describe("url", true, true)
                .unwrap()
                .contains("from an earlier attempt")
        );
        // Green of one attempt doesn't stand for that of the next, though
        // the next was never seen running.
        for attempt in [3, 4] {
            h.follow(reading("a", Some(attempt), &[Passing]), None, false)
                .unwrap();
            assert!(wake(&h).unwrap().contains(&format!("attempt {attempt}")));
            h.ack();
            assert_eq!(wake(&h), None);
        }
    }
    #[test]
    fn a_job_no_runner_took_is_no_failed_test() {
        let mut h = History::default();
        let mut r = reading("a", Some(1), &[Failing, Failing]);
        r.unrun.insert("1-0".into());
        h.follow(r, None, false).unwrap();
        let text = wake(&h).unwrap();
        assert!(
            text.contains("test · cancelled before a runner took it, nothing ran · run 1-0"),
            "{text}"
        );
        assert!(text.contains("test · Failing · run 1-1"), "{text}");
        assert!(text.contains("1 failed, 1 never ran, 0 running"), "{text}");
    }
    #[test]
    fn green_of_open_checks_has_to_hold() {
        let enough = Duration::from_millis(60);
        let mut h = History::default();
        let read = |h: &mut History, at: u64, states: &[Checks]| {
            h.follow(reading("a", None, states), None, false).unwrap();
            h.hold(at, enough)
        };
        assert_eq!(read(&mut h, 10, &[Passing]), Some(enough));
        // Signing up to green doesn't use up telling that it held.
        h.ack();
        assert_eq!(wake(&h), None);
        assert!(h.describe("url", true, true).unwrap().contains("so far"));
        // A check that starts late begins the time anew.
        assert_eq!(
            read(&mut h, 60, &[Passing, Passing]),
            Some(Duration::from_millis(60))
        );
        assert_eq!(h.held_for(70), Some(Duration::from_millis(10)));
        assert_eq!(read(&mut h, 120, &[Passing, Passing]), None);
        assert!(wake(&h).is_some());
        h.ack();
        assert_eq!(wake(&h), None);
        // One that starts after that is told in its turn.
        assert_eq!(read(&mut h, 130, &[Passing, Passing, Pending]), None);
        assert_eq!(wake(&h), None);
        read(&mut h, 140, &[Passing; 3]);
        assert_eq!(wake(&h), None);
        read(&mut h, 200, &[Passing; 3]);
        assert!(wake(&h).is_some());
    }
    #[test]
    fn a_moved_tag_is_told_once_with_its_first_commit() {
        let mut h = History::default();
        h.follow(reading("a", None, &[Passing]), None, true)
            .unwrap();
        h.ack();
        for head in ["b", "c"] {
            h.follow(reading(head, None, &[Pending]), None, true)
                .unwrap();
            let text = h.describe("url", false, false).unwrap();
            assert!(text.contains(&format!("moved from a to {head}")), "{text}");
        }
        h.ack();
        assert_eq!(h.describe("url", false, false), None);
        h.follow(reading("d", None, &[]), None, true).unwrap();
        h.follow(reading("c", None, &[]), None, true).unwrap();
        assert_eq!(h.describe("url", false, false), None);
        // One waited for isn't news.
        h.expect("e".into());
        h.follow(reading("e", None, &[]), None, true).unwrap();
        assert_eq!(h.describe("url", false, false), None);
    }
}
