//! Writing an ordinary MP4: the pictures, then one index of them all. Every
//! player opens it, but it is nothing until it is finished.

use std::fs::File;
use std::io::{self, BufWriter, Seek as _, SeekFrom, Write as _};

use super::mp4::{self, Sample, Track};

pub struct PlainMovie {
    file: BufWriter<File>,
    track: Track,
    samples: Vec<Row>,
    offset: u64,
}

struct Row {
    at: u64,
    size: u32,
    key: bool,
}

/// Where the size of the pictures' box is, and how long its head is.
const DATA: (u64, u64) = (mp4::PLAIN_TYPE.len() as u64 + 8, 16);

impl PlainMovie {
    pub fn new(file: File, track: Track) -> io::Result<Self> {
        let mut file = BufWriter::with_capacity(1 << 20, file);
        file.write_all(mp4::PLAIN_TYPE)?;
        // Of a 64-bit size, which is filled in at the end.
        file.write_all(&1u32.to_be_bytes())?;
        file.write_all(b"mdat")?;
        file.write_all(&[0; 8])?;
        Ok(Self {
            file,
            track,
            samples: Vec::new(),
            offset: mp4::PLAIN_TYPE.len() as u64 + DATA.1,
        })
    }

    pub fn track(&self) -> &Track {
        &self.track
    }

    /// Adds the next picture, which must be later than the last.
    pub fn push(&mut self, sample: &Sample) -> io::Result<()> {
        self.file.write_all(&sample.data)?;
        self.samples.push(Row {
            at: sample.at,
            size: u32::try_from(sample.data.len()).map_err(io::Error::other)?,
            key: sample.key,
        });
        self.offset += sample.data.len() as u64;
        Ok(())
    }

    /// Writes the index. The last picture stays until `end`.
    pub fn finish(mut self, end: u64) -> io::Result<()> {
        let rows = &self.samples;
        let ends = rows.iter().skip(1).map(|r| r.at).chain([end]);
        let durations = rows
            .iter()
            .zip(ends)
            .map(|(r, end)| mp4::ticks32(end.saturating_sub(r.at)));
        let table = mp4::Table {
            data_at: mp4::PLAIN_TYPE.len() as u64 + DATA.1,
            durations: durations.collect(),
            sizes: rows.iter().map(|r| r.size).collect(),
            keys: (1..)
                .zip(rows)
                .filter(|(_, r)| r.key)
                .map(|(n, _)| n)
                .collect(),
        };
        self.file.write_all(&mp4::index(&self.track, &table))?;
        let size = self.offset - mp4::PLAIN_TYPE.len() as u64;
        self.file.seek(SeekFrom::Start(DATA.0))?;
        self.file.write_all(&size.to_be_bytes())?;
        self.file
            .into_inner()
            .map_err(|e| e.into_error())?
            .sync_all()
    }
}
