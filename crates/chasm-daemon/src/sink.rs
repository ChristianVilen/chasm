//! Feeding a run's stdout to the session engine.
//!
//! chasmd hands every agent run's `out.bin` to the [`Engine`] as complete
//! lines, each with the offset it starts at, whether the bytes come from
//! replaying the spool or from the shim's live `Data`. A [`LineFeed`] per
//! run holds the unterminated tail between them, so a line cut by the
//! handoff from replay to live output, or by a reconnect, reaches the
//! engine once and whole.
//!
//! Within one chasmd process the engine sees each line of a run once, in
//! offset order, starting at its [`Engine::resume`] offset, and is told of
//! the run's end ([`Engine::ended`]) after its last line. A restarted chasmd
//! starts over from `resume`, which returns where what the engine kept ends,
//! or that it needs none of the run.

use chasm_run::lines::{LineSplitter, Record};

#[cfg(doc)]
use crate::session::Engine;

/// `(session_id, run_id)`.
pub type RunKey = (String, String);

/// Splits a run's stdout into lines across reads, replays and reconnects.
#[derive(Debug)]
pub struct LineFeed {
    splitter: LineSplitter,
    /// [`Engine::ended`] has been called. The feed holds nothing more and
    /// bytes pushed are dropped.
    ended: bool,
    /// The engine takes none of the run: bytes pushed are dropped.
    pub off: bool,
}

impl LineFeed {
    /// A feed whose next line starts at `offset`.
    pub fn at(offset: u64) -> Self {
        Self {
            splitter: LineSplitter::at(offset),
            ended: false,
            off: false,
        }
    }

    /// A feed for a run the engine takes none of.
    pub fn off() -> Self {
        Self {
            off: true,
            ..Self::at(0)
        }
    }

    /// The offset of the next byte the feed needs.
    pub fn next(&self) -> u64 {
        self.splitter.next()
    }

    /// The record after the last complete one, if any bytes of it came.
    pub fn unterminated(&self) -> Option<(u64, Record<'_>)> {
        self.splitter.tail()
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Marks the run's end told, letting go of its unterminated bytes.
    pub fn end(&mut self) {
        self.ended = true;
        self.splitter = LineSplitter::at(self.splitter.next());
    }

    /// Feeds the bytes at `offset`, calling `record` for each record they
    /// complete. Bytes before [`LineFeed::next`] were fed already and are
    /// skipped. Bytes after it would leave a hole, so they are refused.
    pub fn push(
        &mut self,
        offset: u64,
        bytes: &[u8],
        record: impl FnMut(u64, Record<'_>),
    ) -> Result<(), String> {
        if self.off || self.ended {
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
        self.splitter.push(&bytes[skip..], record);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(feed: &mut LineFeed, chunks: &[(u64, &[u8])]) -> Vec<(u64, String)> {
        let mut out = Vec::new();
        for (offset, bytes) in chunks {
            feed.push(*offset, bytes, |o, r| {
                let Record::Line(l) = r else {
                    panic!("{r:?} at {o}")
                };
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
            assert_eq!(
                feed.unterminated(),
                Some((text.len() as u64 - 4, Record::Line(b"last")))
            );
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
    fn an_ended_feed_lets_go_of_its_tail_and_takes_no_more() {
        let mut feed = LineFeed::at(0);
        assert_eq!(lines(&mut feed, &[(0, b"a\npartial")]), [(0, "a\n".into())]);
        feed.end();
        assert!(feed.ended() && feed.unterminated().is_none());
        assert_eq!(feed.next(), 9);
        assert!(lines(&mut feed, &[(9, b" more\n")]).is_empty());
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
