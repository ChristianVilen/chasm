//! The run's videos and screenshots, within their size.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use chasm_device_protocol::Availability;
use chasm_device_protocol::journal::MediaEntry;
use chasm_run::session_dir;

use crate::clock::lock;

pub(crate) struct MediaStore {
    dir: PathBuf,
    max_bytes: u64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Videos being written, which are never deleted.
    open: HashSet<String>,
    next_shot: u64,
}

impl MediaStore {
    /// `instance` keeps the names apart from those of earlier shims.
    pub fn new(dir: PathBuf, max_bytes: u64, instance: u32) -> io::Result<Self> {
        chasm_core::os::private_dir().recursive(true).create(&dir)?;
        Ok(Self {
            dir,
            max_bytes,
            state: Mutex::new(State {
                next_shot: u64::from(instance) << 32,
                ..State::default()
            }),
        })
    }

    pub fn note(&self, entry: &MediaEntry) {
        match entry {
            MediaEntry::VideoStarted { file, .. } => {
                lock(&self.state).open.insert(file.clone());
            }
            MediaEntry::VideoEnded { file } => {
                lock(&self.state).open.remove(file);
            }
            // One that failed ends without a word of its own, and there is
            // no other at the time.
            MediaEntry::Video(Availability::Unavailable { .. }) => {
                lock(&self.state).open.clear();
            }
            MediaEntry::Video(Availability::Available)
            | MediaEntry::Screenshot { .. }
            | MediaEntry::VideoGap { .. } => {}
        }
    }

    /// Whether a video is being written.
    pub fn is_recording(&self) -> bool {
        !lock(&self.state).open.is_empty()
    }

    /// Saves a picture and returns its file's name.
    pub fn add_screenshot(&self, png: &[u8]) -> io::Result<String> {
        let name = {
            let mut state = lock(&self.state);
            state.next_shot += 1;
            format!("shot-{:016x}.png", state.next_shot)
        };
        session_dir::write_ephemeral(&self.dir, &name, png)?;
        self.make_room()?;
        Ok(name)
    }

    /// Deletes the oldest files while there is more than the cap.
    pub fn make_room(&self) -> io::Result<()> {
        let state = lock(&self.state);
        let mut files = Vec::new();
        let mut total = 0;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            total += meta.len();
            let name = entry.file_name();
            if !name.to_str().is_some_and(|n| state.open.contains(n)) {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                files.push((modified, name, meta.len()));
            }
        }
        // The latest stays, so that a picture just taken can be looked at.
        files.sort_unstable();
        files.pop();
        for (_, name, len) in files {
            if total <= self.max_bytes {
                break;
            }
            fs::remove_file(self.dir.join(name))?;
            total -= len;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_oldest_finished_files_go_first() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MediaStore::new(tmp.path().join("media"), 250, 1).unwrap();
        let started = |file: &str| MediaEntry::VideoStarted {
            file: file.to_owned(),
            screen: 0,
            t0: 0,
            width: 1,
            height: 1,
            orientation: Default::default(),
        };
        for (age, name) in ["a.mp4", "b.mp4", "c.mp4", "d.mp4"].iter().enumerate() {
            store.note(&started(name));
            let path = store.dir.join(name);
            fs::write(&path, [0; 100]).unwrap();
            let file = File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(age as u64))
                .unwrap();
        }
        for name in ["b.mp4", "c.mp4", "d.mp4"] {
            store.note(&MediaEntry::VideoEnded { file: name.into() });
        }
        store.make_room().unwrap();
        let left = |name: &str| store.dir.join(name).exists();
        assert!(left("a.mp4"), "it is still being written");
        assert!(!left("b.mp4") && !left("c.mp4"));
        assert!(left("d.mp4"));
    }

    #[test]
    fn a_video_that_failed_isnt_being_written() {
        let tmp = tempfile::tempdir().unwrap();
        let store = MediaStore::new(tmp.path().join("media"), 250, 1).unwrap();
        store.note(&MediaEntry::VideoStarted {
            file: "a.mp4".into(),
            screen: 0,
            t0: 0,
            width: 1,
            height: 1,
            orientation: Default::default(),
        });
        assert!(store.is_recording());
        store.note(&MediaEntry::Video(Availability::Unavailable {
            why: "the disk is full".into(),
        }));
        assert!(!store.is_recording());
        for name in ["a.mp4", "b.mp4", "c.mp4"] {
            fs::write(store.dir.join(name), [0; 100]).unwrap();
        }
        store.make_room().unwrap();
        let left = fs::read_dir(&store.dir).unwrap().count();
        assert_eq!(left, 2, "it can be deleted like any other");
    }
}
