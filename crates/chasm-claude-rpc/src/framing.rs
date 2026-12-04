//! Splits claude's stdout into JSON records.

use std::io::{BufRead, BufReader, ErrorKind, Read};

use serde_json::Value;

/// Why reading stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closed {
    Eof,
    Error(String),
    /// A record was longer than the limit. Reading stops there: skipping it
    /// could drop a callback request the CLI then waits for.
    Oversized(usize),
}

/// A record that isn't JSON, such as the torn last line of a process that
/// died mid-write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Malformed {
    pub bytes: Vec<u8>,
    pub error: String,
}

/// Reads LF-terminated JSON records of at most `max` bytes until `stdout`
/// ends. Only `\n` frames a record; U+2028 and other separators can appear
/// inside JSON strings. A trailing `\r` is dropped and blank lines are
/// skipped. A record unterminated at EOF is still parsed.
pub fn read_records(
    stdout: impl Read,
    max: usize,
    mut on_record: impl FnMut(Result<Value, Malformed>),
) -> Closed {
    let mut reader = BufReader::new(stdout);
    let mut record = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Closed::Error(err.to_string()),
        };
        if available.is_empty() {
            parse_record(&record, &mut on_record);
            return Closed::Eof;
        }
        let (chunk, end) = match available.iter().position(|b| *b == b'\n') {
            Some(i) => (&available[..i], true),
            None => (available, false),
        };
        if record.len() + chunk.len() > max {
            return Closed::Oversized(max);
        }
        record.extend_from_slice(chunk);
        let used = chunk.len() + usize::from(end);
        reader.consume(used);
        if end {
            parse_record(&record, &mut on_record);
            record.clear();
        }
    }
}

fn parse_record(record: &[u8], on_record: &mut impl FnMut(Result<Value, Malformed>)) {
    let line = record.strip_suffix(b"\r").unwrap_or(record);
    if line.is_empty() {
        return;
    }
    on_record(serde_json::from_slice(line).map_err(|err| Malformed {
        bytes: line.to_vec(),
        error: err.to_string(),
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Reads one byte at a time, so every record is split across reads.
    struct Trickle<R>(R);

    impl<R: Read> Read for Trickle<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(1);
            self.0.read(&mut buf[..n])
        }
    }

    fn records(input: &[u8], max: usize) -> (Vec<Result<Value, Malformed>>, Closed) {
        let mut out = Vec::new();
        let closed = read_records(Trickle(input), max, |v| out.push(v));
        (out, closed)
    }

    #[test]
    fn framing() {
        let input = "{\"a\":1}\r\n\n{\"b\":\"x\u{2028}y\"}\nnot json\n{\"c\":3}";
        let (out, closed) = records(input.as_bytes(), 1024);
        let [a, b, bad, c] = out.try_into().unwrap();
        assert_eq!(a, Ok(json!({"a":1})));
        assert_eq!(b, Ok(json!({"b":"x\u{2028}y"})));
        assert_eq!(bad.unwrap_err().bytes, b"not json");
        assert_eq!(c, Ok(json!({"c":3})));
        assert_eq!(closed, Closed::Eof);
    }

    #[test]
    fn torn_last_record() {
        let (out, closed) = records(b"{\"a\":1}\n{\"type\":\"assis", 1024);
        assert_eq!(out[0], Ok(json!({"a":1})));
        assert_eq!(out[1].as_ref().unwrap_err().bytes, b"{\"type\":\"assis");
        assert_eq!(closed, Closed::Eof);
    }

    #[test]
    fn record_limit() {
        let small = "{\"a\":\"0123456789\"}\n";
        let (out, closed) = records(small.repeat(3).as_bytes(), small.len() - 1);
        assert_eq!(out.len(), 3, "the limit applies per record");
        assert_eq!(closed, Closed::Eof);

        let input = format!("{small}{{\"big\":\"{}\"}}\n{small}", "x".repeat(100));
        let (out, closed) = records(input.as_bytes(), 64);
        assert_eq!(out.len(), 1);
        assert_eq!(closed, Closed::Oversized(64));
    }
}
