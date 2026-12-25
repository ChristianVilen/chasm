//! A Claude transcript read from its end.
//!
//! What a rewind or a fork looks for is nearly always close to the end of
//! a file that can be hundreds of megabytes, and each entry names the one
//! before it, which Claude wrote earlier. So one [`Transcript`] answers a
//! chain of lookups in a single pass back through the file, no further
//! than the last one needs.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::LazyLock;

use memchr::memmem::{Finder, FinderRev};
use serde_json::Value;

/// How much is read at a time.
const CHUNK: usize = 1 << 20;

/// An entry found, and whether Claude still loads it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Found {
    pub entry: Value,
    /// It is before a compaction. Claude loads a compacted transcript from
    /// its newest `compact_boundary` on, so it doesn't know this entry.
    pub compacted: bool,
}

/// A transcript as long as it was when opened, whatever is appended since.
pub(super) struct Transcript<R> {
    file: R,
    len: u64,
    /// Where what was read begins.
    pos: u64,
    /// Read and not looked through yet, from `pos` on. Its first line may
    /// begin before `pos`.
    held: Vec<u8>,
    /// A compaction's boundary was passed.
    compacted: bool,
}

impl Transcript<File> {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self::new(file, len))
    }
}

impl<R: Read + Seek> Transcript<R> {
    pub fn new(file: R, len: u64) -> Self {
        Self {
            file,
            len,
            pos: len,
            held: Vec::new(),
            compacted: false,
        }
    }

    /// The entry `uuid`: the nearest before the entry found last, where the
    /// one it names is, or else the last there is.
    pub fn find(&mut self, uuid: &str) -> io::Result<Option<Found>> {
        let whole = self.pos == self.len;
        let found = self.back_to(uuid)?;
        if found.is_some() || whole {
            return Ok(found);
        }
        self.pos = self.len;
        self.held.clear();
        self.compacted = false;
        self.back_to(uuid)
    }

    /// Looks back for the entry `uuid` from where the last lookup stopped.
    fn back_to(&mut self, uuid: &str) -> io::Result<Option<Found>> {
        static BOUNDARY: LazyLock<Finder<'static>> =
            LazyLock::new(|| Finder::new(b"compact_boundary"));
        let named = FinderRev::new(uuid.as_bytes());
        loop {
            // The whole lines held begin after the first line break, or
            // with the file.
            let from = match self.pos {
                0 => 0,
                _ => memchr::memchr(b'\n', &self.held).map_or(self.held.len(), |at| at + 1),
            };
            // Most chunks have neither, and pass without a look at their
            // lines.
            let lines = &self.held[from..];
            if named.rfind(lines).is_some() || BOUNDARY.find(lines).is_some() {
                while self.held.len() > from {
                    let end = self.held.len() - usize::from(self.held.ends_with(b"\n"));
                    let start = memchr::memrchr(b'\n', &self.held[from..end.max(from)])
                        .map_or(from, |at| from + at + 1);
                    let line = self.held.split_off(start);
                    let is_named = named.rfind(&line).is_some();
                    if !is_named && BOUNDARY.find(&line).is_none() {
                        continue;
                    }
                    let entry: Value = serde_json::from_slice(&line).unwrap_or_default();
                    let compacted = self.compacted;
                    self.compacted |= entry["type"] == "system"
                        && entry["subtype"] == "compact_boundary"
                        && entry["isSidechain"] != true;
                    if is_named && entry["uuid"].as_str() == Some(uuid) {
                        return Ok(Some(Found { entry, compacted }));
                    }
                }
            }
            self.held.truncate(from);
            if self.pos == 0 {
                return Ok(None);
            }
            self.read_before()?;
        }
    }

    /// Reads the chunk before what is held.
    fn read_before(&mut self) -> io::Result<()> {
        // A line longer than a chunk is read in ever larger ones.
        let size = (CHUNK.max(self.held.len()) as u64).min(self.pos);
        self.pos -= size;
        self.file.seek(SeekFrom::Start(self.pos))?;
        let mut chunk = vec![0; size as usize];
        self.file.read_exact(&mut chunk)?;
        chunk.append(&mut self.held);
        self.held = chunk;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    fn transcript(text: &str) -> Transcript<Cursor<&[u8]>> {
        Transcript::new(Cursor::new(text.as_bytes()), text.len() as u64)
    }

    /// [`Transcript::find`] by reading every line, with the line found last
    /// in `last`.
    fn read_through(text: &str, last: &mut Option<usize>, uuid: &str) -> Option<Found> {
        let entries: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap_or_default())
            .collect();
        let before = |end: usize| entries[..end].iter().rposition(|e| e["uuid"] == uuid);
        let at = last.and_then(before).or_else(|| before(entries.len()));
        *last = at;
        let at = at?;
        let compacted = entries[at + 1..].iter().any(|e| {
            e["type"] == "system" && e["subtype"] == "compact_boundary" && e["isSidechain"] != true
        });
        Some(Found {
            entry: entries[at].clone(),
            compacted,
        })
    }

    /// Entries are found across chunks, in lines longer than one, and
    /// before a torn last line.
    #[test]
    fn a_long_transcript_is_looked_through_across_chunks() {
        let pad = "x".repeat(CHUNK / 3);
        let mut text = String::new();
        for n in 0..12 {
            text += &json!({"type": "user", "uuid": format!("u{n:02}"), "pad": pad}).to_string();
            text.push('\n');
        }
        let long = "y".repeat(3 * CHUNK);
        text += &json!({"type": "user", "uuid": "long", "pad": long}).to_string();
        text += "\n{\"type\":\"user\",\"uuid\":\"to";
        let (mut t, mut last) = (transcript(&text), None);
        for uuid in ["long", "u11", "u03", "u00", "u07", "gone", "u02"] {
            let expected = read_through(&text, &mut last, uuid);
            assert_eq!(t.find(uuid).unwrap(), expected, "{uuid}");
        }
    }

    /// A lookup reads no further back than the entry it finds.
    #[test]
    fn a_lookup_near_the_end_leaves_the_start_unread() {
        let mut text = "z".repeat(10 * CHUNK);
        text += "\n{\"type\":\"user\",\"uuid\":\"u1\"}\n";
        let mut t = transcript(&text);
        assert!(t.find("u1").unwrap().is_some());
        assert!(t.pos >= 9 * CHUNK as u64);
    }

    proptest! {
        /// Any order of lookups gives what reading every line does.
        #[test]
        fn lookups_match_reading_every_line(
            lines in prop::collection::vec((0..6u8, 0..5u8), 0..24),
            torn in any::<bool>(),
            asked in prop::collection::vec(0..7u8, 1..6),
        ) {
            let mut text = lines
                .iter()
                .map(|(uuid, kind)| {
                    let uuid = format!("id-{uuid}");
                    match kind {
                        0 => json!({"type": "system", "subtype": "compact_boundary", "uuid": uuid}),
                        1 => json!({"type": "system", "subtype": "compact_boundary", "uuid": uuid,
                                    "isSidechain": true}),
                        // One that only talks of a boundary, and of another entry.
                        2 => json!({"type": "user", "uuid": uuid, "text": "compact_boundary id-1"}),
                        3 => return String::new(),
                        _ => json!({"type": "assistant", "uuid": uuid, "parentUuid": "id-2"}),
                    }
                    .to_string()
                })
                .collect::<Vec<_>>()
                .join("\n");
            if !torn {
                text.push('\n');
            }
            let (mut t, mut last) = (transcript(&text), None);
            for uuid in asked {
                let uuid = format!("id-{uuid}");
                let expected = read_through(&text, &mut last, &uuid);
                prop_assert_eq!(t.find(&uuid).unwrap(), expected);
            }
        }
    }
}
