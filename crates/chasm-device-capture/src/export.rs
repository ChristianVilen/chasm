//! Joining stretches of a run's videos into one ordinary MP4.
//!
//! Pictures of the movie's own size are copied as they were encoded, so
//! nothing is lost and it takes about as long as copying the files. Those of
//! another size, as after the device was turned, are fitted into it and
//! encoded again, as are those that a stretch begins with up to the next key
//! frame. Stretches without video become a card that says so.
//!
//! A recording has a picture only where the screen changed. What is drawn
//! over it moves over a still screen too, so then the last picture is encoded
//! again as often as the drawing changes, up to [`STEP`] apart.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};

use crate::compose::{Composer, Composing};
use crate::gpu::pixel_buffer;
use crate::nv12::Patch;
use crate::picture::Picture;
use crate::playback::Decoder;
use crate::record::{
    Encoder, Index, Pace, PlainMovie, RecordingConfig, Sample, TIMESCALE, Track, ticks,
};

/// The time between two pictures while what is drawn moves, in ticks.
const STEP: u64 = TIMESCALE as u64 / 60;
/// The pictures that are decoded, drawn over and encoded at a time. Each is
/// done by other hardware, which goes on with the next meanwhile.
const DECODED: usize = 4;
const COMPOSED: usize = 3;
const ENCODED: usize = 8;
/// How long the encoder may take for a picture before it is told that no more
/// come.
const HELD: Duration = Duration::from_millis(500);

/// A stretch of the movie.
#[derive(Clone)]
pub enum Part {
    /// A file from `from_ns` to `until_ns`, in nanoseconds into it. The first
    /// picture is the one that was on the screen then.
    Film {
        index: Arc<Index>,
        from_ns: u64,
        until_ns: u64,
    },
    /// A still of the movie's size: a grey level for each pixel, row by row.
    Card { grey: Arc<[u8]>, for_ns: u64 },
}

/// What is drawn over the films.
pub struct Drawn<'a> {
    /// The rows of the movie below the films, which are black.
    pub room: u32,
    /// What to draw over the part of a number, so many nanoseconds into its
    /// file. The same patches are the same drawing.
    #[allow(clippy::type_complexity)]
    pub at: &'a mut dyn FnMut(usize, u64) -> Vec<Arc<Patch>>,
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// Without the path, which is of a hidden file.
    #[error("{}", .0.kind())]
    Io(#[from] io::Error),
    #[error("the video can't be converted ({0})")]
    Video(i32),
    #[error("{0}")]
    Gpu(String),
    #[error("there is no video to export")]
    Empty,
    #[error("it was called off")]
    CalledOff,
}

/// Writes the parts one after the other to `path`, in pictures of `size`.
/// The file is there only once it is whole, and no other is touched.
/// `progress` is told how much is done, from 0 to 1, and says whether to go on.
pub fn export(
    path: &Path,
    size: (u32, u32),
    parts: &[Part],
    mut drawn: Option<Drawn<'_>>,
    progress: &dyn Fn(f32) -> bool,
) -> Result<(), ExportError> {
    let unfinished = beside(path)?;
    let unfinished = unfinished.path();
    // What was encoded in another session has another header at times, and a
    // file has one. Then all is encoded anew.
    let mut done = write(unfinished, size, parts, drawn.as_mut(), progress, false);
    if matches!(done, Err(Stop::Mixed)) {
        done = write(unfinished, size, parts, drawn.as_mut(), progress, true);
    }
    let done = done.map_err(|stop| match stop {
        Stop::Error(e) => e,
        Stop::Mixed => ExportError::Video(0),
    });
    // Deleted with its handle, unless it has another name by then.
    done.and_then(|()| Ok(fs::rename(unfinished, path)?))
}

/// An empty file in the directory of `path` with a name no other has.
fn beside(path: &Path) -> io::Result<tempfile::NamedTempFile> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .suffix(".part")
        .tempfile_in(dir.unwrap_or(Path::new(".")))
}

enum Stop {
    Error(ExportError),
    /// The parts' encodings can't be in one file.
    Mixed,
}

impl<E: Into<ExportError>> From<E> for Stop {
    fn from(e: E) -> Self {
        Stop::Error(e.into())
    }
}

fn video(status: i32) -> ExportError {
    ExportError::Video(status)
}

struct Writing<'a> {
    path: &'a Path,
    movie: Option<PlainMovie>,
}

impl Writing<'_> {
    fn push(&mut self, track: &Track, sample: &Sample) -> Result<(), Stop> {
        let movie = match &mut self.movie {
            Some(movie) if movie.track() != track => return Err(Stop::Mixed),
            Some(movie) => movie,
            None => {
                let mut options = OpenOptions::new();
                options.write(true).truncate(true);
                let file = options.open(self.path)?;
                self.movie.insert(PlainMovie::new(file, track.clone())?)
            }
        };
        Ok(movie.push(sample)?)
    }
}

fn write(
    path: &Path,
    size: (u32, u32),
    parts: &[Part],
    mut drawn: Option<&mut Drawn<'_>>,
    progress: &dyn Fn(f32) -> bool,
    anew: bool,
) -> Result<(), Stop> {
    let long = |part: &Part| match part {
        Part::Film {
            from_ns,
            until_ns,
            index,
        } if !index.entries().is_empty() => ticks(*until_ns).saturating_sub(ticks(*from_ns)),
        Part::Film { .. } => 0,
        Part::Card { for_ns, .. } => ticks(*for_ns).max(1),
    };
    let all: u64 = parts.iter().map(long).sum();
    let step = |at: u64| match progress(at as f32 / all.max(1) as f32) {
        true => Ok(()),
        false => Err(ExportError::CalledOff),
    };
    let mut out = Writing { path, movie: None };
    let mut making = Making {
        size,
        room: drawn.as_ref().map_or(0, |drawn| drawn.room),
        decoding: None,
        composer: None,
        encoding: None,
        // What is copied goes on in the same file, whose header depends on
        // the pace that the recorder encoded with.
        pace: match anew || drawn.is_some() {
            true => Pace::Unhurried,
            false => Pace::Live,
        },
    };
    let mut start = 0;
    let mut copied: Option<(&Path, usize)> = None;
    for (number, part) in parts.iter().enumerate() {
        step(start)?;
        match part {
            // Two pictures can't appear at one time.
            Part::Film { .. } if long(part) == 0 => continue,
            Part::Film {
                index,
                from_ns,
                until_ns,
            } => {
                let stretch = Stretch {
                    index,
                    from: ticks(*from_ns),
                    until: ticks(*until_ns),
                    start,
                };
                let copies = index.size() == size && !anew && drawn.is_none();
                let path = index.path();
                let on = copied.filter(|(before, _)| *before == path);
                let on = on.map(|(_, last)| last);
                let mut draw = |ns| match &mut drawn {
                    Some(drawn) => (drawn.at)(number, ns),
                    None => Vec::new(),
                };
                let last = stretch.write(copies, on, &mut draw, &step, &mut making, &mut out);
                copied = last?.map(|last| (path, last));
            }
            Part::Card { grey, .. } => {
                copied = None;
                let card = card(size, grey).ok_or(video(0))?;
                making.card(&card, start, &mut out)?;
            }
        }
        start += long(part);
    }
    making.finish(&mut out)?;
    let movie = out.movie.ok_or(ExportError::Empty)?;
    Ok(movie.finish(start)?)
}

/// A part of a file and where it goes, in ticks.
struct Stretch<'a> {
    index: &'a Index,
    from: u64,
    until: u64,
    start: u64,
}

impl<'a> Stretch<'a> {
    /// Writes it, after picture `on` of the same file if that was copied. The
    /// last picture copied, if the stretch ends with one.
    fn write(
        &self,
        copies: bool,
        on: Option<usize>,
        draw: &mut dyn FnMut(u64) -> Vec<Arc<Patch>>,
        step: &dyn Fn(u64) -> Result<(), ExportError>,
        making: &mut Making<'a>,
        out: &mut Writing,
    ) -> Result<Option<usize>, Stop> {
        let entries = self.index.entries();
        let first = entries.partition_point(|e| e.at <= self.from);
        let first = first.saturating_sub(1);
        let within = entries
            .partition_point(|e| e.at < self.until)
            .max(first + 1);
        // When picture `n` appears, from the stretch's beginning.
        let appears = |n: usize| match n == first {
            true => 0,
            false => entries[n].at - self.from,
        };
        // The first that can be copied, with all after it.
        let copied = match copies {
            // It is still on the screen, and the next builds on it.
            true if on == Some(first) => first + 1,
            true => (first..within).find(|n| entries[*n].key).unwrap_or(within),
            false => within,
        };
        let goes_on = copies && on == Some(first);
        if first < copied && !goes_on {
            for n in first..copied {
                step(self.start + appears(n))?;
                let picture = making.decoding(self.index)?.picture(n, copied)?;
                let gone = match n + 1 < within {
                    true => appears(n + 1),
                    false => self.until - self.from,
                };
                let mut at = appears(n);
                loop {
                    step(self.start + at)?;
                    let into = u128::from(self.from + at) * 1_000_000_000;
                    let patches = draw((into / u128::from(TIMESCALE)) as u64);
                    making.compose(&picture, patches, self.start + at, out)?;
                    at += STEP;
                    // Not again where the next picture is about to appear.
                    if at + STEP / 2 >= gone {
                        break;
                    }
                }
            }
        }
        if copied < within {
            // What is encoded after these can't build on what was before.
            making.finish(out)?;
            let mut file = File::open(self.index.path())?;
            for (n, entry) in entries.iter().enumerate().take(within).skip(copied) {
                step(self.start + appears(n))?;
                let sample = Sample {
                    at: self.start + appears(n),
                    key: entry.key,
                    data: self.index.read(&mut file, n)?,
                };
                out.push(self.index.track(), &sample)?;
            }
        }
        Ok((goes_on || copied < within).then_some(within - 1))
    }
}

/// What goes on from one part to the next: a stretch most often begins with
/// the picture that the one before it ended with.
struct Making<'a> {
    size: (u32, u32),
    room: u32,
    decoding: Option<Decoding<'a>>,
    composer: Option<Composer>,
    encoding: Option<Encoding>,
    pace: Pace,
}

impl<'a> Making<'a> {
    fn decoding(&mut self, index: &'a Index) -> Result<&mut Decoding<'a>, ExportError> {
        let before = self.decoding.take();
        let before = before.filter(|before| before.index.path() == index.path());
        Ok(self.decoding.insert(match before {
            Some(before) => before,
            None => Decoding::new(index)?,
        }))
    }

    fn encoding(&mut self) -> Result<&mut Encoding, ExportError> {
        let before = self.encoding.take();
        Ok(self.encoding.insert(match before {
            Some(before) => before,
            None => Encoding::new(self.size, self.pace)?,
        }))
    }

    /// Encodes `film` with the patches over it, unless that is what shows.
    fn compose(
        &mut self,
        film: &Picture,
        patches: Vec<Arc<Patch>>,
        at: u64,
        out: &mut Writing,
    ) -> Result<(), Stop> {
        if self.composer.is_none() {
            let composer = Composer::new(self.size, self.room);
            self.composer = Some(composer.map_err(|why| ExportError::Gpu(why.to_string()))?);
        }
        let encoding = self.encoding()?;
        let is_same = |(shown, over): &(Picture, Vec<Arc<Patch>>)| {
            std::ptr::eq(&**shown.buffer(), &**film.buffer())
                && over.len() == patches.len()
                && over.iter().zip(&patches).all(|(a, b)| Arc::ptr_eq(a, b))
        };
        if encoding.shows.as_ref().is_some_and(is_same) {
            return Ok(());
        }
        let composer = self.composer.as_mut().expect("made above");
        let composing = composer.compose(film, &patches).ok_or(video(0))?;
        let encoding = self.encoding()?;
        encoding.shows = Some((film.clone(), patches));
        encoding.composing.push_back((at, composing));
        match encoding.composing.len() < COMPOSED {
            true => Ok(()),
            false => encoding.compose_first(out),
        }
    }

    /// Encodes a card.
    fn card(&mut self, card: &Buffer, at: u64, out: &mut Writing) -> Result<(), Stop> {
        let encoding = self.encoding()?;
        encoding.compose_all(out)?;
        encoding.shows = None;
        encoding.encode(card, at, out)
    }

    /// Writes all that was encoded, and ends that.
    fn finish(&mut self, out: &mut Writing) -> Result<(), Stop> {
        match self.encoding.take() {
            Some(encoding) => encoding.finish(out),
            None => Ok(()),
        }
    }
}

/// Decodes pictures of a file, mostly one after the other.
struct Decoding<'a> {
    index: &'a Index,
    file: File,
    decoder: Decoder,
    /// The next to give to the decoder.
    next: usize,
    /// Those that it was given and that were not taken yet, up to that.
    coming: VecDeque<mpsc::Receiver<Result<Picture, i32>>>,
    last: Option<(usize, Picture)>,
}

impl<'a> Decoding<'a> {
    fn new(index: &'a Index) -> Result<Self, ExportError> {
        Ok(Self {
            index,
            file: File::open(index.path())?,
            decoder: Decoder::new(index.track()).map_err(video)?,
            next: 0,
            coming: VecDeque::new(),
            last: None,
        })
    }

    /// Picture `n`. Those after it are wanted next, up to `until`.
    fn picture(&mut self, n: usize, until: usize) -> Result<Picture, ExportError> {
        if let Some((_, last)) = self.last.as_ref().filter(|(last, _)| *last == n) {
            return Ok(last.clone());
        }
        if n != self.next - self.coming.len() {
            self.coming.clear();
            let key = self.index.key_of(n);
            // What was decoded already is what the next ones build on.
            if self.next <= key || self.next > n {
                self.next = key;
            }
            while self.next < n {
                let data = self.index.read(&mut self.file, self.next)?;
                let none = None::<fn(Result<Picture, i32>)>;
                self.decoder.decode(&data, none).map_err(video)?;
                self.next += 1;
            }
        }
        while self.next < until.max(n + 1) && self.coming.len() < DECODED {
            let data = self.index.read(&mut self.file, self.next)?;
            let (sent, made) = mpsc::channel();
            let sent = move |picture| {
                let _ = sent.send(picture);
            };
            self.decoder.decode(&data, Some(sent)).map_err(video)?;
            self.coming.push_back(made);
            self.next += 1;
        }
        if self.next >= until {
            // Nothing more comes that would push these out.
            self.decoder.drain();
        }
        let made = self.coming.pop_front().ok_or(video(0))?;
        let picture = made.recv().map_err(|_| video(0))?.map_err(video)?;
        self.last = Some((n, picture.clone()));
        Ok(picture)
    }
}

type Buffer = CFRetained<CVPixelBuffer>;
type Encoded = Result<(Arc<Track>, Sample), i32>;

/// Encodes pictures, the first as a key frame.
struct Encoding {
    /// The film's picture that was composed last, and what is over it.
    shows: Option<(Picture, Vec<Arc<Patch>>)>,
    composing: VecDeque<(u64, Composing)>,
    encoder: Encoder,
    /// What isn't written yet, each with the encoder's time for it.
    encoded: VecDeque<(u64, mpsc::Receiver<Encoded>)>,
}

impl Encoding {
    fn new(size: (u32, u32), pace: Pace) -> Result<Self, ExportError> {
        let quality = RecordingConfig::DEFAULT_QUALITY;
        let encoder = Encoder::new(size.0, size.1, quality, pace);
        Ok(Self {
            shows: None,
            composing: VecDeque::new(),
            encoder: encoder.map_err(video)?,
            encoded: VecDeque::new(),
        })
    }

    fn compose_first(&mut self, out: &mut Writing) -> Result<(), Stop> {
        let Some((at, composing)) = self.composing.pop_front() else {
            return Ok(());
        };
        let picture = composing.finished().ok_or(video(0))?;
        self.encode(&picture, at, out)
    }

    fn compose_all(&mut self, out: &mut Writing) -> Result<(), Stop> {
        while !self.composing.is_empty() {
            self.compose_first(out)?;
        }
        Ok(())
    }

    fn encode(&mut self, picture: &Buffer, at: u64, out: &mut Writing) -> Result<(), Stop> {
        let (sent, encoded) = mpsc::channel();
        // Its own pace doesn't matter, only the order.
        let time = at * 11_112;
        self.encoder
            .encode(picture, time, move |encoded| {
                let _ = sent.send(encoded.map(|(track, p)| {
                    let (key, data) = (p.key, p.data);
                    (track, Sample { at, key, data })
                }));
            })
            .map_err(video)?;
        self.encoded.push_back((time, encoded));
        match self.encoded.len() < ENCODED {
            true => Ok(()),
            false => self.write_first(out),
        }
    }

    /// Writes the first that was encoded. A picture that the encoder left out
    /// leaves the one before it standing.
    fn write_first(&mut self, out: &mut Writing) -> Result<(), Stop> {
        let Some((time, encoded)) = self.encoded.pop_front() else {
            return Ok(());
        };
        let first = match encoded.recv_timeout(HELD) {
            // It waits for more before it gives this one. To ask for each is
            // to have it do one at a time.
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.encoder.drain_until(time);
                encoded.try_recv().ok()
            }
            other => other.ok(),
        };
        if let Some(encoded) = first {
            let (track, sample) = encoded.map_err(video)?;
            out.push(&track, &sample)?;
        }
        Ok(())
    }

    fn finish(mut self, out: &mut Writing) -> Result<(), Stop> {
        self.compose_all(out)?;
        self.encoder.drain();
        while !self.encoded.is_empty() {
            self.write_first(out)?;
        }
        Ok(())
    }
}

/// A picture of any content.
fn blank((width, height): (u32, u32)) -> Option<Buffer> {
    let nv12 = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;
    pixel_buffer(width as usize, height as usize, nv12)
}

/// The planes of a buffer that nothing else uses, while it is locked.
struct Planes<'a>(&'a Buffer);

impl<'a> Planes<'a> {
    fn lock(buffer: &'a Buffer) -> Option<Self> {
        // SAFETY: the buffer outlives the lock, which ends as this is dropped.
        let locked = unsafe { CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags(0)) };
        (locked == 0).then_some(Self(buffer))
    }

    /// Where plane `n` is, how long it is, and its stride.
    fn raw(&self, n: usize) -> (*mut u8, usize, usize) {
        let row = CVPixelBufferGetBytesPerRowOfPlane(self.0, n);
        let base = CVPixelBufferGetBaseAddressOfPlane(self.0, n).cast();
        (base, row * CVPixelBufferGetHeightOfPlane(self.0, n), row)
    }

    fn plane_mut(&mut self, n: usize) -> (&mut [u8], usize) {
        let (base, length, row) = self.raw(n);
        // SAFETY: a locked NV12 buffer has both planes, each this many bytes,
        // and nothing else has them while this is borrowed.
        (unsafe { std::slice::from_raw_parts_mut(base, length) }, row)
    }
}

impl Drop for Planes<'_> {
    fn drop(&mut self) {
        // SAFETY: it was locked with the same flags, and no slice of it is
        // left.
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags(0)) };
    }
}

fn card(size: (u32, u32), grey: &[u8]) -> Option<Buffer> {
    let width = size.0 as usize;
    if grey.len() != width * size.1 as usize {
        return None;
    }
    let card = blank(size)?;
    let mut planes = Planes::lock(&card)?;
    let (luma, row) = planes.plane_mut(0);
    for (row, line) in luma.chunks_exact_mut(row).zip(grey.chunks_exact(width)) {
        row[..width].copy_from_slice(line);
    }
    planes.plane_mut(1).0.fill(128);
    drop(planes);
    Some(card)
}
