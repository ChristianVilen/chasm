//! Joining a run's videos into one ordinary MP4.
//!
//! Pictures of the movie's own size are copied as they were encoded, so
//! nothing is lost and it takes about as long as copying the files. Those of
//! another size, as after the device was turned, are fitted into it and
//! encoded again. Stretches without video become a card that says so.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::mpsc;

use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_video_toolbox::{
    VTPixelTransferSession, VTSessionSetProperty, kVTPixelTransferPropertyKey_ScalingMode,
    kVTScalingMode_Letterbox,
};

use crate::picture::Picture;
use crate::playback::Decoder;
use crate::record::{Encoder, Index, PlainMovie, RecordingConfig, Sample, Track, ticks};

/// A stretch of the movie.
#[derive(Clone)]
pub enum Part {
    /// All of a file up to `until_ns`, in nanoseconds into it.
    Film { index: Arc<Index>, until_ns: u64 },
    /// A still of the movie's size: a grey level for each pixel, row by row.
    Card { grey: Arc<[u8]>, for_ns: u64 },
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
/// The file is there only once it is whole, and no other is touched. `progress` is told how much is
/// done, from 0 to 1, and says whether to go on.
pub fn export(
    path: &Path,
    size: (u32, u32),
    parts: &[Part],
    progress: &dyn Fn(f32) -> bool,
) -> Result<(), ExportError> {
    let unfinished = beside(path)?;
    let unfinished = unfinished.path();
    // What was encoded in another session has another header at times, and a
    // file has one. Then all is encoded anew.
    let mut done = write(unfinished, size, parts, progress, false);
    if matches!(done, Err(Stop::Mixed)) {
        done = write(unfinished, size, parts, progress, true);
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
    progress: &dyn Fn(f32) -> bool,
    anew: bool,
) -> Result<(), Stop> {
    let work = |part: &Part| match part {
        Part::Film { index, .. } => index.entries().len(),
        Part::Card { .. } => 1,
    };
    let all: usize = parts.iter().map(work).sum();
    let mut done = 0;
    let mut step = || match progress(done as f32 / all.max(1) as f32) {
        true => {
            done += 1;
            Ok(())
        }
        false => Err(ExportError::CalledOff),
    };
    let mut out = Writing { path, movie: None };
    let mut start = 0;
    for part in parts {
        match part {
            Part::Film { index, until_ns } => {
                let until = ticks(*until_ns);
                let within = index.entries().iter().take_while(|e| e.at < until).count();
                if within == 0 {
                    continue;
                }
                let mut file = File::open(index.path())?;
                if index.size() == size && !anew {
                    for n in 0..within {
                        step()?;
                        let entry = index.entries()[n];
                        let sample = Sample {
                            at: start + entry.at,
                            key: entry.key,
                            data: index.read(&mut file, n)?,
                        };
                        out.push(index.track(), &sample)?;
                    }
                } else {
                    let decoder = Decoder::new(index.track()).map_err(video)?;
                    let mut encoding = Encoding::new(size)?;
                    for n in 0..within {
                        step()?;
                        let (sent, made) = mpsc::channel();
                        let sent = move |picture| {
                            let _ = sent.send(picture);
                        };
                        let data = index.read(&mut file, n)?;
                        decoder.decode(&data, Some(sent)).map_err(video)?;
                        decoder.drain();
                        let picture: Picture = made.recv().map_err(|_| video(0))?.map_err(video)?;
                        let fitted = encoding.fit(&picture)?;
                        let at = start + index.entries()[n].at;
                        encoding.encode(&fitted, at, &mut out)?;
                    }
                    encoding.finish(&mut out)?;
                }
                start += until;
            }
            Part::Card { grey, for_ns } => {
                step()?;
                let mut encoding = Encoding::new(size)?;
                let card = card(size, grey).ok_or(video(0))?;
                encoding.encode(&card, start, &mut out)?;
                encoding.finish(&mut out)?;
                start += ticks(*for_ns).max(1);
            }
        }
    }
    let movie = out.movie.ok_or(ExportError::Empty)?;
    Ok(movie.finish(start)?)
}

type Buffer = CFRetained<CVPixelBuffer>;
type Encoded = Result<(Arc<Track>, bool, Vec<u8>), i32>;

/// Encodes a part's pictures, the first as a key frame.
struct Encoding {
    size: (u32, u32),
    encoder: Encoder,
    fits: Option<CFRetained<VTPixelTransferSession>>,
    encoded: (mpsc::Sender<Encoded>, mpsc::Receiver<Encoded>),
    /// When those not yet written appear.
    waiting: std::collections::VecDeque<u64>,
}

impl Encoding {
    fn new(size: (u32, u32)) -> Result<Self, ExportError> {
        Ok(Self {
            size,
            encoder: Encoder::new(size.0, size.1, RecordingConfig::DEFAULT_QUALITY)
                .map_err(video)?,
            fits: None,
            encoded: mpsc::channel(),
            waiting: Default::default(),
        })
    }

    /// The picture as large as it fits in the movie, on black.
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
        let fitted = blank(self.size).ok_or(video(0))?;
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
                let encoded = encoded.map(|(track, p)| (track, p.key, p.data));
                let _ = sent.send(encoded);
            })
            .map_err(video)?;
        self.waiting.push_back(at);
        // Bounds what is in memory.
        while self.waiting.len() > 8 {
            self.write_one(out)?;
        }
        Ok(())
    }

    fn write_one(&mut self, out: &mut Writing) -> Result<(), Stop> {
        let encoded = self.encoded.1.recv().map_err(|_| video(0))?;
        let (track, key, data) = encoded.map_err(video)?;
        let at = self.waiting.pop_front().ok_or(video(0))?;
        out.push(&track, &Sample { at, key, data })
    }

    fn finish(mut self, out: &mut Writing) -> Result<(), Stop> {
        self.encoder.drain();
        while !self.waiting.is_empty() {
            self.write_one(out)?;
        }
        Ok(())
    }
}

/// A pixel buffer of any content.
fn blank((width, height): (u32, u32)) -> Option<Buffer> {
    let surface = CFDictionary::<CFString, CFType>::empty();
    let mut out = std::ptr::null_mut();
    // SAFETY: a dictionary of CoreVideo's key to the type it takes; a valid
    // out pointer that holds a reference after a success.
    unsafe {
        let how = CFDictionary::<CFString, CFType>::from_slices(
            &[kCVPixelBufferIOSurfacePropertiesKey],
            &[surface.as_ref()],
        );
        CVPixelBufferCreate(
            None,
            width as usize,
            height as usize,
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            Some(how.as_opaque()),
            NonNull::from(&mut out),
        );
        NonNull::new(out).map(|b| CFRetained::from_raw(b))
    }
}

fn card(size: (u32, u32), grey: &[u8]) -> Option<Buffer> {
    let (width, height) = (size.0 as usize, size.1 as usize);
    if grey.len() != width * height {
        return None;
    }
    let card = blank(size)?;
    let flags = CVPixelBufferLockFlags(0);
    // SAFETY: the planes are written only while locked and within their
    // rows, of which the second has half as many of the same width.
    unsafe {
        if CVPixelBufferLockBaseAddress(&card, flags) != 0 {
            return None;
        }
        let plane = |n| {
            let base = CVPixelBufferGetBaseAddressOfPlane(&card, n).cast::<u8>();
            (base, CVPixelBufferGetBytesPerRowOfPlane(&card, n))
        };
        let (luma, row) = plane(0);
        for (y, line) in grey.chunks_exact(width).enumerate() {
            std::ptr::copy_nonoverlapping(line.as_ptr(), luma.add(y * row), width);
        }
        let (chroma, row) = plane(1);
        for y in 0..height / 2 {
            std::ptr::write_bytes(chroma.add(y * row), 128, width);
        }
        CVPixelBufferUnlockBaseAddress(&card, flags);
    }
    Some(card)
}
