//! A recording: the series of files one screen's pictures go into.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;

use super::movie::{FileClock, Movie, Picture};
use super::mp4::{TIMESCALE, Track};
use crate::geometry::Geometry;

/// The longest pause within a file. A file can hold 13 hours; past this a
/// new one starts at the next picture, which costs one key frame.
const MAX_PAUSE_NS: u64 = 3600 * 1_000_000_000;
const _: () = assert!(MAX_PAUSE_NS / 1_000_000_000 * (TIMESCALE as u64) < u32::MAX as u64);

/// Where a recording goes and how much of it there may be.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordingConfig {
    /// An existing directory. Files are named `screen-<start>.mp4` after the
    /// capture time of their first picture, so names sort by time.
    pub directory: PathBuf,
    /// A file past this many bytes ends at the next key frame. The owner of
    /// the directory can delete finished files, so this is the grain in which
    /// old video can go.
    pub max_file_bytes: u64,
    /// Pictures are kept in memory until they are
    /// [cleared](crate::Capture::clear_recording), and those that aren't
    /// when the recording ends are never written.
    pub reviewed: bool,
}

impl RecordingConfig {
    /// The lowest at which 9 to 15 pt text, black or coloured, is clean on a
    /// still iPhone screen. At 0.3 it is readable with smudges around it, and
    /// constant scrolling takes about a fifth less space.
    /// The encoder's constant quality, 0 to 1.
    pub const DEFAULT_QUALITY: f32 = 0.4;

    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            max_file_bytes: 64 << 20,
            reviewed: false,
        }
    }
}

/// What became of a recording's files, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordingEvent {
    /// The file exists and is playable up to its last fragment at any time,
    /// also if this process dies.
    FileStarted {
        path: PathBuf,
        clock: FileClock,
        /// Of all its pictures.
        geometry: Geometry,
    },
    /// Nothing more is written to the file. Its last picture stays until
    /// `end_ns` on the capture clock.
    FileFinished { path: PathBuf, end_ns: u64 },
    /// The recording is over; no event follows.
    Stopped(StopReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    Requested,
    /// A file couldn't be written.
    Io(String),
    /// VideoToolbox failed with this status.
    Encoder(i32),
}

/// Pictures of one encoder session, whose geometry and format don't change.
pub struct Stream {
    pub id: u64,
    pub geometry: Geometry,
}

pub struct Reel {
    config: RecordingConfig,
    /// Pictures up to this time may be written.
    cleared_ns: u64,
    /// Later ones, in order.
    held: VecDeque<(Arc<Stream>, Arc<Track>, Picture)>,
    movie: Option<(u64, Movie)>,
    stopped: bool,
    events: Vec<RecordingEvent>,
}

impl Reel {
    pub fn new(config: RecordingConfig) -> Self {
        Self {
            cleared_ns: if config.reviewed { 0 } else { u64::MAX },
            held: VecDeque::new(),
            config,
            movie: None,
            stopped: false,
            events: Vec::new(),
        }
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    pub fn take_events(&mut self) -> Vec<RecordingEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn push(&mut self, stream: &Arc<Stream>, track: &Arc<Track>, picture: Picture) {
        if self.stopped {
            return;
        }
        if picture.captured_ns > self.cleared_ns {
            let held = (stream.clone(), track.clone(), picture);
            return self.held.push_back(held);
        }
        if let Err(error) = self.try_push(stream, track, picture) {
            self.fail(&error);
        }
    }

    /// Lets pictures captured up to `until_ns` be written.
    pub fn clear(&mut self, until_ns: u64) {
        self.cleared_ns = self.cleared_ns.max(until_ns);
        while let Some((_, _, picture)) = self.held.front()
            && picture.captured_ns <= self.cleared_ns
            && let Some((stream, track, picture)) = self.held.pop_front()
        {
            self.push(&stream, &track, picture);
        }
    }

    /// Writes what is pending.
    pub fn flush(&mut self) {
        if let Some((_, movie)) = &mut self.movie
            && let Err(error) = movie.flush()
        {
            self.fail(&error);
        }
    }

    /// Ends the last file at `end_ns`, or where the first picture that wasn't
    /// cleared took the place of its last.
    pub fn stop(&mut self, reason: StopReason, end_ns: u64) {
        if self.stopped {
            return;
        }
        let held = self.held.front().map(|(_, _, picture)| picture.captured_ns);
        self.held.clear();
        if let Err(error) = self.finish_file(held.map_or(end_ns, |held| held.min(end_ns))) {
            self.fail(&error);
            return;
        }
        self.stopped = true;
        self.events.push(RecordingEvent::Stopped(reason));
    }

    fn fail(&mut self, error: &std::io::Error) {
        self.movie = None;
        self.held.clear();
        self.stopped = true;
        self.events
            .push(RecordingEvent::Stopped(StopReason::Io(error.to_string())));
    }

    fn try_push(
        &mut self,
        stream: &Stream,
        track: &Arc<Track>,
        picture: Picture,
    ) -> std::io::Result<()> {
        let at = picture.captured_ns;
        let ends = self.movie.as_ref().is_some_and(|(id, movie)| {
            let full = movie.bytes() >= self.config.max_file_bytes;
            let paused = at.saturating_sub(movie.last_ns()) > MAX_PAUSE_NS;
            *id != stream.id || (picture.key && (full || paused))
        });
        if ends {
            self.finish_file(at)?;
        }
        // Only a key frame can be the first of a file.
        if self.movie.is_none() && !picture.key {
            return Ok(());
        }
        if let Some((_, movie)) = &mut self.movie {
            movie.push(picture);
            return Ok(());
        }
        let path = self.config.directory.join(format!("screen-{at:020}.mp4"));
        let mut movie = Movie::create(&path, track, at)?;
        self.events.push(RecordingEvent::FileStarted {
            path,
            clock: movie.clock(),
            geometry: stream.geometry,
        });
        movie.push(picture);
        self.movie = Some((stream.id, movie));
        Ok(())
    }

    fn finish_file(&mut self, end_ns: u64) -> std::io::Result<()> {
        let Some((_, movie)) = self.movie.take() else {
            return Ok(());
        };
        let path = movie.path().to_owned();
        movie.finish(end_ns)?;
        self.events
            .push(RecordingEvent::FileFinished { path, end_ns });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Orientation;

    const SECOND: u64 = 1_000_000_000;

    struct Rig {
        dir: tempfile::TempDir,
        reel: Reel,
        track: Arc<Track>,
    }

    impl Rig {
        fn new(max_file_bytes: u64) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let reel = Reel::new(RecordingConfig {
                max_file_bytes,
                ..RecordingConfig::new(dir.path().to_owned())
            });
            let track = Arc::new(Track {
                width: 10,
                height: 20,
                hvcc: vec![1],
            });
            Self { dir, reel, track }
        }

        fn push(&mut self, stream: u64, captured_ns: u64, key: bool, len: usize) {
            let stream = Arc::new(Stream {
                id: stream,
                geometry: Geometry {
                    screen: 1,
                    width: 10,
                    height: 20,
                    orientation: Orientation::Portrait,
                },
            });
            let picture = Picture {
                captured_ns,
                key,
                data: vec![0; len],
            };
            self.reel.push(&stream, &self.track, picture);
        }

        fn files(&self) -> Vec<PathBuf> {
            let mut files: Vec<PathBuf> = std::fs::read_dir(self.dir.path())
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            files.sort();
            files
        }

        fn started(&mut self) -> usize {
            self.reel
                .take_events()
                .iter()
                .filter(|e| matches!(e, RecordingEvent::FileStarted { .. }))
                .count()
        }
    }

    #[test]
    fn a_new_stream_starts_a_file_where_the_last_one_ends() {
        let mut rig = Rig::new(1 << 20);
        rig.push(1, SECOND, true, 10);
        rig.push(1, 2 * SECOND, false, 10);
        // A late picture of the new session that can't be decoded alone.
        rig.push(2, 3 * SECOND, false, 10);
        rig.push(2, 4 * SECOND, true, 10);
        rig.reel.stop(StopReason::Requested, 5 * SECOND);
        let events = rig.reel.take_events();
        let times: Vec<u64> = events
            .iter()
            .filter_map(|e| match e {
                RecordingEvent::FileStarted { clock, .. } => Some(clock.start_ns),
                RecordingEvent::FileFinished { end_ns, .. } => Some(*end_ns),
                RecordingEvent::Stopped(_) => None,
            })
            .collect();
        assert_eq!(times, [1, 3, 4, 5].map(|n| n * SECOND));
        assert_eq!(
            events.last(),
            Some(&RecordingEvent::Stopped(StopReason::Requested))
        );
        assert_eq!(rig.files().len(), 2);
    }

    #[test]
    fn pictures_that_were_not_cleared_are_never_written() {
        let mut rig = Rig::new(1 << 20);
        rig.reel = Reel::new(RecordingConfig {
            reviewed: true,
            ..rig.reel.config.clone()
        });
        rig.push(1, SECOND, true, 10);
        assert!(rig.files().is_empty());
        rig.reel.clear(2 * SECOND);
        assert_eq!(rig.started(), 1);
        // Encoded late, but captured before the time that was cleared.
        rig.push(1, 2 * SECOND, false, 10);
        rig.push(1, 3 * SECOND, false, 5000);
        rig.reel.stop(StopReason::Requested, 4 * SECOND);
        let events = rig.reel.take_events();
        let RecordingEvent::FileFinished { end_ns, .. } = events[0] else {
            panic!("{events:?}");
        };
        assert_eq!(end_ns, 3 * SECOND);
        let [file] = &rig.files()[..] else {
            panic!("{:?}", rig.files());
        };
        assert!(std::fs::metadata(file).unwrap().len() < 5000);
    }

    #[test]
    fn a_full_file_ends_at_a_key_frame() {
        let mut rig = Rig::new(1000);
        rig.push(1, SECOND, true, 1500);
        rig.push(1, 2 * SECOND, false, 10);
        assert_eq!(rig.started(), 1);
        rig.push(1, 3 * SECOND, true, 10);
        assert_eq!(rig.started(), 1);
        assert_eq!(rig.files().len(), 2);
    }

    #[test]
    fn a_very_long_pause_starts_a_file() {
        let mut rig = Rig::new(1 << 20);
        rig.push(1, SECOND, true, 10);
        rig.push(1, SECOND + MAX_PAUSE_NS, true, 10);
        assert_eq!(rig.started(), 1);
        rig.push(1, 2 * SECOND + 2 * MAX_PAUSE_NS, true, 10);
        assert_eq!(rig.started(), 1);
    }

    #[test]
    fn a_missing_directory_stops_the_recording() {
        let mut rig = Rig::new(1000);
        std::fs::remove_dir(rig.dir.path()).unwrap();
        rig.push(1, SECOND, true, 10);
        assert!(rig.reel.stopped());
        assert!(matches!(
            rig.reel.take_events()[..],
            [RecordingEvent::Stopped(StopReason::Io(_))]
        ));
    }
}
