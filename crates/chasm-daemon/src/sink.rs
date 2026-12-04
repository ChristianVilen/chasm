//! The consumer of a run's stdout: [`RunSink`].
//!
//! chasmd hands every agent run's `out.bin` to the sink as complete lines,
//! each with the offset it starts at, whether the bytes come from replaying
//! the spool or from the shim's live `Data`. A [`LineFeed`] per run holds
//! the unterminated tail between them, so a line cut by the handoff from
//! replay to live output, or by a reconnect, reaches the sink once and
//! whole.
//!
//! Within one chasmd process a sink sees each line of a run once, in offset
//! order, starting at its [`RunSink::resume`] offset. A restarted chasmd
//! starts over from `resume`, so a sink that keeps what it consumed returns
//! where that ends.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use crate::ctl::{RunState, TailLine, TailSnapshot};
use crate::seal::End;

/// `(session_id, run_id)`.
pub type RunKey = (String, String);

pub trait RunSink: Send + Sync {
    /// The line boundary in `out.bin` to start `run` from: everything before
    /// it was consumed by an earlier chasmd. 0 replays the whole run.
    fn resume(&self, _run: &RunKey) -> u64 {
        0
    }

    /// One complete line of `run`, with its `\n`, starting at `offset`.
    /// Called from the thread following the run; it must not block on
    /// another run.
    fn line(&self, run: &RunKey, offset: u64, line: &[u8]);

    /// `run` ended as `end`, with `final_offset` bytes of stdout. Output
    /// after the last `\n` is `unterminated`. Called once per process, after
    /// every line.
    fn ended(&self, run: &RunKey, end: End, final_offset: u64, unterminated: &[u8]);
}

/// Splits a run's stdout into lines across reads, replays and reconnects.
#[derive(Debug)]
pub struct LineFeed {
    /// Offset of the first byte of `tail`.
    start: u64,
    /// Bytes after the last complete line.
    tail: Vec<u8>,
    /// [`RunSink::ended`] has been called.
    pub ended: bool,
}

impl LineFeed {
    /// A feed whose next line starts at `offset`.
    pub fn at(offset: u64) -> Self {
        Self {
            start: offset,
            tail: Vec::new(),
            ended: false,
        }
    }

    /// The offset of the next byte the feed needs.
    pub fn next(&self) -> u64 {
        self.start + self.tail.len() as u64
    }

    pub fn unterminated(&self) -> &[u8] {
        &self.tail
    }

    /// Feeds the bytes at `offset`, calling `line` for each line they
    /// complete. Bytes before [`LineFeed::next`] were fed already and are
    /// skipped. Bytes after it would leave a hole, so they are refused.
    pub fn push(
        &mut self,
        offset: u64,
        bytes: &[u8],
        mut line: impl FnMut(u64, &[u8]),
    ) -> Result<(), String> {
        let next = self.next();
        if offset > next {
            return Err(format!("output at {offset} skips past {next}"));
        }
        let skip = (next - offset) as usize;
        if skip >= bytes.len() {
            return Ok(());
        }
        let mut rest = &bytes[skip..];
        while let Some(i) = rest.iter().position(|&b| b == b'\n') {
            let (head, tail) = rest.split_at(i + 1);
            let len = if self.tail.is_empty() {
                line(self.start, head);
                head.len()
            } else {
                self.tail.extend_from_slice(head);
                line(self.start, &self.tail);
                std::mem::take(&mut self.tail).len()
            };
            self.start += len as u64;
            rest = tail;
        }
        self.tail.extend_from_slice(rest);
        Ok(())
    }
}

/// Lines kept per run by [`MemorySink`]; older ones are dropped.
const MAX_LINES: usize = 10_000;

/// A [`RunSink`] that keeps each run's latest lines in memory, for
/// `chasm ctl tail`. It counts lines that don't continue where the last one
/// ended, which a correct feed never delivers.
#[derive(Default)]
pub struct MemorySink {
    runs: Mutex<HashMap<RunKey, RunLines>>,
}

#[derive(Default)]
struct RunLines {
    lines: VecDeque<(u64, Vec<u8>)>,
    /// Where the next line should start.
    next: u64,
    dropped: u64,
    /// Lines starting before `next`: delivered again.
    duplicates: u64,
    /// Lines starting after `next`: output was skipped.
    gaps: u64,
    ended: Option<(End, u64)>,
}

impl RunSink for MemorySink {
    fn line(&self, run: &RunKey, offset: u64, line: &[u8]) {
        let mut runs = self.runs.lock().unwrap();
        let lines = runs.entry(run.clone()).or_default();
        if offset < lines.next {
            lines.duplicates += 1;
        } else if offset > lines.next {
            lines.gaps += 1;
        }
        lines.next = offset + line.len() as u64;
        lines.lines.push_back((offset, line.to_vec()));
        if lines.lines.len() > MAX_LINES {
            lines.lines.pop_front();
            lines.dropped += 1;
        }
    }

    fn ended(&self, run: &RunKey, end: End, final_offset: u64, _unterminated: &[u8]) {
        let mut runs = self.runs.lock().unwrap();
        runs.entry(run.clone()).or_default().ended = Some((end, final_offset));
    }
}

/// Bytes of lines returned by one [`MemorySink::tail`], well under a ctl
/// frame's limit. A longer line is returned alone.
const TAIL_BYTES: usize = 4 << 20;

impl MemorySink {
    /// Up to `max` of the kept lines of `run` starting at `from_offset` or
    /// later, oldest first, and no more than [`TAIL_BYTES`] of them past the
    /// first.
    pub fn tail(&self, run: &RunKey, from_offset: u64, max: usize) -> TailSnapshot {
        let runs = self.runs.lock().unwrap();
        let Some(lines) = runs.get(run) else {
            return TailSnapshot {
                run_id: run.1.clone(),
                next_offset: from_offset,
                ..TailSnapshot::default()
            };
        };
        let mut selected = Vec::new();
        let mut bytes = 0;
        let mut complete = true;
        for (offset, line) in lines
            .lines
            .iter()
            .filter(|(offset, _)| *offset >= from_offset)
        {
            if selected.len() == max || (bytes + line.len() > TAIL_BYTES && !selected.is_empty()) {
                complete = false;
                break;
            }
            bytes += line.len();
            selected.push(TailLine {
                offset: *offset,
                bytes: line.clone(),
            });
        }
        TailSnapshot {
            run_id: run.1.clone(),
            next_offset: selected
                .last()
                .map_or(from_offset, |l| l.offset + l.bytes.len() as u64),
            lines: selected,
            dropped: lines.dropped,
            duplicates: lines.duplicates,
            gaps: lines.gaps,
            // Reported once every line is out, so a follower stops after
            // the last one.
            ended: lines
                .ended
                .filter(|_| complete)
                .map(|(end, _)| RunState::from(end)),
            final_offset: lines.ended.map(|(_, offset)| offset),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(feed: &mut LineFeed, chunks: &[(u64, &[u8])]) -> Vec<(u64, String)> {
        let mut out = Vec::new();
        for (offset, bytes) in chunks {
            feed.push(*offset, bytes, |o, l| {
                out.push((o, String::from_utf8(l.to_vec()).unwrap()))
            })
            .unwrap();
        }
        out
    }

    #[test]
    fn every_split_gives_the_same_lines() {
        let text = b"a\n\nh\xc3\xa9llo\r\nlast";
        let whole = lines(&mut LineFeed::at(0), &[(0, text)]);
        assert_eq!(
            whole,
            [
                (0, "a\n".into()),
                (2, "\n".into()),
                (3, "h\u{e9}llo\r\n".into())
            ]
        );
        for cut in 0..=text.len() {
            let mut feed = LineFeed::at(0);
            let (a, b) = text.split_at(cut);
            assert_eq!(lines(&mut feed, &[(0, a), (cut as u64, b)]), whole);
            assert_eq!(feed.unterminated(), b"last");
            assert_eq!(feed.next(), text.len() as u64);
        }
    }

    #[test]
    fn overlap_is_skipped_and_a_hole_refused() {
        let mut feed = LineFeed::at(0);
        let got = lines(
            &mut feed,
            &[(0, b"ab"), (0, b"abc\nd"), (3, b"\nd"), (5, b"e\n")],
        );
        assert_eq!(got, [(0, "abc\n".into()), (4, "de\n".into())]);
        assert!(feed.push(8, b"x", |_, _| {}).is_err());
        assert_eq!(feed.next(), 7);
    }

    #[test]
    fn resuming_mid_spool_starts_there() {
        let mut feed = LineFeed::at(4);
        assert_eq!(
            lines(&mut feed, &[(0, b"abc\ndef\n")]),
            [(4, "def\n".into())]
        );
    }

    #[test]
    fn memory_sink_counts_redelivery() {
        let sink = MemorySink::default();
        let run = ("s".to_owned(), "r".to_owned());
        sink.line(&run, 0, b"a\n");
        sink.line(&run, 2, b"b\n");
        sink.line(&run, 2, b"b\n");
        let tail = sink.tail(&run, 0, 10);
        assert_eq!((tail.lines.len(), tail.duplicates, tail.gaps), (3, 1, 0));
        assert_eq!(sink.tail(&run, 1, 1).lines[0].offset, 2);
        assert_eq!(sink.tail(&run, 0, 1).next_offset, 2);
        sink.ended(&run, End::SpawnFailed, 4, b"");
        assert!(sink.tail(&run, 0, 2).ended.is_none(), "a line is left");
        assert!(sink.tail(&run, 0, 3).ended.is_some());
        let other = ("s".to_owned(), "other".to_owned());
        assert_eq!(sink.tail(&other, 7, 10).next_offset, 7);
    }
}
