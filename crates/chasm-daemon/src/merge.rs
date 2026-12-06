//! The order a run's evidence reaches its mapper: stdout lines and chasmd's
//! writes, as one stream.
//!
//! The shim numbers every record of a run, `out.idx` and `in.log` alike,
//! from one counter (`obs_seq`), and appends each record under the lock it
//! takes the number with, so the records hold every number and a reader
//! that sees one has every earlier one.
//!
//! A write takes its place at its `Accepted` record: the shim logs that
//! before any byte reaches the agent, so everything the agent says about
//! the write comes later. It is evidence only once its `Written` record
//! shows every byte arrived; a `Failed` write, or one whose outcome the
//! run never recorded, is left out.
//!
//! A live run passes evidence only once nothing before it can change: every
//! earlier number is seen, and every earlier write has its outcome. Until
//! then a line waits. A run whose end is recorded has final files, so
//! nothing waits: missing numbers are gone and undecided writes never
//! happened. Either way, the same files give the same stream, so a run
//! decoded live, after a restart or in a rebuild gives the same events.

use std::collections::{BTreeMap, HashMap};

use chasm_model::RunEvidence;
use chasm_run::session_dir::InRecord;

/// Whether a run's evidence may still grow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The run is live: wait for what isn't known yet.
    Live,
    /// The run's end is recorded: what isn't there never will be.
    Final,
}

/// A write that reached the agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Write {
    /// Its `Accepted` record's.
    pub obs_seq: u64,
    pub req_id: u128,
    pub wall_ms: i64,
    pub payload: Vec<u8>,
}

impl Write {
    pub fn evidence(&self) -> RunEvidence<'_> {
        RunEvidence::In {
            req_id: self.req_id,
            bytes: &self.payload,
            at_ms: self.wall_ms,
        }
    }
}

#[derive(Debug)]
enum Seen {
    Line,
    Write {
        write: Write,
        written: Option<bool>,
    },
    /// A write's `Written` or `Failed` record.
    Outcome,
}

impl Seen {
    /// A write whose outcome isn't known yet.
    fn undecided(&self) -> bool {
        matches!(self, Seen::Write { written: None, .. })
    }
}

/// One run's merge state. See the module docs.
#[derive(Debug, Default)]
pub(crate) struct Merge {
    /// Every number up to this one is passed.
    at: u64,
    /// Records after `at`, by number.
    seen: BTreeMap<u64, Seen>,
    /// The number of each write after `at`, by `req_id`.
    writes: HashMap<u128, u64>,
}

impl Merge {
    #[cfg(test)]
    pub fn at(&self) -> u64 {
        self.at
    }

    /// Takes the `out.idx` record of a line.
    pub fn line(&mut self, obs_seq: u64) {
        if obs_seq > self.at {
            self.seen.insert(obs_seq, Seen::Line);
        }
    }

    /// Takes an `in.log` record.
    pub fn record(&mut self, record: InRecord) {
        match record {
            InRecord::Accepted {
                req_id,
                obs_seq,
                wall_ms,
                payload,
                ..
            } => {
                if obs_seq <= self.at {
                    return;
                }
                let write = Write {
                    obs_seq,
                    req_id,
                    wall_ms: wall_ms as i64,
                    payload,
                };
                self.writes.insert(req_id, obs_seq);
                self.seen.insert(
                    obs_seq,
                    Seen::Write {
                        write,
                        written: None,
                    },
                );
            }
            InRecord::Written { req_id, obs_seq } | InRecord::Failed { req_id, obs_seq } => {
                let ok = matches!(record, InRecord::Written { .. });
                if let Some(at) = self.writes.get(&req_id)
                    && let Some(Seen::Write { written, .. }) = self.seen.get_mut(at)
                {
                    written.get_or_insert(ok);
                }
                if obs_seq > self.at {
                    self.seen.insert(obs_seq, Seen::Outcome);
                }
            }
        }
    }

    /// The writes that come before the line numbered `obs_seq`, which is
    /// passed with them. `None` if a live line has to wait, or `obs_seq`
    /// is `None`: the line has no `out.idx` record yet. A final line
    /// without one comes after what was passed, with no writes.
    pub fn before(&mut self, obs_seq: Option<u64>, mode: Mode) -> Option<Vec<Write>> {
        let Some(obs_seq) = obs_seq else {
            return (mode == Mode::Final).then(Vec::new);
        };
        if obs_seq <= self.at {
            return Some(Vec::new());
        }
        if mode == Mode::Live {
            let mut before = self.seen.range(..obs_seq);
            let all_seen = before.clone().count() as u64 == obs_seq - self.at - 1;
            if !all_seen || before.any(|(_, seen)| seen.undecided()) {
                return None;
            }
        }
        Some(self.pass(obs_seq))
    }

    /// The writes after the last line passed, up to number `limit`, while
    /// none waits for a later line: those a live run can pass now, or
    /// every one of a final run. Passes them.
    pub fn after(&mut self, limit: u64, mode: Mode) -> Vec<Write> {
        let mut to = self.at;
        if limit <= self.at {
            return Vec::new();
        }
        for (&n, seen) in self.seen.range(self.at + 1..=limit) {
            if mode == Mode::Live && (n != to + 1 || matches!(seen, Seen::Line) || seen.undecided())
            {
                break;
            }
            to = n;
        }
        if to == self.at {
            return Vec::new();
        }
        self.pass(to)
    }

    /// Passes every number up to `to`, returning the writes that reached
    /// the agent, in order.
    fn pass(&mut self, to: u64) -> Vec<Write> {
        let rest = self.seen.split_off(&(to + 1));
        let passed = std::mem::replace(&mut self.seen, rest);
        self.at = to;
        let mut writes = Vec::new();
        for seen in passed.into_values() {
            if let Seen::Write { write, written } = seen {
                self.writes.remove(&write.req_id);
                if written == Some(true) {
                    writes.push(write);
                }
            }
        }
        writes
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn accepted(req_id: u128, obs_seq: u64) -> InRecord {
        InRecord::Accepted {
            req_id,
            epoch: 1,
            out_offset: 0,
            obs_seq,
            wall_ms: obs_seq,
            payload: vec![req_id as u8],
        }
    }

    fn ids(writes: &[Write]) -> Vec<u128> {
        writes.iter().map(|w| w.req_id).collect()
    }

    /// The agent's reply to a write can be numbered before the write's
    /// `Written`: the line waits for it, and comes after the write.
    #[test]
    fn a_reply_before_its_written_record_waits_for_it() {
        let mut m = Merge::default();
        m.record(accepted(7, 1));
        m.line(2);
        assert_eq!(m.before(Some(2), Mode::Live), None);
        m.record(InRecord::Written {
            req_id: 7,
            obs_seq: 3,
        });
        assert_eq!(ids(&m.before(Some(2), Mode::Live).unwrap()), [7]);
        assert!(m.after(u64::MAX, Mode::Live).is_empty());
        assert_eq!(m.at(), 3);
    }

    #[test]
    fn a_line_waits_for_a_number_not_seen_yet() {
        let mut m = Merge::default();
        m.line(2);
        assert_eq!(m.before(Some(2), Mode::Live), None);
        assert_eq!(m.before(Some(2), Mode::Final), Some(vec![]));
    }

    #[test]
    fn failed_and_undecided_writes_are_left_out_of_a_final_run() {
        let mut m = Merge::default();
        m.record(accepted(1, 1));
        m.record(accepted(2, 2));
        m.record(InRecord::Failed {
            req_id: 1,
            obs_seq: 3,
        });
        assert!(m.after(u64::MAX, Mode::Live).is_empty());
        assert!(m.after(u64::MAX, Mode::Final).is_empty());
        assert_eq!(m.at(), 3);
    }

    /// Something in a run's shim trace, in the order the shim numbers it.
    #[derive(Clone, Debug)]
    enum Step {
        Line,
        /// Accepts a write, and later records it `Written` (or `Failed`)
        /// after `delay` more steps, or never.
        Write {
            ok: bool,
            delay: Option<u8>,
        },
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Fed {
        Line(u64),
        Write(u128),
    }

    /// The records a trace gives: for each, in number order, whether it is
    /// an `out.idx` record and the record.
    fn records(trace: &[Step]) -> Vec<(u64, Option<InRecord>)> {
        let mut out = Vec::new();
        let mut obs = 0;
        let mut due: Vec<(usize, u128, bool)> = Vec::new();
        for (i, step) in trace.iter().enumerate() {
            let mut settle = |out: &mut Vec<_>, obs: &mut u64, i| {
                while let Some(k) = due.iter().position(|d| d.0 <= i) {
                    let (_, req_id, ok) = due.remove(k);
                    *obs += 1;
                    let r = if ok {
                        InRecord::Written {
                            req_id,
                            obs_seq: *obs,
                        }
                    } else {
                        InRecord::Failed {
                            req_id,
                            obs_seq: *obs,
                        }
                    };
                    out.push((*obs, Some(r)));
                }
            };
            settle(&mut out, &mut obs, i);
            obs += 1;
            match step {
                Step::Line => out.push((obs, None)),
                Step::Write { ok, delay } => {
                    out.push((obs, Some(accepted(i as u128, obs))));
                    if let Some(d) = delay {
                        due.push((i + 1 + *d as usize, i as u128, *ok));
                    }
                }
            }
        }
        for (_, req_id, ok) in due {
            obs += 1;
            let r = if ok {
                InRecord::Written {
                    req_id,
                    obs_seq: obs,
                }
            } else {
                InRecord::Failed {
                    req_id,
                    obs_seq: obs,
                }
            };
            out.push((obs, Some(r)));
        }
        out
    }

    /// The stream the trace should give, worked out from the finished
    /// trace without a merge: lines and written writes, by number.
    fn oracle(records: &[(u64, Option<InRecord>)]) -> Vec<Fed> {
        let written: Vec<u128> = records
            .iter()
            .filter_map(|(_, r)| match r {
                Some(InRecord::Written { req_id, .. }) => Some(*req_id),
                _ => None,
            })
            .collect();
        records
            .iter()
            .filter_map(|(obs, r)| match r {
                None => Some(Fed::Line(*obs)),
                Some(InRecord::Accepted { req_id, .. }) if written.contains(req_id) => {
                    Some(Fed::Write(*req_id))
                }
                _ => None,
            })
            .collect()
    }

    /// Passes what the merge lets through, as the session actor does:
    /// each line when it can pass, then the writes after the last.
    fn drain(
        m: &mut Merge,
        lines: &mut std::collections::VecDeque<u64>,
        fed: &mut Vec<Fed>,
        mode: Mode,
    ) {
        while let Some(&line) = lines.front() {
            let Some(writes) = m.before(Some(line), mode) else {
                break;
            };
            fed.extend(writes.iter().map(|w| Fed::Write(w.req_id)));
            fed.push(Fed::Line(line));
            lines.pop_front();
        }
        if lines.is_empty() {
            let writes = m.after(u64::MAX, mode);
            fed.extend(writes.iter().map(|w| Fed::Write(w.req_id)));
        }
    }

    fn trace() -> impl Strategy<Value = Vec<Step>> {
        let step = prop_oneof![
            3 => Just(Step::Line),
            2 => (any::<bool>(), prop::option::weighted(0.9, 0u8..4))
                .prop_map(|(ok, delay)| Step::Write { ok, delay }),
        ];
        prop::collection::vec(step, 0..24)
    }

    proptest! {
        /// However the two logs become visible, each a growing prefix of
        /// its own, and wherever the merge is rebuilt from what it passed,
        /// the stream is the oracle's, and live it never passes evidence
        /// out of the oracle's order.
        #[test]
        fn any_split_or_restart_gives_the_same_stream(
            trace in trace(),
            cuts in prop::collection::vec(
                (any::<prop::sample::Index>(), any::<prop::sample::Index>()),
                0..6,
            ),
            restart in any::<prop::sample::Index>(),
        ) {
            let records = records(&trace);
            let want = oracle(&records);
            let idx: Vec<u64> = records
                .iter()
                .filter(|(_, r)| r.is_none())
                .map(|(obs, _)| *obs)
                .collect();
            let log: Vec<InRecord> = records.iter().filter_map(|(_, r)| r.clone()).collect();
            let sorted = |mut v: Vec<usize>, len| {
                v.push(len);
                v.sort_unstable();
                v
            };
            let idx_cuts = sorted(cuts.iter().map(|c| c.0.index(idx.len() + 1)).collect(), idx.len());
            let log_cuts = sorted(cuts.iter().map(|c| c.1.index(log.len() + 1)).collect(), log.len());
            let restart = restart.index(idx_cuts.len());

            let mut m = Merge::default();
            let mut fed = Vec::new();
            let mut lines = std::collections::VecDeque::new();
            let (mut seen_idx, mut seen_log) = (0, 0);
            for k in 0..idx_cuts.len() {
                for &obs in &idx[seen_idx..idx_cuts[k]] {
                    m.line(obs);
                    lines.push_back(obs);
                }
                for r in &log[seen_log..log_cuts[k]] {
                    m.record(r.clone());
                }
                (seen_idx, seen_log) = (idx_cuts[k], log_cuts[k]);
                drain(&mut m, &mut lines, &mut fed, Mode::Live);
                prop_assert_eq!(&fed[..], &want[..fed.len()]);

                if k == restart {
                    // Restored from a checkpoint, which keeps the number
                    // of the last evidence fed: the warm-up decodes the
                    // run again from the start up to it, as the session
                    // actor does.
                    let at = match fed.last() {
                        Some(Fed::Line(obs)) => *obs,
                        Some(Fed::Write(req_id)) => records
                            .iter()
                            .find_map(|(obs, r)| match r {
                                Some(InRecord::Accepted { req_id: id, .. }) if id == req_id => {
                                    Some(*obs)
                                }
                                _ => None,
                            })
                            .unwrap(),
                        None => 0,
                    };
                    let mut warm = Merge::default();
                    let mut warm_fed = Vec::new();
                    for r in &log[..seen_log] {
                        warm.record(r.clone());
                    }
                    for &obs in &idx[..seen_idx] {
                        warm.line(obs);
                    }
                    for &obs in idx[..seen_idx].iter().filter(|&&obs| obs <= at) {
                        let writes = warm.before(Some(obs), Mode::Final).unwrap();
                        warm_fed.extend(writes.iter().map(|w| Fed::Write(w.req_id)));
                        warm_fed.push(Fed::Line(obs));
                    }
                    let writes = warm.after(at, Mode::Final);
                    warm_fed.extend(writes.iter().map(|w| Fed::Write(w.req_id)));
                    prop_assert_eq!(&warm_fed, &fed);
                    m = warm;
                }
            }
            drain(&mut m, &mut lines, &mut fed, Mode::Final);
            prop_assert!(lines.is_empty());
            prop_assert_eq!(fed, want);
        }
    }
}
