//! [`RunSource`]: where the session engine reads a run's evidence.
//!
//! The engine never opens a run's files itself. The source gives byte
//! ranges of `out.bin` and the records of `out.idx` and `in.log` from a
//! position, so a run being written can be followed.

use std::io;
use std::path::PathBuf;

use chasm_core::channel::ChannelPaths;
use chasm_model::RunSeq;
use chasm_run::session_dir::{self, IN_LOG, INTENT, IdxRecord, InRecord, Intent, OUT, OUT_IDX};
use chasm_run::{RUNS_DIR, SESSIONS_DIR, run_dir};

use crate::spool::{self, Follower, LogEnd};

/// Reads runs from their live directories under the channel's data
/// directory.
pub struct RunSource {
    pub paths: ChannelPaths,
    #[cfg(test)]
    pub(crate) listings: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) visited: std::sync::Mutex<Vec<RunSeq>>,
    /// The configuration directory each run's output reported, by the
    /// run's directory: what a run reported stays so, so it is read once.
    pub(crate) reported: std::sync::Mutex<std::collections::BTreeMap<PathBuf, PathBuf>>,
}

/// The run a directory name stands for: its decimal [`RunSeq`] from 1, in
/// the one spelling `RunSeq` prints.
pub fn parse_run(name: &str) -> Option<RunSeq> {
    let n: u32 = name.parse().ok()?;
    (n > 0 && n.to_string() == name).then_some(RunSeq(n))
}

impl RunSource {
    pub fn new(paths: ChannelPaths) -> Self {
        Self {
            paths,
            #[cfg(test)]
            listings: Default::default(),
            #[cfg(test)]
            visited: Default::default(),
            reported: Default::default(),
        }
    }

    /// The session's runs, in order. Directories whose name isn't a run
    /// number are not runs of a chasm session and are left out.
    pub fn runs(&self, session: &str) -> io::Result<Vec<RunSeq>> {
        #[cfg(test)]
        self.listings
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = self
            .paths
            .data_dir
            .join(SESSIONS_DIR)
            .join(session)
            .join(RUNS_DIR);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut runs = Vec::new();
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && let Some(run) = entry.file_name().to_str().and_then(parse_run)
            {
                runs.push(run);
            }
        }
        runs.sort();
        Ok(runs)
    }

    /// Calls `chunk` with the bytes of the run's stdout from `from` to `to`
    /// or its end, in order; returns the offset reached. See
    /// [`spool::read_out`].
    pub fn read_out(
        &self,
        session: &str,
        run: RunSeq,
        from: u64,
        to: Option<u64>,
        chunk: &mut dyn FnMut(u64, &[u8]) -> io::Result<()>,
    ) -> io::Result<u64> {
        spool::read_out(&self.dir(session, run).join(OUT), from, to, chunk)
    }

    /// Up to `limit` records of `out.idx` from position `from`, a `valid_len` an
    /// earlier call returned. `log` keeps what one read leaves for the next
    /// of the same run.
    pub fn visit_idx(
        &self,
        session: &str,
        run: RunSeq,
        log: &mut Follower,
        from: u64,
        limit: usize,
        visit: &mut dyn FnMut(IdxRecord),
    ) -> io::Result<LogEnd> {
        log.visit_batch(|| self.dir(session, run).join(OUT_IDX), from, limit, visit)
    }

    /// The run's `in.log` records from position `from`, as
    /// [`RunSource::visit_idx`] reads `out.idx`.
    pub fn visit_in(
        &self,
        session: &str,
        run: RunSeq,
        log: &mut Follower,
        from: u64,
        visit: &mut dyn FnMut(InRecord),
    ) -> io::Result<LogEnd> {
        log.visit_from(|| self.dir(session, run).join(IN_LOG), from, visit)
    }

    pub fn intent(&self, session: &str, run: RunSeq) -> io::Result<Option<Intent>> {
        session_dir::read_json(&self.dir(session, run), INTENT)
    }

    /// The run's directory, where what chasm keeps beside the spool, such as
    /// the copy of Claude's transcript, goes.
    pub fn dir(&self, session: &str, run: RunSeq) -> PathBuf {
        run_dir(&self.paths, session, &run.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_numbers_have_one_spelling() {
        assert_eq!(parse_run("1"), Some(RunSeq(1)));
        assert_eq!(parse_run("12"), Some(RunSeq(12)));
        for bad in ["0", "01", "+1", "r1", "1.sealed", ""] {
            assert_eq!(parse_run(bad), None, "{bad}");
        }
    }

    #[test]
    fn runs_are_listed_in_numeric_order() {
        let home = tempfile::tempdir().unwrap();
        let channel = chasm_core::channel::Channel::parse("test-source").unwrap();
        let paths = ChannelPaths::new(channel, home.path(), 501);
        let source = RunSource::new(paths);
        assert!(source.runs("S").unwrap().is_empty());
        for run in ["2", "10", "1", "r1", "3.sealed"] {
            std::fs::create_dir_all(run_dir(&source.paths, "S", run)).unwrap();
        }
        assert_eq!(
            source.runs("S").unwrap(),
            [RunSeq(1), RunSeq(2), RunSeq(10)]
        );
    }
}
