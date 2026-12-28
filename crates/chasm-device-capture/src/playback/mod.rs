//! Showing any picture of a recording.
//!
//! A [`Player`] decodes on a thread of its own what was asked for last. A
//! picture is made from the key frame before it, up to four seconds back, so
//! one far from where the player is takes a while; the key frame is given
//! meanwhile, as [`Past::exact`] tells. Pictures around the last one asked
//! for are kept, which makes steps back as quick as steps ahead.

mod decoder;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::fs::File;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use crate::picture::Picture;
use crate::record::Index;
pub(crate) use decoder::Decoder;

/// What the kept pictures may take together.
const MAX_KEPT: usize = 96 << 20;
/// Pictures handed to the decoder before looking whether another is wanted.
const BATCH: usize = 8;
/// So near its goal the player goes on although another is wanted: else
/// quick scrubbing would show key frames only.
const NEARLY: usize = 24;

/// A picture of a recording.
#[derive(Clone)]
pub struct Past {
    /// The recording it is of.
    pub index: Arc<Index>,
    /// One luma sample to a pixel.
    pub picture: Picture,
    pub width: u32,
    pub height: u32,
    /// Its number in its file.
    pub number: usize,
    /// It is the one asked for, and not one that stands in for it.
    pub exact: bool,
}

impl Past {
    /// Its pixels as sRGB, three bytes each, row by row.
    pub fn rgb(&self) -> Option<Vec<u8>> {
        self.picture.rgb([0, 0, self.width, self.height], 1)
    }

    /// Its pixels as [`Self::rgb`] gives them, where it is made `width` by
    /// `height`.
    pub fn rgb_scaled(&self, width: u32, height: u32) -> Option<Vec<u8>> {
        (self.picture).rgb_scaled([self.width, self.height], [width, height])
    }
}

/// Which picture.
#[derive(Clone)]
struct Wanted {
    index: Arc<Index>,
    number: usize,
}

#[derive(Default)]
struct Desk {
    /// Not yet taken up.
    wanted: Option<Wanted>,
    shown: Option<Result<Past, String>>,
    /// Let go of the decoder and all pictures.
    rest: bool,
    closed: bool,
}

struct Shared {
    desk: Mutex<Desk>,
    changed: Condvar,
}

impl Shared {
    fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether what is being made isn't wanted anymore.
    fn is_called_off(&self) -> bool {
        let desk = self.desk();
        desk.closed || desk.rest || desk.wanted.is_some()
    }
}

/// Shows pictures of recordings, one after another.
pub struct Player(Arc<Shared>);

impl Player {
    /// `changed` is called from the player's thread when there is something
    /// to [`Self::take`].
    pub fn new(changed: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            desk: Mutex::default(),
            changed: Condvar::new(),
        });
        let mut work = Work {
            shared: shared.clone(),
            changed: Box::new(changed),
            open: None,
            kept: Arc::default(),
        };
        thread::Builder::new()
            .name("device-playback".into())
            .spawn(move || work.run())
            .expect("a thread");
        Self(shared)
    }

    /// Asks for picture `number` of a file, in place of what was asked for
    /// before.
    pub fn show(&self, index: &Arc<Index>, number: usize) {
        let mut desk = self.0.desk();
        desk.rest = false;
        desk.wanted = Some(Wanted {
            index: index.clone(),
            number,
        });
        drop(desk);
        self.0.changed.notify_all();
    }

    /// The newest picture, once, or why it can't be had.
    pub fn take(&self) -> Option<Result<Past, String>> {
        self.0.desk().shown.take()
    }

    /// Lets go of the decoder and of every picture, until the next
    /// [`Self::show`].
    pub fn rest(&self) {
        let mut desk = self.0.desk();
        desk.rest = true;
        desk.wanted = None;
        desk.shown = None;
        drop(desk);
        self.0.changed.notify_all();
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.0.desk().closed = true;
        self.0.changed.notify_all();
    }
}

struct Open {
    index: Arc<Index>,
    file: File,
    decoder: Decoder,
    /// The next picture the decoder can take.
    next: usize,
}

type Kept = Arc<Mutex<VecDeque<(usize, Picture)>>>;

struct Work {
    shared: Arc<Shared>,
    changed: Box<dyn Fn() + Send>,
    open: Option<Open>,
    /// Pictures of the open file, by number.
    kept: Kept,
}

impl Work {
    fn run(&mut self) {
        loop {
            let wanted = {
                let mut desk = self.shared.desk();
                loop {
                    if desk.closed {
                        return;
                    }
                    if std::mem::take(&mut desk.rest) {
                        self.open = None;
                        lock(&self.kept).clear();
                    }
                    if let Some(wanted) = desk.wanted.take() {
                        break wanted;
                    }
                    desk = (self.shared.changed.wait(desk)).unwrap_or_else(PoisonError::into_inner);
                }
            };
            if let Err(why) = self.make(&wanted) {
                // The decoder may have lost its place.
                self.open = None;
                self.give(Err(why));
            }
        }
    }

    fn give(&self, what: Result<Past, String>) {
        let mut desk = self.shared.desk();
        if desk.closed || desk.rest {
            return;
        }
        desk.shown = Some(what);
        drop(desk);
        (self.changed)();
    }

    fn give_kept(&self, wanted: &Wanted, number: usize) -> bool {
        let kept = lock(&self.kept);
        let Some((_, picture)) = kept.iter().find(|(n, _)| *n == number) else {
            return false;
        };
        let picture = picture.clone();
        drop(kept);
        let (width, height) = wanted.index.size();
        self.give(Ok(Past {
            index: wanted.index.clone(),
            picture,
            width,
            height,
            number,
            exact: number == wanted.number,
        }));
        true
    }

    /// Makes the picture wanted, unless another is before it is there.
    fn make(&mut self, wanted: &Wanted) -> Result<(), String> {
        let Wanted { index, number } = wanted;
        if *number >= index.entries().len() {
            return Err("there is no such picture".to_owned());
        }
        let same = |open: &Open| open.index.path() == index.path();
        if !self.open.as_ref().is_some_and(same) {
            self.open = None;
            lock(&self.kept).clear();
            let file = File::open(index.path()).map_err(|e| e.to_string())?;
            self.open = Some(Open {
                index: index.clone(),
                file,
                decoder: Decoder::new(index.track()).map_err(failed)?,
                next: 0,
            });
        }
        if self.give_kept(wanted, *number) {
            return Ok(());
        }
        let Some(open) = &mut self.open else {
            return Ok(());
        };
        // It may have grown.
        open.index = index.clone();
        let key = index.key_of(*number);
        if open.next <= key || open.next > *number {
            open.next = key;
        }
        let (width, height) = index.size();
        let room = (MAX_KEPT / (width as usize * height as usize * 3 / 2).max(1)).max(4);
        // Those before it are kept for steps back.
        let keep_from = number.saturating_sub(room * 3 / 4);
        let failure = Arc::new(Mutex::new(None));
        while self.open.as_ref().is_some_and(|open| open.next <= *number) {
            let open = self.open.as_mut().expect("just looked");
            let first = open.next;
            let last = if first == key {
                key
            } else {
                (first + BATCH - 1).min(*number)
            };
            for n in first..=last {
                let data = index.read(&mut open.file, n).map_err(|e| e.to_string())?;
                let (kept, failure) = (self.kept.clone(), failure.clone());
                let done = (n == key || n >= keep_from).then_some(move |made| match made {
                    Ok(picture) => keep(&kept, n, picture, room),
                    Err(status) => *lock(&failure) = Some(status),
                });
                open.decoder.decode(&data, done).map_err(failed)?;
                open.next = n + 1;
            }
            open.decoder.drain();
            if let Some(status) = lock(&failure).take() {
                return Err(failed(status));
            }
            if last == key && key != *number {
                self.give_kept(wanted, key);
            }
            if number - last <= NEARLY {
                continue;
            }
            // What was decoded so far serves the next one too, if that is
            // further along.
            if self.shared.is_called_off() {
                return Ok(());
            }
        }
        self.give_kept(wanted, *number);
        Ok(())
    }
}

fn keep(kept: &Mutex<VecDeque<(usize, Picture)>>, number: usize, picture: Picture, room: usize) {
    let mut kept = lock(kept);
    kept.retain(|(n, _)| *n != number);
    while kept.len() >= room {
        kept.pop_front();
    }
    kept.push_back((number, picture));
}

fn failed(status: i32) -> String {
    format!("the video can't be decoded ({status})")
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
