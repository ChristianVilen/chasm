//! Which items of a complete, validated scan alert.
//!
//! [`observe`] decides one key from its previous memory and its new verdict.
//! [`reconcile`] applies it across a scan: explicit exclusions, silent
//! initialization and lifetime. Both are pure. A failed, partial or
//! truncated scan never reaches them, so it changes no memory and leaves
//! the baseline uncommitted.

use std::collections::{HashMap, HashSet};

use chasm_protocol::{WatchLifetime, WatchProposal, WatchTrigger};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rule {
    pub trigger: WatchTrigger,
    pub lifetime: WatchLifetime,
}

impl Rule {
    /// Whether the first complete scan records state without alerting.
    pub(crate) fn silent_init(self) -> bool {
        self.trigger != WatchTrigger::FirstQualifying {}
    }
}

impl From<&WatchProposal> for Rule {
    fn from(p: &WatchProposal) -> Self {
        Rule {
            trigger: p.trigger,
            lifetime: p.lifetime,
        }
    }
}

/// What a watch remembers about one key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Memory {
    /// The previous definite verdict.
    pub last: Option<bool>,
    /// Whether the key has alerted.
    pub reported: bool,
    /// Whether the key is still eligible as a new arrival.
    pub pending_new: bool,
    /// A hash of its content when it was last judged, kept only under
    /// [`WatchTrigger::Changed`].
    pub content: Option<i64>,
}

/// Memory for a key known before the watch starts, such as a discussed
/// issue. `last` is its known verdict, if any. While remembered, a seed
/// is never reported and never a new arrival: a seeded key cannot alert for
/// [`WatchTrigger::New`], and a seeded `Some(false)` lets a
/// [`WatchTrigger::Crossing`] alert on its first `true`. A seed has no
/// content, so its first sighting under [`WatchTrigger::Changed`] is
/// recorded silently.
pub(crate) fn seed(last: Option<bool>) -> Memory {
    Memory {
        last,
        reported: false,
        pending_new: false,
        content: None,
    }
}

/// Decides one key present in a validated scan, whose content hashes to
/// `content`. `verdict` `None` is an explicit unknown: it keeps the
/// previous memory, so a change it hides is judged on a later scan.
/// During `baseline` the key is recorded without alerting.
fn observe(
    trigger: WatchTrigger,
    before: Option<Memory>,
    verdict: Option<bool>,
    content: i64,
    baseline: bool,
) -> (Memory, bool) {
    let mut m = before.unwrap_or(Memory {
        pending_new: !baseline,
        ..Memory::default()
    });
    let Some(yes) = verdict else {
        return (m, false);
    };
    let alert = !baseline
        && yes
        && match trigger {
            WatchTrigger::New {} => m.pending_new && !m.reported,
            WatchTrigger::FirstQualifying {} => !m.reported,
            WatchTrigger::Crossing {} => m.last == Some(false),
            WatchTrigger::Changed {} => m.content.is_some_and(|c| c != content),
        };
    if trigger == (WatchTrigger::Changed {}) {
        m.content = Some(content);
    }
    m.last = Some(yes);
    m.pending_new = false;
    m.reported |= alert;
    (m, alert)
}

/// One entry of a complete, validated scan.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Observation<'a> {
    pub key: &'a str,
    /// The model's verdict, `None` for an explicit unknown.
    pub verdict: Option<bool>,
    /// A hash of its judged content.
    pub content: i64,
}

/// The effect of one scan. Applying it commits the scan, which also commits
/// the watch's baseline.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Reconciled {
    /// Scan indices with their key's new memory, only where it changed.
    pub writes: Vec<(usize, Memory)>,
    /// Scan indices that alert, in scan order, delivered as one batch.
    pub hits: Vec<usize>,
    /// The watch's lifetime is satisfied and it ends with this scan.
    pub ended: bool,
}

/// Applies `rule` to a complete scan, whose keys are distinct.
/// `baseline_done` is whether a previous scan of the watch committed.
/// `previous` holds the stored memory of the scan's keys; a missing key has
/// never been recorded.
///
/// Ignored keys are skipped entirely. Until the baseline is done,
/// unrecorded keys are recorded silently, except under
/// [`WatchTrigger::FirstQualifying`]. A seeded key is recorded, so a seeded
/// crossing can alert on the first scan.
pub(crate) fn reconcile(
    rule: Rule,
    baseline_done: bool,
    ignored: &HashSet<String>,
    previous: &HashMap<String, Memory>,
    scan: &[Observation<'_>],
) -> Reconciled {
    let mut out = Reconciled::default();
    for (i, o) in scan.iter().enumerate() {
        if ignored.contains(o.key) {
            continue;
        }
        let before = previous.get(o.key).copied();
        let baseline = !baseline_done && rule.silent_init() && before.is_none();
        let (after, alert) = observe(rule.trigger, before, o.verdict, o.content, baseline);
        if before != Some(after) {
            out.writes.push((i, after));
        }
        if alert {
            out.hits.push(i);
        }
    }
    out.ended = rule.lifetime == WatchLifetime::Once {} && !out.hits.is_empty();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW: WatchTrigger = WatchTrigger::New {};
    const FIRST: WatchTrigger = WatchTrigger::FirstQualifying {};
    const CROSSING: WatchTrigger = WatchTrigger::Crossing {};
    const CHANGED: WatchTrigger = WatchTrigger::Changed {};
    const ONCE: WatchLifetime = WatchLifetime::Once {};
    const ONGOING: WatchLifetime = WatchLifetime::Ongoing {};

    /// A value read over five checks, qualifying below 150.
    #[test]
    fn a_value_over_time() {
        for (trigger, expected) in [
            (NEW, vec![]),
            (FIRST, vec![120]),
            (CROSSING, vec![120, 110]),
        ] {
            let mut previous = None;
            let mut hits = vec![];
            for value in [200, 120, 100, 170, 110] {
                let baseline = previous.is_none() && trigger != FIRST;
                let (m, alert) = observe(trigger, previous, Some(value < 150), 0, baseline);
                if alert {
                    hits.push(value)
                }
                previous = Some(m);
            }
            assert_eq!(hits, expected);
        }
    }

    #[test]
    fn new_closed_and_uncertain() {
        let (old, hit) = observe(NEW, None, Some(true), 0, true);
        assert!(!hit && !observe(NEW, Some(old), Some(true), 0, false).1);
        let (closed, hit) = observe(NEW, None, Some(false), 0, false);
        assert!(!hit && !observe(NEW, Some(closed), Some(true), 0, false).1);
        let (pending, hit) = observe(NEW, None, None, 0, false);
        assert!(!hit);
        let (known, hit) = observe(NEW, Some(pending), Some(true), 0, false);
        assert!(hit && !observe(NEW, Some(known), Some(true), 0, false).1);
        assert!(observe(FIRST, None, Some(true), 0, false).1);
        assert_eq!(
            observe(CROSSING, Some(known), None, 0, false),
            (known, false)
        );
        assert!(!observe(CROSSING, Some(known), Some(true), 0, false).1);
    }

    /// A watch as the store keeps it: memory per key and whether a scan has
    /// committed.
    struct Watch {
        rule: Rule,
        ignored: HashSet<String>,
        items: HashMap<String, Memory>,
        baseline_done: bool,
        ended: bool,
    }

    impl Watch {
        fn new(trigger: WatchTrigger, lifetime: WatchLifetime) -> Self {
            Watch {
                rule: Rule { trigger, lifetime },
                ignored: HashSet::new(),
                items: HashMap::new(),
                baseline_done: false,
                ended: false,
            }
        }

        fn ignore(mut self, key: &str) -> Self {
            self.ignored.insert(key.into());
            self
        }

        fn seed(mut self, key: &str, last: Option<bool>) -> Self {
            self.items.insert(key.into(), seed(last));
            self
        }

        /// Reconciles a scan of `(key, verdict)` and applies it, returning
        /// the keys that alert.
        fn scan(&mut self, entries: &[(&str, Option<bool>)]) -> Vec<String> {
            let entries: Vec<_> = entries.iter().map(|&(k, v)| (k, v, 0)).collect();
            self.scan_content(&entries)
        }

        /// [`Self::scan`] of `(key, verdict, content)`.
        fn scan_content(&mut self, entries: &[(&str, Option<bool>, i64)]) -> Vec<String> {
            assert!(!self.ended, "an ended watch runs no checks");
            let scan: Vec<_> = entries
                .iter()
                .map(|&(key, verdict, content)| Observation {
                    key,
                    verdict,
                    content,
                })
                .collect();
            let out = reconcile(
                self.rule,
                self.baseline_done,
                &self.ignored,
                &self.items,
                &scan,
            );
            for &(i, m) in &out.writes {
                self.items.insert(scan[i].key.into(), m);
            }
            self.baseline_done = true;
            self.ended = out.ended;
            out.hits.iter().map(|&i| scan[i].key.to_string()).collect()
        }
    }

    const YES: Option<bool> = Some(true);
    const NO: Option<bool> = Some(false);
    const UNKNOWN: Option<bool> = None;

    #[test]
    fn empty_scan_commits_the_baseline() {
        let mut w = Watch::new(NEW, ONGOING);
        assert_eq!(w.scan(&[]), [] as [&str; 0]);
        assert!(w.baseline_done);
        assert_eq!(w.scan(&[("a", YES)]), ["a"]);
    }

    #[test]
    fn first_qualifying_reports_current_matches() {
        let mut w = Watch::new(FIRST, ONGOING);
        assert_eq!(w.scan(&[("a", YES), ("b", NO)]), ["a"]);
        assert_eq!(w.scan(&[("a", YES), ("b", YES)]), ["b"]);
        assert_eq!(w.scan(&[("a", YES), ("b", YES)]), [] as [&str; 0]);
    }

    #[test]
    fn explicit_ignore() {
        let mut w = Watch::new(FIRST, ONGOING).ignore("a");
        assert_eq!(w.scan(&[("a", YES), ("b", YES)]), ["b"]);
        assert_eq!(w.scan(&[("a", YES)]), [] as [&str; 0]);
        assert!(!w.items.contains_key("a"));
        let mut w = Watch::new(NEW, ONGOING).ignore("late");
        w.scan(&[("a", YES)]);
        assert_eq!(w.scan(&[("late", YES), ("b", YES)]), ["b"]);
    }

    #[test]
    fn unknown_between_two_positive_checks() {
        let mut w = Watch::new(CROSSING, ONGOING);
        w.scan(&[("a", NO)]);
        assert_eq!(w.scan(&[("a", YES)]), ["a"]);
        let known = w.items["a"];
        w.scan(&[("a", UNKNOWN)]);
        assert_eq!(w.items["a"], known);
        assert_eq!(w.scan(&[("a", YES)]), [] as [&str; 0]);

        let mut w = Watch::new(FIRST, ONGOING);
        assert_eq!(w.scan(&[("a", YES)]), ["a"]);
        w.scan(&[("a", UNKNOWN)]);
        assert_eq!(w.scan(&[("a", YES)]), [] as [&str; 0]);

        let mut w = Watch::new(NEW, ONGOING);
        w.scan(&[]);
        assert_eq!(w.scan(&[("a", UNKNOWN)]), [] as [&str; 0]);
        assert_eq!(w.scan(&[("a", YES)]), ["a"]);
        w.scan(&[("a", UNKNOWN)]);
        assert_eq!(w.scan(&[("a", YES)]), [] as [&str; 0]);
    }

    #[test]
    fn unknown_on_a_new_crossing_key_does_not_arm_it() {
        let mut w = Watch::new(CROSSING, ONGOING);
        w.scan(&[]);
        w.scan(&[("a", UNKNOWN)]);
        assert_eq!(w.scan(&[("a", YES)]), [] as [&str; 0]);
        w.scan(&[("a", NO)]);
        assert_eq!(w.scan(&[("a", YES)]), ["a"]);
    }

    #[test]
    fn multiple_hits_on_the_final_scan() {
        let scan = [("a", YES), ("b", NO), ("c", YES), ("d", YES)];
        let mut once = Watch::new(NEW, ONCE);
        once.scan(&[("old", YES)]);
        assert!(!once.ended);
        assert_eq!(once.scan(&scan), ["a", "c", "d"]);
        assert!(once.ended);

        let mut ongoing = Watch::new(NEW, ONGOING);
        ongoing.scan(&[("old", YES)]);
        assert_eq!(ongoing.scan(&scan), ["a", "c", "d"]);
        assert!(!ongoing.ended);

        let mut first = Watch::new(FIRST, ONCE);
        assert_eq!(first.scan(&scan), ["a", "c", "d"]);
        assert!(first.ended);

        let mut quiet = Watch::new(FIRST, ONCE);
        quiet.scan(&[("b", NO)]);
        assert!(!quiet.ended);
    }

    #[test]
    fn seeds() {
        for m in [seed(None), seed(NO), seed(YES)] {
            assert!(!m.reported && !m.pending_new);
        }

        let mut w = Watch::new(NEW, ONGOING).seed("discussed", None);
        w.scan(&[]);
        assert_eq!(w.scan(&[("discussed", YES), ("b", YES)]), ["b"]);

        let mut w = Watch::new(CROSSING, ONGOING)
            .seed("above", NO)
            .seed("below", YES);
        assert_eq!(w.scan(&[("above", YES), ("below", YES)]), ["above"]);

        let mut w = Watch::new(FIRST, ONCE).seed("seen open", NO);
        assert_eq!(w.scan(&[("seen open", YES)]), ["seen open"]);

        let mut w = Watch::new(CHANGED, ONGOING).seed("known", YES);
        assert_eq!(w.scan_content(&[("known", YES, 1)]), [] as [&str; 0]);
        assert_eq!(w.scan_content(&[("known", YES, 2)]), ["known"]);
    }

    #[test]
    fn changed_reports_each_change_of_a_known_item_once() {
        let mut w = Watch::new(CHANGED, ONGOING);
        // The first scan is recorded silently.
        assert_eq!(w.scan_content(&[("a", YES, 1)]), [] as [&str; 0]);
        // Unchanged is silent.
        assert_eq!(w.scan_content(&[("a", YES, 1)]), [] as [&str; 0]);
        // A change alerts once.
        assert_eq!(w.scan_content(&[("a", YES, 2)]), ["a"]);
        assert_eq!(w.scan_content(&[("a", YES, 2)]), [] as [&str; 0]);
        // Changing back is another change.
        assert_eq!(w.scan_content(&[("a", YES, 1)]), ["a"]);
        // An item's first sighting is recorded silently, then its change
        // alerts.
        assert_eq!(
            w.scan_content(&[("a", YES, 1), ("b", YES, 5)]),
            [] as [&str; 0]
        );
        assert_eq!(w.scan_content(&[("a", YES, 1), ("b", YES, 6)]), ["b"]);
        // An item gone for a scan keeps its content.
        w.scan_content(&[("b", YES, 6)]);
        assert_eq!(w.scan_content(&[("a", YES, 3), ("b", YES, 6)]), ["a"]);
    }

    #[test]
    fn changed_with_a_model_reports_only_changes_that_qualify() {
        let mut w = Watch::new(CHANGED, ONGOING);
        w.scan_content(&[("a", YES, 1)]);
        // A change to something that doesn't qualify is recorded silently.
        assert_eq!(w.scan_content(&[("a", NO, 2)]), [] as [&str; 0]);
        assert_eq!(w.scan_content(&[("a", YES, 2)]), [] as [&str; 0]);
        // An unknown verdict keeps the old content, so the change is
        // judged again on the next scan.
        assert_eq!(w.scan_content(&[("a", UNKNOWN, 3)]), [] as [&str; 0]);
        assert_eq!(w.items["a"].content, Some(2));
        assert_eq!(w.scan_content(&[("a", YES, 3)]), ["a"]);
        // Once ends with the first change.
        let mut once = Watch::new(CHANGED, ONCE);
        once.scan_content(&[("a", YES, 1)]);
        assert_eq!(once.scan_content(&[("a", YES, 2)]), ["a"]);
        assert!(once.ended);
    }

    #[test]
    fn only_changed_keeps_content() {
        for trigger in [NEW, FIRST, CROSSING] {
            let mut w = Watch::new(trigger, ONGOING);
            w.scan_content(&[("a", YES, 1)]);
            assert_eq!(w.items["a"].content, None, "{trigger:?}");
        }
    }
}
