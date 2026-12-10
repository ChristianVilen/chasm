//! Splits an agent's stdout into records, the `\n`-terminated lines that
//! keep their place in `out.bin`, holding at most [`MAX_LINE`] bytes of one.

/// The most bytes of one record, its `\n` included, that are kept. A longer
/// one is passed on as [`Record::Oversized`], with its length but none of
/// its bytes. Hex-encoded, a record this long still fits a ctl frame.
pub const MAX_LINE: usize = 4 << 20;

/// One record of the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record<'a> {
    /// A line, with its `\n` unless it is the unterminated end.
    Line(&'a [u8]),
    /// A record longer than the limit, whose bytes were dropped.
    Oversized {
        /// Bytes it takes in the stream, its `\n` included.
        len: u64,
        /// Whether it ends with a `\n`, rather than at the end of the stream.
        terminated: bool,
    },
}

impl Record<'_> {
    /// Bytes the record takes in the stream.
    pub fn len(&self) -> u64 {
        match self {
            Record::Line(bytes) => bytes.len() as u64,
            Record::Oversized { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether it ends with a `\n`.
    pub fn terminated(&self) -> bool {
        match self {
            Record::Line(bytes) => bytes.ends_with(b"\n"),
            Record::Oversized { terminated, .. } => *terminated,
        }
    }

    pub fn to_buf(self) -> RecordBuf {
        match self {
            Record::Line(bytes) => RecordBuf::Line(bytes.to_vec()),
            Record::Oversized { len, terminated } => RecordBuf::Oversized { len, terminated },
        }
    }
}

/// A [`Record`] that owns its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordBuf {
    Line(Vec<u8>),
    Oversized { len: u64, terminated: bool },
}

impl RecordBuf {
    pub fn as_record(&self) -> Record<'_> {
        match self {
            RecordBuf::Line(bytes) => Record::Line(bytes),
            RecordBuf::Oversized { len, terminated } => Record::Oversized {
                len: *len,
                terminated: *terminated,
            },
        }
    }
}

/// Cuts a byte stream into records, each with the offset it starts at,
/// however the bytes are chunked. Only `\n` ends a line: U+2028 and other
/// separators can appear inside JSON strings. Each byte is looked at once.
#[derive(Debug)]
pub struct LineSplitter {
    /// Offset of the record being read.
    start: u64,
    /// Its bytes so far, while it is within the limit.
    held: Vec<u8>,
    /// Its length so far, once it is over the limit and `held` is dropped.
    dropped: Option<u64>,
    max: usize,
}

impl Default for LineSplitter {
    fn default() -> Self {
        Self::at(0)
    }
}

impl LineSplitter {
    /// A splitter whose first byte is at `offset`.
    pub fn at(offset: u64) -> Self {
        Self::with_max(offset, MAX_LINE)
    }

    /// A splitter that keeps at most `max` bytes of a record.
    pub fn with_max(offset: u64, max: usize) -> Self {
        Self {
            start: offset,
            held: Vec::new(),
            dropped: None,
            max,
        }
    }

    /// The offset of the next byte the splitter takes.
    pub fn next(&self) -> u64 {
        self.start + self.dropped.unwrap_or(self.held.len() as u64)
    }

    /// Feeds the next bytes, calling `record(offset, record)` for each
    /// record they complete.
    pub fn push(&mut self, mut chunk: &[u8], mut record: impl FnMut(u64, Record<'_>)) {
        while let Some(i) = chunk.iter().position(|b| *b == b'\n') {
            let (head, rest) = chunk.split_at(i + 1);
            let len = if let Some(dropped) = self.dropped.take() {
                let len = dropped + head.len() as u64;
                record(
                    self.start,
                    Record::Oversized {
                        len,
                        terminated: true,
                    },
                );
                len
            } else if self.held.len() + head.len() > self.max {
                let len = (self.held.len() + head.len()) as u64;
                self.held = Vec::new();
                record(
                    self.start,
                    Record::Oversized {
                        len,
                        terminated: true,
                    },
                );
                len
            } else if self.held.is_empty() {
                record(self.start, Record::Line(head));
                head.len() as u64
            } else {
                self.held.extend_from_slice(head);
                record(self.start, Record::Line(&self.held));
                // Let go of a long line's room rather than keep it for the run.
                std::mem::take(&mut self.held).len() as u64
            };
            self.start += len;
            chunk = rest;
        }
        self.take(chunk);
    }

    /// Takes bytes of a record that isn't complete yet.
    fn take(&mut self, bytes: &[u8]) {
        if let Some(dropped) = &mut self.dropped {
            *dropped += bytes.len() as u64;
        } else if self.held.len() + bytes.len() > self.max {
            self.dropped = Some((self.held.len() + bytes.len()) as u64);
            self.held = Vec::new();
        } else {
            self.held.extend_from_slice(bytes);
        }
    }

    /// The unterminated record at the end, and its offset, if any: the torn
    /// last record of a process that died mid-write, or a line still
    /// arriving.
    pub fn tail(&self) -> Option<(u64, Record<'_>)> {
        let record = match self.dropped {
            Some(len) => Record::Oversized {
                len,
                terminated: false,
            },
            None if self.held.is_empty() => return None,
            None => Record::Line(&self.held),
        };
        Some((self.start, record))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(input: &[u8], chunk: usize, max: usize) -> (Vec<(u64, RecordBuf)>, u64) {
        let mut out = Vec::new();
        let mut splitter = LineSplitter::with_max(10, max);
        for part in input.chunks(chunk) {
            splitter.push(part, |offset, r| out.push((offset, r.to_buf())));
        }
        if let Some((offset, r)) = splitter.tail() {
            out.push((offset, r.to_buf()));
        }
        (out, splitter.next())
    }

    fn line(s: &str) -> RecordBuf {
        RecordBuf::Line(s.as_bytes().to_vec())
    }

    #[test]
    fn chunking_does_not_change_records() {
        let input = "{\"a\":1}\r\n\n{\"b\":\"x\u{2028}é\"}\n{\"c\"".as_bytes();
        let whole = split(input, input.len(), MAX_LINE);
        assert_eq!(
            whole.0,
            [
                (10, line("{\"a\":1}\r\n")),
                (19, line("\n")),
                (20, line("{\"b\":\"x\u{2028}é\"}\n")),
                (35, line("{\"c\"")),
            ]
        );
        assert_eq!(whole.1, 10 + input.len() as u64);
        for chunk in 1..input.len() {
            assert_eq!(split(input, chunk, MAX_LINE), whole, "chunk {chunk}");
        }
    }

    #[test]
    fn a_record_over_the_limit_is_dropped_through_its_newline() {
        // Limit 4: "abc\n" fits, "abcd\n" doesn't.
        let input = b"abc\nabcd\nxyzxyzxyz\nok\nlonger";
        let over = |len| RecordBuf::Oversized {
            len,
            terminated: true,
        };
        let whole = split(input, input.len(), 4);
        assert_eq!(
            whole.0,
            [
                (10, line("abc\n")),
                (14, over(5)),
                (19, over(10)),
                (29, line("ok\n")),
                (
                    32,
                    RecordBuf::Oversized {
                        len: 6,
                        terminated: false
                    }
                ),
            ]
        );
        assert_eq!(whole.1, 10 + input.len() as u64);
        for chunk in 1..input.len() {
            assert_eq!(split(input, chunk, 4), whole, "chunk {chunk}");
        }
    }

    #[test]
    fn nothing_is_held_once_a_record_is_over() {
        let mut splitter = LineSplitter::with_max(0, 4);
        splitter.push(b"abcdefgh", |_, _| panic!("no record ends"));
        assert!(splitter.held.capacity() == 0);
        assert_eq!(splitter.next(), 8);
        assert!(LineSplitter::at(3).tail().is_none());
    }
}
