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
//! where that ends, or that it needs none of the run.

use crate::seal::End;

/// `(session_id, run_id)`.
pub type RunKey = (String, String);

pub trait RunSink: Send + Sync {
    /// The line boundary in `out.bin` to start `run` from: everything before
    /// it was consumed by an earlier chasmd. 0 replays the whole run, and
    /// `None` feeds none of it.
    fn resume(&self, _run: &RunKey) -> Option<u64> {
        Some(0)
    }

    /// One complete line of `run`, with its `\n`, starting at `offset`.
    /// Called from the thread following the run; it must not block on
    /// another run.
    fn line(&self, run: &RunKey, offset: u64, line: &[u8]);

    /// A write to `run`'s agent has its outcome, `Written` or `Failed`, in
    /// `in.log`.
    fn written(&self, _run: &RunKey) {}

    /// `run` ended as `end`, after every line it is fed. Output after the
    /// last `\n` is never fed as a line; it stays in `out.bin`. Called once
    /// per process.
    fn ended(&self, run: &RunKey, end: End);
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
    /// The sink takes none of the run: bytes pushed are dropped.
    pub off: bool,
}

impl LineFeed {
    /// A feed whose next line starts at `offset`.
    pub fn at(offset: u64) -> Self {
        Self {
            start: offset,
            tail: Vec::new(),
            ended: false,
            off: false,
        }
    }

    /// A feed for a run the sink takes none of.
    pub fn off() -> Self {
        Self {
            off: true,
            ..Self::at(0)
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
        if self.off {
            return Ok(());
        }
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
}
