//! The control fold: what reconciliation needs from a run's spool.
//!
//! [`fold`] is pure. It never reads files, clocks or sockets; callers read
//! `out.bin` and `in.log` and pass their contents. Folding the same inputs
//! always gives the same result, so replay can't cause an effect.

use std::collections::HashMap;

use chasm_run::session_dir::InRecord;

use crate::outbox::Evidence;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlState {
    /// Length of `out.bin` up to and including its last complete line.
    pub out_complete: u64,
    /// Number of complete stdout lines.
    pub lines: u64,
    /// The strongest `in.log` record of every `req_id`.
    pub writes: HashMap<u128, Evidence>,
}

impl ControlState {
    pub fn evidence(&self, req_id: u128) -> Evidence {
        self.writes
            .get(&req_id)
            .copied()
            .unwrap_or(Evidence::Missing)
    }
}

/// Folds a run's stdout bytes and `in.log` records. `Written` and `Failed`
/// are final; a later `Accepted` for the same `req_id` doesn't undo them.
pub fn fold(out: &[u8], in_log: &[InRecord]) -> ControlState {
    let lines = out.iter().filter(|&&b| b == b'\n').count() as u64;
    let out_complete = out.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1) as u64;
    let mut state = ControlState {
        out_complete,
        lines,
        writes: HashMap::new(),
    };
    for record in in_log {
        state.apply_in(record);
    }
    state
}

impl ControlState {
    /// Folds one more `in.log` record, so a log can be folded as it is
    /// read rather than loaded whole.
    pub fn apply_in(&mut self, record: &InRecord) {
        let next = match record {
            InRecord::Accepted { .. } => Evidence::Accepted,
            InRecord::Written { .. } => Evidence::Written,
            InRecord::Failed { .. } => Evidence::Failed,
        };
        let slot = self.writes.entry(record.req_id()).or_insert(next);
        if *slot == Evidence::Accepted {
            *slot = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepted(req_id: u128) -> InRecord {
        InRecord::Accepted {
            req_id,
            epoch: 1,
            out_offset: 0,
            obs_seq: 1,
            wall_ms: 0,
            payload: b"x\n".to_vec(),
        }
    }

    #[test]
    fn strongest_record_wins() {
        let log = [
            accepted(1),
            InRecord::Written {
                req_id: 1,
                obs_seq: 2,
            },
            accepted(2),
            accepted(3),
            InRecord::Failed {
                req_id: 3,
                obs_seq: 3,
            },
            accepted(3),
        ];
        let state = fold(b"a\nb\npartial", &log);
        assert_eq!(state.lines, 2);
        assert_eq!(state.out_complete, 4);
        assert_eq!(state.evidence(1), Evidence::Written);
        assert_eq!(state.evidence(2), Evidence::Accepted);
        assert_eq!(state.evidence(3), Evidence::Failed);
        assert_eq!(state.evidence(4), Evidence::Missing);
    }

    #[test]
    fn empty_spool() {
        assert_eq!(fold(b"", &[]), ControlState::default());
    }
}
