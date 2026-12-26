//! One video file, written as its pictures arrive.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use super::mp4::{self, Sample, TIMESCALE, Track};

/// How a video file's time relates to the capture clock.
///
/// Both run at the same rate, pauses included, so a file's start is all it
/// takes. A picture appears in the file no later than it was captured, by
/// less than a tick (11 µs): seeking to [`FileClock::file_time_ns`] of a
/// frame's capture time finds that frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileClock {
    /// The capture time of the file's first picture, which is at zero.
    pub start_ns: u64,
}

impl FileClock {
    /// Nanoseconds into the file at a capture time; zero before its start.
    pub fn file_time_ns(self, capture_ns: u64) -> u64 {
        capture_ns.saturating_sub(self.start_ns)
    }

    fn ticks(self, capture_ns: u64) -> u64 {
        mp4::ticks(self.file_time_ns(capture_ns))
    }
}

/// An encoded picture on its way into a file.
#[derive(Clone, Debug)]
pub struct Picture {
    pub captured_ns: u64,
    pub key: bool,
    pub data: Vec<u8>,
}

pub struct Movie {
    file: File,
    path: PathBuf,
    clock: FileClock,
    pending: Vec<Sample>,
    pending_bytes: u64,
    written: u64,
    fragments: u32,
    /// Where the last written sample's duration is, and when it appears.
    open: Option<(u64, u64)>,
    last_ns: u64,
}

impl Movie {
    /// Creates the file, readable by its owner only, for pictures from
    /// `start_ns` on. An existing file is an error.
    pub fn create(path: &Path, track: &Track, start_ns: u64) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path)?;
        let header = mp4::header(track);
        file.write_all(&header)?;
        Ok(Self {
            file,
            path: path.to_owned(),
            clock: FileClock { start_ns },
            pending: Vec::new(),
            pending_bytes: 0,
            written: header.len() as u64,
            fragments: 0,
            open: None,
            last_ns: start_ns,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn clock(&self) -> FileClock {
        self.clock
    }

    /// Bytes in the file and on their way there.
    pub fn bytes(&self) -> u64 {
        self.written + self.pending_bytes
    }

    pub fn last_ns(&self) -> u64 {
        self.last_ns
    }

    /// Keeps a picture for the next [`Self::flush`].
    pub fn push(&mut self, picture: Picture) {
        let after = self
            .pending
            .last()
            .map(|s| s.at)
            .or(self.open.map(|(_, at)| at));
        // Two pictures can't share a tick.
        let at = self
            .clock
            .ticks(picture.captured_ns)
            .max(after.map_or(0, |at| at + 1));
        self.last_ns = picture.captured_ns;
        self.pending_bytes += picture.data.len() as u64;
        self.pending.push(Sample {
            at,
            key: picture.key,
            data: picture.data,
        });
    }

    /// Writes what is pending as one fragment. The file is playable up to
    /// there from then on.
    pub fn flush(&mut self) -> io::Result<()> {
        let Some(first) = self.pending.first() else {
            return Ok(());
        };
        self.close_last(first.at)?;
        // Until the next picture says how long it stays, the last one lasts
        // a 60th of a second.
        let fragment = mp4::fragment(self.fragments + 1, &self.pending, TIMESCALE / 60);
        if let Err(error) = self.file.write_all(&fragment.bytes) {
            // Players give up on a file that ends within a fragment, as on
            // a full disk.
            let _ = self.file.set_len(self.written);
            return Err(error);
        }
        let last = self.pending.last().map_or(0, |s| s.at);
        self.open = Some((self.written + fragment.last_duration_at as u64, last));
        self.written += fragment.bytes.len() as u64;
        self.fragments += 1;
        self.pending.clear();
        self.pending_bytes = 0;
        Ok(())
    }

    /// Writes what is left. The last picture stays until `end_ns`.
    pub fn finish(mut self, end_ns: u64) -> io::Result<()> {
        self.flush()?;
        self.close_last(self.clock.ticks(end_ns))
    }

    fn close_last(&mut self, until: u64) -> io::Result<()> {
        let Some((offset, at)) = self.open else {
            return Ok(());
        };
        if until <= at {
            return Ok(());
        }
        self.file.seek(SeekFrom::Start(offset))?;
        self.file
            .write_all(&mp4::ticks32(until - at).to_be_bytes())?;
        self.file.seek(SeekFrom::End(0))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 5_000_000_000_123;
    const SECOND: u64 = 1_000_000_000;

    fn track() -> Track {
        Track {
            width: 1206,
            height: 2622,
            hvcc: vec![1, 2, 3],
        }
    }

    fn picture(captured_ns: u64, key: bool, len: usize) -> Picture {
        Picture {
            captured_ns,
            key,
            data: vec![7; len],
        }
    }

    fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    /// The names and extents of the boxes in `bytes`.
    fn boxes(bytes: &[u8]) -> Vec<(String, std::ops::Range<usize>)> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            let size = u32_at(bytes, at) as usize;
            assert!(size >= 8 && at + size <= bytes.len(), "a whole box");
            let name = String::from_utf8(bytes[at + 4..at + 8].to_vec()).unwrap();
            out.push((name, at + 8..at + size));
            at += size;
        }
        out
    }

    fn child(bytes: &[u8], within: std::ops::Range<usize>, name: &str) -> std::ops::Range<usize> {
        let found = boxes(&bytes[within.clone()])
            .into_iter()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("no {name}"))
            .1;
        found.start + within.start..found.end + within.start
    }

    /// Every sample of a file as (time, duration, size, key), read as a
    /// player would, checking that its data is where the index says.
    fn samples(bytes: &[u8]) -> Vec<(u64, u32, u32, bool)> {
        let mut out = Vec::new();
        for (name, moof) in boxes(bytes) {
            if name != "moof" {
                continue;
            }
            let start = moof.start - 8;
            let traf = child(bytes, moof, "traf");
            let tfdt = child(bytes, traf.clone(), "tfdt");
            let mut at =
                u64::from_be_bytes(bytes[tfdt.start + 4..tfdt.start + 12].try_into().unwrap());
            let trun = child(bytes, traf, "trun").start;
            let mut data = start + u32_at(bytes, trun + 8) as usize;
            for n in 0..u32_at(bytes, trun + 4) as usize {
                let entry = trun + 12 + n * 12;
                let (duration, size) = (u32_at(bytes, entry), u32_at(bytes, entry + 4));
                assert!(
                    bytes[data..data + size as usize].iter().all(|b| *b == 7),
                    "sample data"
                );
                data += size as usize;
                let key = u32_at(bytes, entry + 8) & 0x1_0000 == 0;
                out.push((at, duration, size, key));
                at += u64::from(duration);
            }
        }
        out
    }

    #[test]
    fn a_pause_is_time_and_not_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let mut movie = Movie::create(&path, &track(), START).unwrap();
        movie.push(picture(START, true, 10));
        movie.push(picture(START + SECOND / 10, false, 20));
        movie.flush().unwrap();
        let before = std::fs::metadata(&path).unwrap().len();
        movie.flush().unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), before);

        movie.push(picture(START + 60 * SECOND, false, 30));
        movie.flush().unwrap();
        let bytes = movie.bytes();
        movie.finish(START + 61 * SECOND).unwrap();
        let file = std::fs::read(&path).unwrap();
        assert_eq!(file.len() as u64, bytes);
        assert_eq!(
            samples(&file),
            [
                (0, 9_000, 10, true),
                (9_000, 60 * 90_000 - 9_000, 20, false),
                (60 * 90_000, 90_000, 30, false),
            ]
        );
    }

    #[test]
    fn a_file_is_whole_after_every_flush() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let mut movie = Movie::create(&path, &track(), START).unwrap();
        assert_eq!(
            boxes(&std::fs::read(&path).unwrap())
                .into_iter()
                .map(|b| b.0)
                .collect::<Vec<_>>(),
            ["ftyp", "moov"]
        );
        for n in 0..5 {
            movie.push(picture(START + n * SECOND, n == 0, 5));
            movie.flush().unwrap();
            // No `finish`: this is what a killed process leaves.
            let file = std::fs::read(&path).unwrap();
            assert_eq!(movie.bytes(), file.len() as u64);
            let found = samples(&file);
            assert_eq!(found.len() as u64, n + 1);
            assert_eq!(found.last().unwrap().0, n * 90_000);
        }
    }

    #[test]
    fn pictures_never_share_a_tick_or_run_backwards() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let mut movie = Movie::create(&path, &track(), START).unwrap();
        movie.push(picture(START, true, 1));
        movie.push(picture(START + 1, false, 1));
        movie.flush().unwrap();
        movie.push(picture(START + 2, false, 1));
        movie.finish(START + 3).unwrap();
        let times: Vec<u64> = samples(&std::fs::read(&path).unwrap())
            .iter()
            .map(|s| s.0)
            .collect();
        assert_eq!(times, [0, 1, 2]);
    }

    #[test]
    fn seeking_to_a_capture_time_lands_on_its_picture() {
        let clock = FileClock { start_ns: START };
        for frame in 0..1000u64 {
            let captured = START + frame * 16_666_667;
            let file_ns = u128::from(clock.file_time_ns(captured));
            let shown_ns = u128::from(clock.ticks(captured)) * 1_000_000_000 / 90_000;
            assert!(shown_ns <= file_ns && file_ns - shown_ns < 11_112);
        }
        assert_eq!(clock.file_time_ns(START - 5), 0);
    }

    #[test]
    fn an_existing_file_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        std::fs::write(&path, "kept").unwrap();
        assert!(Movie::create(&path, &track(), START).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"kept");
    }
}
