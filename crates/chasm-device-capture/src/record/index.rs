//! Where the pictures of a file are, read from the file itself, also while
//! it is being written.
//!
//! Only what [`super::mp4`] writes is understood. A file cut off in the
//! middle of a fragment has the pictures up to there.

use std::fs::File;
use std::io::{self, BufReader, Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use super::mp4::{TIMESCALE, Track, ticks};

/// No index of a fragment is near this long: a fragment has a second of
/// pictures.
const MAX_INDEX: u64 = 4 << 20;
/// The largest encoded picture taken for one.
const MAX_SAMPLE: u32 = 64 << 20;

/// One picture in a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// When it appears, in the file's ticks.
    pub at: u64,
    offset: u64,
    size: u32,
    pub key: bool,
}

/// The pictures of a file, in order.
#[derive(Clone, Debug)]
pub struct Index {
    path: PathBuf,
    track: Track,
    entries: Vec<Entry>,
    /// The end of the last whole fragment.
    read_to: u64,
    /// Where the last picture's duration is. It is rewritten once the next
    /// picture comes or the file ends.
    last_duration_at: u64,
    /// When the last picture ends, in ticks.
    end: u64,
}

impl Index {
    /// Reads the file at `path`. `None` if it has no header yet.
    pub fn open(path: &Path) -> io::Result<Option<Self>> {
        let mut file = BufReader::new(File::open(path)?);
        let len = file.get_ref().metadata()?.len();
        let mut at = 0;
        while let Some((name, size)) = next_box(&mut file, at, len)? {
            if &name == b"moov" {
                let body = read_body(&mut file, size - 8)?;
                let track = track(&body).ok_or_else(|| bad("a header of another program's"))?;
                let mut index = Self {
                    path: path.to_owned(),
                    track,
                    entries: Vec::new(),
                    read_to: at + size,
                    last_duration_at: 0,
                    end: 0,
                };
                index.read_on(&mut file, len)?;
                return Ok(Some(index));
            }
            at += size;
        }
        Ok(None)
    }

    /// Takes in what was written since. Whether anything was.
    pub fn refresh(&mut self) -> io::Result<bool> {
        let mut file = BufReader::new(File::open(&self.path)?);
        let len = file.get_ref().metadata()?.len();
        let before = (self.entries.len(), self.end);
        self.read_on(&mut file, len)?;
        Ok(before != (self.entries.len(), self.end))
    }

    fn read_on(&mut self, file: &mut BufReader<File>, len: u64) -> io::Result<()> {
        while let Some((name, size)) = next_box(file, self.read_to, len)? {
            if &name != b"moof" {
                self.read_to += size;
                continue;
            }
            let moof = self.read_to;
            // The pictures' bytes come right after, and may not be there yet.
            let Some((data, data_size)) = next_box(file, moof + size, len)? else {
                break;
            };
            if &data != b"mdat" {
                return Err(bad("a fragment without pictures"));
            }
            file.seek(SeekFrom::Start(moof + 8))?;
            let body = read_body(file, size - 8)?;
            self.fragment(&body, moof, moof + size + data_size)
                .ok_or_else(|| bad("a fragment that can't be read"))?;
            self.read_to = moof + size + data_size;
        }
        if let Some(last) = self.entries.last() {
            file.seek(SeekFrom::Start(self.last_duration_at))?;
            let mut duration = [0; 4];
            file.read_exact(&mut duration)?;
            self.end = last.at + u64::from(u32::from_be_bytes(duration));
        }
        Ok(())
    }

    /// Takes in a `moof` at `moof`, whose pictures end at `end`.
    fn fragment(&mut self, body: &[u8], moof: u64, end: u64) -> Option<()> {
        let traf = child(body, b"traf")?;
        let mut at = u64::from_be_bytes(child(traf, b"tfdt")?.get(4..12)?.try_into().ok()?);
        let trun = child(traf, b"trun")?;
        let trun_at = moof + 8 + (trun.as_ptr() as usize - body.as_ptr() as usize) as u64;
        let count = u32_at(trun, 4)? as usize;
        let mut offset = moof + u64::from(u32_at(trun, 8)?);
        // Checked before anything is allocated for them.
        let (rows, _) = trun.get(12..)?.as_chunks::<12>();
        if rows.len() != count {
            return None;
        }
        for (n, row) in rows.iter().enumerate() {
            let (duration, size, flags) = (u32_at(row, 0)?, u32_at(row, 4)?, u32_at(row, 8)?);
            if size > MAX_SAMPLE || offset + u64::from(size) > end {
                return None;
            }
            self.entries.push(Entry {
                at,
                offset,
                size,
                key: flags & 0x1_0000 == 0,
            });
            self.last_duration_at = trun_at + 12 + n as u64 * 12;
            at += u64::from(duration);
            offset += u64::from(size);
        }
        Some(())
    }

    /// Of a file that isn't there, whose pictures appear at `times`, the
    /// first of them a key frame. For tests of what goes by an index.
    #[doc(hidden)]
    pub fn pretend(path: &Path, times_ns: &[u64], end_ns: u64) -> Self {
        let entry = |(n, at): (usize, &u64)| Entry {
            at: ticks(*at),
            offset: 0,
            size: 0,
            key: n == 0,
        };
        Self {
            path: path.to_owned(),
            track: Track {
                width: 1206,
                height: 2622,
                ..Track::default()
            },
            entries: times_ns.iter().enumerate().map(entry).collect(),
            read_to: 0,
            last_duration_at: 0,
            end: ticks(end_ns),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The pictures' size.
    pub fn size(&self) -> (u32, u32) {
        (self.track.width.into(), self.track.height.into())
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn track(&self) -> &Track {
        &self.track
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// When the last picture ends, in nanoseconds into the file. While the
    /// file is being written, the last picture may stay for longer.
    pub fn end_ns(&self) -> u64 {
        ns(self.end)
    }

    /// The picture on the screen at `file_ns`, by number. One from before
    /// the first picture gives the first.
    pub fn at(&self, file_ns: u64) -> Option<usize> {
        let ticks = ticks(file_ns);
        let after = self.entries.partition_point(|e| e.at <= ticks);
        (!self.entries.is_empty()).then(|| after.saturating_sub(1))
    }

    /// When picture `n` appears, in nanoseconds into the file. Asking
    /// [`Self::at`] for that time gives the picture.
    pub fn time_ns(&self, n: usize) -> Option<u64> {
        self.entries.get(n).map(|e| ns(e.at))
    }

    /// The key frame that picture `n` is decoded from.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn key_of(&self, n: usize) -> usize {
        let upto = &self.entries[..=n.min(self.entries.len().saturating_sub(1))];
        upto.iter().rposition(|e| e.key).unwrap_or(0)
    }

    /// The encoded picture `n`, from the file opened as `file`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn read(&self, file: &mut File, n: usize) -> io::Result<Vec<u8>> {
        let entry = self.entries.get(n).ok_or(io::ErrorKind::InvalidInput)?;
        let mut data = vec![0; entry.size as usize];
        file.seek(SeekFrom::Start(entry.offset))?;
        file.read_exact(&mut data)?;
        Ok(data)
    }
}

/// Rounded up, so that a tick's time is in the tick.
fn ns(ticks: u64) -> u64 {
    let ns = (u128::from(ticks) * 1_000_000_000).div_ceil(u128::from(TIMESCALE));
    u64::try_from(ns).unwrap_or(u64::MAX)
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// The name and size of the box at `at`, with the reader after its head.
/// `None` if it isn't whole.
fn next_box(file: &mut BufReader<File>, at: u64, len: u64) -> io::Result<Option<([u8; 4], u64)>> {
    if at + 8 > len {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(at))?;
    let mut head = [0; 8];
    file.read_exact(&mut head)?;
    let [a, b, c, d, name @ ..] = head;
    let size = u64::from(u32::from_be_bytes([a, b, c, d]));
    if size < 8 {
        return Err(bad("a box without a size"));
    }
    Ok((at + size <= len).then_some((name, size)))
}

fn read_body(file: &mut BufReader<File>, len: u64) -> io::Result<Vec<u8>> {
    if len > MAX_INDEX {
        return Err(bad("an index that is too long"));
    }
    let mut body = vec![0; len as usize];
    file.read_exact(&mut body)?;
    Ok(body)
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The content of the first box `name` in `within`.
fn child<'a>(within: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    let mut rest = within;
    loop {
        let size = u32_at(rest, 0)? as usize;
        let whole = rest.get(..size).filter(|b| b.len() >= 8)?;
        if &whole[4..8] == name {
            return Some(&whole[8..]);
        }
        rest = &rest[size..];
    }
}

/// The track that `moov` describes.
fn track(moov: &[u8]) -> Option<Track> {
    let media = child(child(child(moov, b"trak")?, b"mdia")?, b"minf")?;
    let formats = child(child(media, b"stbl")?, b"stsd")?;
    let format = child(formats.get(8..)?, b"hvc1")?;
    let size = |at: usize| Some(u16::from_be_bytes(format.get(at..at + 2)?.try_into().ok()?));
    Some(Track {
        width: size(24)?,
        height: size(26)?,
        hvcc: child(format.get(78..)?, b"hvcC")?.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::movie::{Movie, Picture};
    use super::*;

    const START: u64 = 7_000_000_000_321;
    const SECOND: u64 = 1_000_000_000;

    fn movie(path: &Path) -> Movie {
        let track = Track {
            width: 1206,
            height: 2622,
            hvcc: vec![1, 2, 3],
        };
        Movie::create(path, &track, START).unwrap()
    }

    fn picture(captured_ns: u64, key: bool, byte: u8, len: usize) -> Picture {
        Picture {
            captured_ns,
            key,
            data: vec![byte; len],
        }
    }

    #[test]
    fn a_growing_file_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let mut movie = movie(&path);
        let mut index = Index::open(&path).unwrap().expect("a header");
        assert_eq!(index.size(), (1206, 2622));
        assert_eq!(index.track().hvcc, [1, 2, 3]);
        assert_eq!((index.at(0), index.end_ns()), (None, 0));

        movie.push(picture(START, true, 1, 10));
        movie.push(picture(START + SECOND, false, 2, 20));
        movie.flush().unwrap();
        assert!(index.refresh().unwrap());
        assert!(!index.refresh().unwrap());
        assert_eq!(index.entries().len(), 2);

        // The last picture stayed until this one.
        movie.push(picture(START + 9 * SECOND, true, 3, 5));
        movie.flush().unwrap();
        assert!(index.refresh().unwrap());
        movie.finish(START + 20 * SECOND).unwrap();
        assert!(index.refresh().unwrap());
        assert_eq!(index.end_ns(), 20 * SECOND);

        assert_eq!(index.at(SECOND - 20_000), Some(0));
        assert_eq!(index.at(SECOND), Some(1));
        assert_eq!(index.at(8 * SECOND), Some(1));
        assert_eq!(index.at(100 * SECOND), Some(2));
        assert_eq!((index.key_of(1), index.key_of(2)), (0, 2));
        let mut file = File::open(&path).unwrap();
        assert_eq!(index.read(&mut file, 1).unwrap(), [2; 20]);
        assert_eq!(index.read(&mut file, 2).unwrap(), [3; 5]);
    }

    #[test]
    fn a_pictures_own_time_finds_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let mut movie = movie(&path);
        for n in 0..500 {
            movie.push(picture(START + n * 16_666_667, n % 60 == 0, 0, 3));
        }
        movie.finish(START + 9 * SECOND).unwrap();
        let index = Index::open(&path).unwrap().unwrap();
        for n in 0..500 {
            assert_eq!(index.at(index.time_ns(n).unwrap()), Some(n));
            assert_eq!(index.at(n as u64 * 16_666_667), Some(n));
        }
    }

    #[test]
    fn a_fragment_cut_short_isnt_there_yet() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let mut movie = movie(&path);
        movie.push(picture(START, true, 1, 100));
        movie.flush().unwrap();
        let whole = std::fs::read(&path).unwrap();
        movie.push(picture(START + SECOND, false, 2, 100));
        movie.finish(START + 2 * SECOND).unwrap();
        let all = std::fs::read(&path).unwrap();
        for cut in whole.len()..all.len() {
            std::fs::write(&path, &all[..cut]).unwrap();
            assert_eq!(Index::open(&path).unwrap().unwrap().entries().len(), 1);
        }
        for cut in 0..40 {
            std::fs::write(&path, &all[..cut]).unwrap();
            assert!(Index::open(&path).unwrap().is_none());
        }
    }

    #[test]
    fn nonsense_is_refused_and_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let mut movie = movie(&path);
        movie.push(picture(START, true, 1, 100));
        movie.finish(START + SECOND).unwrap();
        let good = std::fs::read(&path).unwrap();
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0xff;
            std::fs::write(&path, &bad).unwrap();
            // Any answer but a panic.
            let _ = Index::open(&path);
        }
    }
}
