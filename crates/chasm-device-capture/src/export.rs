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

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc;

use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_video_toolbox::{
    VTPixelTransferSession, VTSessionSetProperty, kVTPixelTransferPropertyKey_ScalingMode,
    kVTScalingMode_Letterbox,
};

use crate::gpu::pixel_buffer;
use crate::nv12::{self, Patch};
use crate::picture::Picture;
use crate::playback::Decoder;
use crate::record::{Encoder, Index, PlainMovie, RecordingConfig, Sample, TIMESCALE, Track, ticks};

/// The time between two pictures while what is drawn moves, in ticks.
const STEP: u64 = TIMESCALE as u64 / 60;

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
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("the video can't be converted ({0})")]
    Video(i32),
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
                let mut draw = drawn.as_deref_mut().map(|drawn| Drawn {
                    room: drawn.room,
                    at: &mut *drawn.at,
                });
                let copies = index.size() == size && !anew && draw.is_none();
                let path = index.path();
                let on = copied.filter(|(before, _)| *before == path);
                let on = on.map(|(_, last)| last);
                let last = stretch.write(number, size, copies, on, draw.as_mut(), &step, &mut out);
                copied = last?.map(|last| (path, last));
            }
            Part::Card { grey, .. } => {
                copied = None;
                let mut encoding = Encoding::new(size)?;
                let card = card(size, grey).ok_or(video(0))?;
                encoding.encode(&card, start, &mut out)?;
                encoding.finish(&mut out)?;
            }
        }
        start += long(part);
    }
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

impl Stretch<'_> {
    /// Writes it, after picture `on` of the same file if that was copied. The
    /// last picture copied, if the stretch ends with one.
    #[allow(clippy::too_many_arguments)]
    fn write(
        &self,
        number: usize,
        size: (u32, u32),
        copies: bool,
        on: Option<usize>,
        mut drawn: Option<&mut Drawn<'_>>,
        step: &dyn Fn(u64) -> Result<(), ExportError>,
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
        let mut file = File::open(self.index.path())?;
        if first < copied && !goes_on {
            let decoder = Decoder::new(self.index.track()).map_err(video)?;
            let room = drawn.as_ref().map_or(0, |drawn| drawn.room);
            let mut encoding = Encoding::new(size)?;
            encoding.room = room;
            for n in self.index.key_of(first)..copied {
                step(self.start + if n < first { 0 } else { appears(n) })?;
                let data = self.index.read(&mut file, n)?;
                if n < first {
                    let none = None::<fn(Result<Picture, i32>)>;
                    decoder.decode(&data, none).map_err(video)?;
                    continue;
                }
                let (sent, made) = mpsc::channel();
                let sent = move |picture| {
                    let _ = sent.send(picture);
                };
                decoder.decode(&data, Some(sent)).map_err(video)?;
                decoder.drain();
                let picture: Picture = made.recv().map_err(|_| video(0))?.map_err(video)?;
                let fitted = encoding.fit(&picture)?;
                let Some(drawn) = &mut drawn else {
                    encoding.encode(&fitted, self.start + appears(n), out)?;
                    continue;
                };
                let gone = match n + 1 < within {
                    true => appears(n + 1),
                    false => self.until - self.from,
                };
                let mut last: Option<Vec<Arc<Patch>>> = None;
                for at in (appears(n)..gone).step_by(STEP as usize) {
                    step(self.start + at)?;
                    let into = u128::from(self.from + at) * 1_000_000_000;
                    let patches = (drawn.at)(number, (into / u128::from(TIMESCALE)) as u64);
                    let same = |last: &Vec<Arc<Patch>>| {
                        last.len() == patches.len()
                            && last.iter().zip(&patches).all(|(a, b)| Arc::ptr_eq(a, b))
                    };
                    if last.as_ref().is_some_and(same) {
                        continue;
                    }
                    let whole = composed(size, &fitted, &patches).ok_or(video(0))?;
                    encoding.encode(&whole, self.start + at, out)?;
                    last = Some(patches);
                }
            }
            encoding.finish(out)?;
        }
        for (n, entry) in entries.iter().enumerate().take(within).skip(copied) {
            step(self.start + appears(n))?;
            let sample = Sample {
                at: self.start + appears(n),
                key: entry.key,
                data: self.index.read(&mut file, n)?,
            };
            out.push(self.index.track(), &sample)?;
        }
        Ok((goes_on || copied < within).then_some(within - 1))
    }
}

type Buffer = CFRetained<CVPixelBuffer>;
type Encoded = Result<(Arc<Track>, Sample), i32>;

/// Encodes a part's pictures, the first as a key frame.
struct Encoding {
    size: (u32, u32),
    /// The rows that are left free below what is fitted.
    room: u32,
    encoder: Encoder,
    fits: Option<CFRetained<VTPixelTransferSession>>,
    encoded: (mpsc::Sender<Encoded>, mpsc::Receiver<Encoded>),
    /// How many may not have been written yet.
    waiting: usize,
}

impl Encoding {
    fn new(size: (u32, u32)) -> Result<Self, ExportError> {
        Ok(Self {
            size,
            room: 0,
            encoder: Encoder::new(size.0, size.1, RecordingConfig::DEFAULT_QUALITY)
                .map_err(video)?,
            fits: None,
            encoded: mpsc::channel(),
            waiting: 0,
        })
    }

    /// The picture as large as it fits above the room, on black.
    fn fit(&mut self, picture: &Picture) -> Result<Buffer, ExportError> {
        if self.fits.is_none() {
            let mut session = std::ptr::null_mut();
            // SAFETY: a valid out pointer that holds a reference after a
            // success; the property takes one of its own values.
            unsafe {
                let status = VTPixelTransferSession::create(None, NonNull::from(&mut session));
                let session = NonNull::new(session)
                    .filter(|_| status == 0)
                    .map(|s| CFRetained::from_raw(s))
                    .ok_or(video(status))?;
                let status = VTSessionSetProperty(
                    session.as_ref(),
                    kVTPixelTransferPropertyKey_ScalingMode,
                    Some(kVTScalingMode_Letterbox.as_ref()),
                );
                if status != 0 {
                    return Err(video(status));
                }
                self.fits = Some(session);
            }
        }
        let session = self.fits.as_ref().expect("made above");
        let fitted = blank((self.size.0, self.size.1 - self.room)).ok_or(video(0))?;
        // SAFETY: two live pixel buffers.
        let status = unsafe { session.transfer_image(picture.buffer(), &fitted) };
        if status == 0 {
            Ok(fitted)
        } else {
            Err(video(status))
        }
    }

    fn encode(&mut self, picture: &Buffer, at: u64, out: &mut Writing) -> Result<(), Stop> {
        let sent = self.encoded.0.clone();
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
        self.waiting += 1;
        // Bounds what is in memory.
        match self.waiting < 8 {
            true => Ok(()),
            false => self.finish(out),
        }
    }

    /// Writes all that was encoded. A picture that the encoder left out
    /// leaves the one before it standing.
    fn finish(&mut self, out: &mut Writing) -> Result<(), Stop> {
        self.encoder.drain();
        self.waiting = 0;
        for encoded in self.encoded.1.try_iter() {
            let (track, sample) = encoded.map_err(video)?;
            out.push(&track, &sample)?;
        }
        Ok(())
    }
}

/// A picture of any content.
fn blank((width, height): (u32, u32)) -> Option<Buffer> {
    let nv12 = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;
    pixel_buffer(width as usize, height as usize, nv12)
}

/// A movie's picture: `film` at its top, black below, and the patches over it.
fn composed(size: (u32, u32), film: &Buffer, patches: &[Arc<Patch>]) -> Option<Buffer> {
    let width = size.0 as usize;
    let whole = blank(size)?;
    let from = Planes::lock(film)?;
    let mut to = Planes::lock(&whole)?;
    for (n, ground) in [(0, 0), (1, 128)] {
        let (from, from_row) = from.plane(n);
        let (to, to_row) = to.plane_mut(n);
        let films = from.len() / from_row;
        for (y, row) in to.chunks_exact_mut(to_row).enumerate() {
            match y < films {
                true => row[..width].copy_from_slice(&from[y * from_row..][..width]),
                false => row[..width].fill(ground),
            }
        }
    }
    for patch in patches {
        nv12::draw(to.both(), (width, size.1 as usize), patch);
    }
    drop(to);
    Some(whole)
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

    fn plane(&self, n: usize) -> (&[u8], usize) {
        let (base, length, row) = self.raw(n);
        // SAFETY: a locked NV12 buffer has both planes, each this many bytes.
        (unsafe { std::slice::from_raw_parts(base, length) }, row)
    }

    fn plane_mut(&mut self, n: usize) -> (&mut [u8], usize) {
        let (base, length, row) = self.raw(n);
        // SAFETY: as in `plane`, and nothing else has them while this is
        // borrowed.
        (unsafe { std::slice::from_raw_parts_mut(base, length) }, row)
    }

    fn both(&mut self) -> [(&mut [u8], usize); 2] {
        [0, 1].map(|n| {
            let (base, length, row) = self.raw(n);
            // SAFETY: as in `plane_mut`; the two don't overlap.
            (unsafe { std::slice::from_raw_parts_mut(base, length) }, row)
        })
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
