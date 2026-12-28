//! Pictures from the capture to files.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchRetained, DispatchTime};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;

use super::encoder::{Encoded, Encoder, Pace};
use super::reel::{RecordingConfig, RecordingEvent, Reel, StopReason, Stream};
use crate::clock::now_ns;
use crate::geometry::Geometry;

/// How long an encoded picture may wait to be written. It bounds what a
/// killed process loses.
const FLUSH_EVERY: Duration = Duration::from_secs(1);

type Sink = Box<dyn Fn(RecordingEvent) + Send>;

struct Files {
    reel: Reel,
    /// A flush is on its way.
    flushing: bool,
    sink: Sink,
}

/// The encoder and what it is given.
struct Encoding {
    current: Option<(Arc<Stream>, Encoder)>,
    streams: u64,
    /// The time of the last picture, or of the recording's start: the first
    /// picture may have been on the screen for long.
    last_ns: u64,
}

struct Shot {
    picture: CFRetained<CVPixelBuffer>,
    geometry: Geometry,
    captured_ns: u64,
}

// SAFETY: a pixel buffer may be used and released on any thread.
unsafe impl Send for Shot {}

/// A recording in progress. Dropping it ends the recording and waits for its
/// last file.
pub struct Recorder {
    files: Arc<Mutex<Files>>,
    encoding: Arc<Mutex<Encoding>>,
    /// Encodes in order, apart from the capture's queue: starting an encoder,
    /// waiting for the last one and handing over a picture can all take as
    /// long as several pictures, and must delay no viewer. The pictures
    /// waiting here are bounded by the surfaces they are drawn into.
    encodes: DispatchRetained<DispatchQueue>,
    /// Writes in order, apart from the encoder's threads.
    writes: DispatchRetained<DispatchQueue>,
}

impl Recorder {
    pub fn new(config: RecordingConfig, sink: impl Fn(RecordingEvent) + Send + 'static) -> Self {
        let files = Files {
            reel: Reel::new(config),
            flushing: false,
            sink: Box::new(sink),
        };
        let encoding = Encoding {
            current: None,
            streams: 0,
            last_ns: now_ns(),
        };
        Self {
            files: Arc::new(Mutex::new(files)),
            encoding: Arc::new(Mutex::new(encoding)),
            encodes: DispatchQueue::new("chasm.device-capture.encoder", None),
            writes: DispatchQueue::new("chasm.device-capture.files", None),
        }
    }

    /// Whether the recording has ended on its own.
    pub fn stopped(&self) -> bool {
        with(&self.files, |files| files.reel.stopped())
    }

    /// Records a picture. One of another geometry starts another file.
    pub fn add(&self, picture: CFRetained<CVPixelBuffer>, geometry: Geometry, captured_ns: u64) {
        let shot = Shot {
            picture,
            geometry,
            captured_ns,
        };
        let (files, encoding) = (self.files.clone(), self.encoding.clone());
        let writes = self.writes.clone();
        self.encodes.exec_async(move || {
            let shot = shot;
            if with(&files, |files| files.reel.stopped()) {
                return;
            }
            let mut encoding = encoding.lock().unwrap_or_else(PoisonError::into_inner);
            if let Err(status) = encoding.encode(&shot, &files, &writes) {
                encoding.current = None;
                with(&files, |files| {
                    files.reel.stop(StopReason::Encoder(status), now_ns());
                });
            }
        });
    }

    /// Lets pictures captured up to `until_ns` be written, if the recording
    /// is reviewed.
    pub fn clear(&self, until_ns: u64) {
        let (files, writes) = (self.files.clone(), self.writes.clone());
        self.writes.exec_async(move || {
            with(&files, |files| files.reel.clear(until_ns));
            flush_soon(&files, &writes);
        });
    }

    fn end(&self) {
        // After every picture added before.
        self.encodes.exec_sync(|| {
            let mut encoding = self.encoding.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((_, encoder)) = encoding.current.take() {
                encoder.drain();
            }
        });
        // Everything drained is queued before this.
        self.writes.exec_sync(|| {
            with(&self.files, |files| {
                files.reel.stop(StopReason::Requested, now_ns())
            });
        });
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.end();
    }
}

impl Encoding {
    fn encode(
        &mut self,
        shot: &Shot,
        files: &Arc<Mutex<Files>>,
        writes: &DispatchRetained<DispatchQueue>,
    ) -> Result<(), i32> {
        let geometry = shot.geometry;
        let (width, height) = (geometry.width, geometry.height);
        // The encoder takes only pictures that are later than the last.
        let captured_ns = shot.captured_ns.max(self.last_ns + 1);
        self.last_ns = captured_ns;
        let same = |stream: &Stream| stream.geometry == geometry;
        let (stream, encoder) = match &mut self.current {
            Some((stream, encoder)) if same(stream) => (stream, encoder),
            slot => {
                if let Some((_, last)) = slot.take() {
                    last.drain();
                }
                self.streams += 1;
                let stream = Arc::new(Stream {
                    id: self.streams,
                    geometry,
                });
                let even = (width.next_multiple_of(2), height.next_multiple_of(2));
                let encoder =
                    Encoder::new(even.0, even.1, RecordingConfig::DEFAULT_QUALITY, Pace::Live)?;
                let (stream, encoder) = slot.insert((stream, encoder));
                (stream, encoder)
            }
        };
        let (files, writes, stream) = (files.clone(), writes.clone(), stream.clone());
        encoder.encode(&shot.picture, captured_ns, move |encoded| {
            let (files, stream, inner) = (files.clone(), stream.clone(), writes.clone());
            writes.exec_async(move || write(&files, &inner, &stream, encoded));
        })
    }
}

fn write(files: &Arc<Mutex<Files>>, queue: &DispatchQueue, stream: &Arc<Stream>, encoded: Encoded) {
    with(files, |files| match encoded {
        Ok((track, picture)) => files.reel.push(stream, &track, picture),
        Err(status) => files.reel.stop(StopReason::Encoder(status), now_ns()),
    });
    flush_soon(files, queue);
}

fn flush_soon(files: &Arc<Mutex<Files>>, queue: &DispatchQueue) {
    let flush = with(files, |files| {
        !files.reel.stopped() && !std::mem::replace(&mut files.flushing, true)
    });
    if !flush {
        return;
    }
    let files = files.clone();
    let when = DispatchTime::try_from(FLUSH_EVERY).unwrap_or(DispatchTime::NOW);
    // Only a time too far ahead to represent is refused.
    let _ = queue.after(when, move || {
        with(&files, |files| {
            files.flushing = false;
            files.reel.flush();
        });
    });
}

/// Runs `change` on the files, then reports what came of it.
fn with<T>(files: &Mutex<Files>, change: impl FnOnce(&mut Files) -> T) -> T {
    let mut files = files.lock().unwrap_or_else(PoisonError::into_inner);
    let result = change(&mut files);
    for event in files.reel.take_events() {
        (files.sink)(event);
    }
    result
}
