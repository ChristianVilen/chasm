//! Which items of a complete, validated scan alert.
//!
//! [`observe`] decides one key from its previous memory and its new verdict.
//! [`reconcile`] applies it across a scan: explicit exclusions, silent
//! initialization, duplicate keys and lifetime. Both are pure. A failed,
//! partial or truncated scan never reaches them, so it changes no memory and
//! leaves the baseline uncommitted.
#![cfg_attr(not(test), allow(dead_code, reason = "used by the watch store"))]

use std::collections::{HashMap, HashSet};

use chasm_protocol::{WatchLifetime, WatchProposal, WatchTrigger};

/// What makes an item alert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trigger {
    /// An item first seen after the baseline that qualifies, once per key.
    New,
    /// A qualifying item not yet reported, including on the first scan.
    FirstQualifying,
    /// A confirmed false to true change of an item's verdict.
    Crossing,
}

impl Trigger {
    /// Whether the first complete scan records state without alerting.
    fn silent_init(self) -> bool {
        self != Trigger::FirstQualifying
    }
}

/// When a watch ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lifetime {
    /// After the first scan with a hit, delivering all of that scan's hits.
    Once,
    /// Until stopped.
    Ongoing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rule {
    pub trigger: Trigger,
    pub lifetime: Lifetime,
}

impl From<WatchTrigger> for Trigger {
    fn from(t: WatchTrigger) -> Self {
        match t {
            WatchTrigger::New {} => Trigger::New,
            WatchTrigger::FirstQualifying {} => Trigger::FirstQualifying,
            WatchTrigger::Crossing {} => Trigger::Crossing,
        }
    }
}

impl From<WatchLifetime> for Lifetime {
    fn from(l: WatchLifetime) -> Self {
        match l {
            WatchLifetime::Ongoing {} => Lifetime::Ongoing,
            WatchLifetime::Once {} => Lifetime::Once,
        }
    }
}

impl From<&WatchProposal> for Rule {
    fn from(p: &WatchProposal) -> Self {
        Rule {
            trigger: p.trigger.into(),
            lifetime: p.lifetime.into(),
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
}

/// Memory for a key known before the watch starts, such as a discussed
/// listing. `last` is its known verdict, if any. A seed is never reported
/// and never a new arrival: a seeded key cannot alert for [`Trigger::New`],
/// and a seeded `Some(false)` lets a [`Trigger::Crossing`] alert on its first
/// `true`.
pub(crate) fn seed(last: Option<bool>) -> Memory {
    Memory {
        last,
        reported: false,
        pending_new: false,
    }
}

/// Decides one key present in a validated scan. `verdict` `None` is an
/// explicit unknown: it keeps the previous memory. During `baseline` the key
/// is recorded without alerting.
fn observe(
    trigger: Trigger,
    before: Option<Memory>,
    verdict: Option<bool>,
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
            Trigger::New => m.pending_new && !m.reported,
            Trigger::FirstQualifying => !m.reported,
            Trigger::Crossing => m.last == Some(false),
        };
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

/// A scan that must not commit.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ScanError {
    /// One key is both a match and a non-match. Indices of the first entry
    /// and the disagreeing one.
    Contradictory(usize, usize),
}

/// Applies `rule` to a complete scan. `baseline_done` is whether a previous
/// scan of the watch committed. `previous` holds the stored memory of the
/// scan's keys; a missing key has never been recorded.
///
/// Ignored keys are skipped entirely. Entries for one key combine at the
/// first index, a definite verdict overriding an unknown one; a match and a
/// non-match for one key reject the scan. Until the baseline is done,
/// unrecorded keys are recorded silently, except under
/// [`Trigger::FirstQualifying`]. A seeded key is recorded, so a seeded
/// crossing can alert on the first scan.
pub(crate) fn reconcile(
    rule: Rule,
    baseline_done: bool,
    ignored: &HashSet<String>,
    previous: &HashMap<String, Memory>,
    scan: &[Observation<'_>],
) -> Result<Reconciled, ScanError> {
    let mut slot: HashMap<&str, usize> = HashMap::with_capacity(scan.len());
    let mut merged: Vec<(usize, Option<bool>)> = Vec::with_capacity(scan.len());
    for (i, o) in scan.iter().enumerate() {
        if ignored.contains(o.key) {
            continue;
        }
        let Some(&s) = slot.get(o.key) else {
            slot.insert(o.key, merged.len());
            merged.push((i, o.verdict));
            continue;
        };
        let (first, verdict) = &mut merged[s];
        match (*verdict, o.verdict) {
            (Some(a), Some(b)) if a != b => return Err(ScanError::Contradictory(*first, i)),
            (None, b) => *verdict = b,
            _ => {}
        }
    }
    let mut out = Reconciled::default();
    for (i, verdict) in merged {
        let before = previous.get(scan[i].key).copied();
        let baseline = !baseline_done && rule.trigger.silent_init() && before.is_none();
        let (after, alert) = observe(rule.trigger, before, verdict, baseline);
        if before != Some(after) {
            out.writes.push((i, after));
        }
        if alert {
            out.hits.push(i);
        }
    }
    out.ended = rule.lifetime == Lifetime::Once && !out.hits.is_empty();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Lifetime::*;
    use Trigger::*;

    #[test]
    fn prices() {
        for (trigger, expected) in [
            (New, vec![]),
            (FirstQualifying, vec![120]),
            (Crossing, vec![120, 110]),
        ] {
            let mut previous = None;
            let mut hits = vec![];
            for price in [200, 120, 100, 170, 110] {
                let baseline = previous.is_none() && trigger != FirstQualifying;
                let (m, alert) = observe(trigger, previous, Some(price < 150), baseline);
                if alert {
                    hits.push(price)
                }
                previous = Some(m);
            }
            assert_eq!(hits, expected);
        }
    }

    #[test]
    fn new_sold_and_uncertain() {
        let (old, hit) = observe(New, None, Some(true), true);
        assert!(!hit && !observe(New, Some(old), Some(true), false).1);
        let (sold, hit) = observe(New, None, Some(false), false);
        assert!(!hit && !observe(New, Some(sold), Some(true), false).1);
        let (pending, hit) = observe(New, None, None, false);
        assert!(!hit);
        let (known, hit) = observe(New, Some(pending), Some(true), false);
        assert!(hit && !observe(New, Some(known), Some(true), false).1);
        assert!(observe(FirstQualifying, None, Some(true), false).1);
        assert_eq!(observe(Crossing, Some(known), None, false), (known, false));
        assert!(!observe(Crossing, Some(known), Some(true), false).1);
    }

    /// A watch as the store keeps it: memory per key and whether a scan has
    /// committed. Only an `Ok` reconciliation is applied.
    struct Watch {
        rule: Rule,
        ignored: HashSet<String>,
        items: HashMap<String, Memory>,
        baseline_done: bool,
        ended: bool,
    }

    impl Watch {
        fn new(trigger: Trigger, lifetime: Lifetime) -> Self {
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
        fn scan(&mut self, entries: &[(&str, Option<bool>)]) -> Result<Vec<String>, ScanError> {
            assert!(!self.ended, "an ended watch runs no checks");
            let scan: Vec<_> = entries
                .iter()
                .map(|&(key, verdict)| Observation { key, verdict })
                .collect();
            let out = reconcile(
                self.rule,
                self.baseline_done,
                &self.ignored,
                &self.items,
                &scan,
            )?;
            for &(i, m) in &out.writes {
                self.items.insert(scan[i].key.into(), m);
            }
            self.baseline_done = true;
            self.ended = out.ended;
            Ok(out.hits.iter().map(|&i| scan[i].key.to_string()).collect())
        }
    }

    const YES: Option<bool> = Some(true);
    const NO: Option<bool> = Some(false);
    const UNKNOWN: Option<bool> = None;

    #[test]
    fn baseline_failure_leaves_the_next_scan_silent() {
        let mut w = Watch::new(New, Ongoing);
        assert_eq!(
            w.scan(&[("a", YES), ("a", NO)]),
            Err(ScanError::Contradictory(0, 1))
        );
        assert!(!w.baseline_done && w.items.is_empty());
        assert_eq!(
            w.scan(&[("a", YES), ("b", UNKNOWN)]).unwrap(),
            [] as [&str; 0]
        );
        assert!(w.baseline_done);
        assert_eq!(w.items["b"], Memory::default());
        assert_eq!(
            w.scan(&[("a", YES), ("b", YES), ("c", YES)]).unwrap(),
            ["c"]
        );
    }

    #[test]
    fn empty_scan_commits_the_baseline() {
        let mut w = Watch::new(New, Ongoing);
        assert_eq!(w.scan(&[]).unwrap(), [] as [&str; 0]);
        assert!(w.baseline_done);
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), ["a"]);
    }

    #[test]
    fn first_qualifying_reports_current_matches() {
        let mut w = Watch::new(FirstQualifying, Ongoing);
        assert_eq!(w.scan(&[("a", YES), ("b", NO)]).unwrap(), ["a"]);
        assert_eq!(w.scan(&[("a", YES), ("b", YES)]).unwrap(), ["b"]);
        assert_eq!(w.scan(&[("a", YES), ("b", YES)]).unwrap(), [] as [&str; 0]);
    }

    #[test]
    fn explicit_ignore() {
        let mut w = Watch::new(FirstQualifying, Ongoing).ignore("a");
        assert_eq!(w.scan(&[("a", YES), ("b", YES)]).unwrap(), ["b"]);
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), [] as [&str; 0]);
        assert!(!w.items.contains_key("a"));
        let mut w = Watch::new(New, Ongoing).ignore("late");
        w.scan(&[("a", YES)]).unwrap();
        assert_eq!(w.scan(&[("late", YES), ("b", YES)]).unwrap(), ["b"]);
    }

    #[test]
    fn unknown_between_two_positive_checks() {
        let mut w = Watch::new(Crossing, Ongoing);
        w.scan(&[("a", NO)]).unwrap();
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), ["a"]);
        let known = w.items["a"];
        w.scan(&[("a", UNKNOWN)]).unwrap();
        assert_eq!(w.items["a"], known);
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), [] as [&str; 0]);

        let mut w = Watch::new(FirstQualifying, Ongoing);
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), ["a"]);
        w.scan(&[("a", UNKNOWN)]).unwrap();
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), [] as [&str; 0]);

        let mut w = Watch::new(New, Ongoing);
        w.scan(&[]).unwrap();
        assert_eq!(w.scan(&[("a", UNKNOWN)]).unwrap(), [] as [&str; 0]);
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), ["a"]);
        w.scan(&[("a", UNKNOWN)]).unwrap();
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), [] as [&str; 0]);
    }

    #[test]
    fn unknown_on_a_new_crossing_key_does_not_arm_it() {
        let mut w = Watch::new(Crossing, Ongoing);
        w.scan(&[]).unwrap();
        w.scan(&[("a", UNKNOWN)]).unwrap();
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), [] as [&str; 0]);
        w.scan(&[("a", NO)]).unwrap();
        assert_eq!(w.scan(&[("a", YES)]).unwrap(), ["a"]);
    }

    #[test]
    fn duplicate_ids() {
        let mut w = Watch::new(FirstQualifying, Ongoing);
        assert_eq!(w.scan(&[("a", YES), ("b", NO), ("a", YES)]).unwrap(), ["a"]);
        let mut w = Watch::new(Crossing, Ongoing);
        w.scan(&[("a", NO)]).unwrap();
        assert_eq!(
            w.scan(&[("a", NO), ("a", YES)]),
            Err(ScanError::Contradictory(0, 1))
        );
        assert_eq!(w.items["a"].last, NO);
        assert_eq!(
            w.scan(&[("a", UNKNOWN), ("b", NO), ("a", YES)]).unwrap(),
            ["a"]
        );

        let mut w = Watch::new(New, Ongoing).ignore("x");
        w.scan(&[]).unwrap();
        assert_eq!(
            w.scan(&[("x", NO), ("a", YES), ("x", YES), ("a", UNKNOWN)])
                .unwrap(),
            ["a"]
        );
    }

    #[test]
    fn multiple_hits_on_the_final_scan() {
        let scan = [("a", YES), ("b", NO), ("c", YES), ("d", YES)];
        let mut once = Watch::new(New, Once);
        once.scan(&[("old", YES)]).unwrap();
        assert!(!once.ended);
        assert_eq!(once.scan(&scan).unwrap(), ["a", "c", "d"]);
        assert!(once.ended);

        let mut ongoing = Watch::new(New, Ongoing);
        ongoing.scan(&[("old", YES)]).unwrap();
        assert_eq!(ongoing.scan(&scan).unwrap(), ["a", "c", "d"]);
        assert!(!ongoing.ended);

        let mut first = Watch::new(FirstQualifying, Once);
        assert_eq!(first.scan(&scan).unwrap(), ["a", "c", "d"]);
        assert!(first.ended);

        let mut quiet = Watch::new(FirstQualifying, Once);
        quiet.scan(&[("b", NO)]).unwrap();
        assert!(!quiet.ended);
    }

    #[test]
    fn seeds() {
        for m in [seed(None), seed(NO), seed(YES)] {
            assert!(!m.reported && !m.pending_new);
        }

        let mut w = Watch::new(New, Ongoing).seed("discussed", None);
        w.scan(&[]).unwrap();
        assert_eq!(w.scan(&[("discussed", YES), ("b", YES)]).unwrap(), ["b"]);

        let mut w = Watch::new(Crossing, Ongoing)
            .seed("above", NO)
            .seed("below", YES);
        assert_eq!(
            w.scan(&[("above", YES), ("below", YES)]).unwrap(),
            ["above"]
        );

        let mut w = Watch::new(FirstQualifying, Once).seed("seen at 200", NO);
        assert_eq!(w.scan(&[("seen at 200", YES)]).unwrap(), ["seen at 200"]);
    }
}
