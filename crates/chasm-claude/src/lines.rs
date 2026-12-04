//! Splits stdout bytes into lines that keep their place in `out.bin`.

/// Cuts a byte stream into `\n`-terminated lines, each with the offset it
/// starts at, however the bytes are chunked. Only `\n` ends a line, as in
/// [`chasm_claude_rpc::framing`]: U+2028 and other separators can appear
/// inside JSON strings.
#[derive(Debug, Default)]
pub struct LineSplitter {
    /// Offset of the first byte of `tail`.
    start: u64,
    /// Bytes after the last complete line.
    tail: Vec<u8>,
}

impl LineSplitter {
    /// A splitter whose first byte is at `offset`.
    pub fn at(offset: u64) -> Self {
        Self {
            start: offset,
            tail: Vec::new(),
        }
    }

    /// Feeds the next bytes, calling `line(offset, bytes)` for each line
    /// they complete. `bytes` includes the `\n`.
    pub fn push(&mut self, mut chunk: &[u8], mut line: impl FnMut(u64, &[u8])) {
        while let Some(i) = chunk.iter().position(|b| *b == b'\n') {
            let (head, rest) = chunk.split_at(i + 1);
            let len = if self.tail.is_empty() {
                line(self.start, head);
                head.len()
            } else {
                self.tail.extend_from_slice(head);
                line(self.start, &self.tail);
                let len = self.tail.len();
                self.tail.clear();
                len
            };
            self.start += len as u64;
            chunk = rest;
        }
        self.tail.extend_from_slice(chunk);
    }

    /// The unterminated bytes at the end, and their offset: the torn last
    /// record of a process that died mid-write, or a line still arriving.
    pub fn tail(&self) -> (u64, &[u8]) {
        (self.start, &self.tail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line or the tail, at its offset.
    type At = (u64, Vec<u8>);

    fn split(input: &[u8], chunk: usize) -> (Vec<At>, At) {
        let mut out = Vec::new();
        let mut splitter = LineSplitter::at(10);
        for part in input.chunks(chunk) {
            splitter.push(part, |offset, line| out.push((offset, line.to_vec())));
        }
        let (offset, tail) = splitter.tail();
        (out, (offset, tail.to_vec()))
    }

    #[test]
    fn chunking_does_not_change_lines() {
        let input = "{\"a\":1}\r\n\n{\"b\":\"x\u{2028}é\"}\n{\"c\"".as_bytes();
        let whole = split(input, input.len());
        assert_eq!(
            whole.0,
            [
                (10, b"{\"a\":1}\r\n".to_vec()),
                (19, b"\n".to_vec()),
                (20, "{\"b\":\"x\u{2028}é\"}\n".as_bytes().to_vec()),
            ]
        );
        assert_eq!(whole.1, (35, b"{\"c\"".to_vec()));
        for chunk in 1..input.len() {
            assert_eq!(split(input, chunk), whole, "chunk {chunk}");
        }
    }
}
