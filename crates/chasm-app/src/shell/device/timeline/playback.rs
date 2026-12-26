//! The picture of a past moment.

use std::path::Path;

use async_channel::Sender;
use gpui::{Bounds, Pixels, SharedString, Window};

use super::story::Film;
use crate::shell::device::fitting::Fitting;

#[cfg(target_os = "macos")]
pub(in crate::shell::device) use chasm_device_capture::Past;

/// Nothing decodes one here.
#[cfg(not(target_os = "macos"))]
#[derive(Clone)]
pub(in crate::shell::device) struct Past {
    pub index: std::sync::Arc<chasm_device_capture::Index>,
    pub number: usize,
    pub width: u32,
    pub height: u32,
    pub exact: bool,
}

/// Decodes what is looked at, and holds nothing while nothing is.
pub(super) struct Playback {
    /// Told, at most once until heard, that there is a new picture.
    changed: Sender<()>,
    #[cfg(target_os = "macos")]
    player: Option<chasm_device_capture::Player>,
    shown: Option<Past>,
    /// The file and the picture in it that was asked for last.
    asked: Option<(std::path::PathBuf, usize)>,
    /// One near the picture asked for will do until that is decoded.
    rough: bool,
    /// Why there is no picture.
    pub failed: Option<SharedString>,
}

impl Playback {
    pub fn new(changed: Sender<()>) -> Self {
        Self {
            changed,
            #[cfg(target_os = "macos")]
            player: None,
            shown: None,
            asked: None,
            rough: false,
            failed: None,
        }
    }

    /// Shows picture `number` of `film`, once it is decoded. Until then the
    /// last one stays or, if it may be `rough`, one from up to some seconds
    /// before it is shown, for the eye to follow a hand on the track.
    pub fn show(&mut self, film: &Film, number: usize, rough: bool) {
        self.rough = rough;
        let path = film.index.path();
        if (self.asked.as_ref()).is_some_and(|(p, n)| p == path && *n == number) {
            return;
        }
        self.asked = Some((path.to_owned(), number));
        self.failed = None;
        #[cfg(target_os = "macos")]
        {
            let changed = &self.changed;
            let player = self.player.get_or_insert_with(|| {
                let changed = changed.clone();
                chasm_device_capture::Player::new(move || {
                    let _ = changed.try_send(());
                })
            });
            player.show(&film.index, number);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = &self.changed;
    }

    /// Shows none.
    pub fn clear(&mut self) {
        self.asked = None;
        self.failed = None;
        self.shown = None;
    }

    /// Lets go of the decoder, as nobody sees the picture. It stays for when
    /// somebody does again.
    pub fn pause(&mut self) {
        self.asked = None;
        #[cfg(target_os = "macos")]
        {
            self.player = None;
        }
    }

    /// Shows none, and lets go of the decoder.
    pub fn rest(&mut self) {
        self.clear();
        #[cfg(target_os = "macos")]
        {
            self.player = None;
        }
    }

    /// Takes the newest picture there is.
    pub fn take(&mut self) {
        #[cfg(target_os = "macos")]
        match self.player.as_ref().and_then(|player| player.take()) {
            Some(Ok(past)) => self.decoded(past),
            Some(Err(why)) => {
                self.shown = None;
                self.failed = Some(why.into());
            }
            None => {}
        }
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(super) fn decoded(&mut self, past: Past) {
        let asked = (self.asked.as_ref()).is_some_and(|(p, _)| p == past.index.path());
        if asked && (past.exact || self.rough) {
            self.shown = Some(past);
        }
    }

    #[cfg(test)]
    pub fn is_asked(&self) -> bool {
        self.asked.is_some()
    }

    /// Which picture is shown: its video, and its number in that.
    pub fn shown(&self) -> Option<(&Path, usize)> {
        (self.shown.as_ref()).map(|past| (past.index.path(), past.number))
    }

    /// The video of the picture shown, or of the one asked for if there is
    /// none yet.
    pub fn path(&self) -> Option<&Path> {
        let asked = self.asked.as_ref().map(|(path, _)| path.as_path());
        self.shown().map(|(path, _)| path).or(asked)
    }

    /// The size of the picture shown, in its own pixels.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.shown.as_ref().map(|s| (s.width, s.height))
    }

    /// The picture asked for, once it is there.
    #[cfg(target_os = "macos")]
    pub fn still(&self) -> Option<Past> {
        let (path, number) = self.asked.as_ref()?;
        let there = self.shown() == Some((path, *number));
        self.shown.clone().filter(|_| there)
    }

    /// Whether the screen has to wait for what it is to show.
    pub fn is_awaited(&self) -> bool {
        self.asked.is_some() && self.shown.is_none() && self.failed.is_none()
    }

    /// The picture shown, to be kept for a while.
    pub fn keep(&self) -> Option<Past> {
        self.shown.clone()
    }

    /// Paints the picture over `bounds`.
    pub fn painter(&self) -> impl FnOnce(Bounds<Pixels>, &Fitting, &mut Window) + 'static {
        let past = self.keep();
        move |bounds, fitting, window| {
            if let Some(past) = past {
                paint(&past, bounds, fitting, window);
            }
        }
    }
}

/// Paints a past picture over `bounds`.
pub(in crate::shell::device) fn paint(
    past: &Past,
    bounds: Bounds<Pixels>,
    fitting: &Fitting,
    window: &mut Window,
) {
    #[cfg(target_os = "macos")]
    fitting.paint(
        &past.picture,
        1,
        (past.index.path(), past.number),
        bounds,
        window,
    );
    #[cfg(not(target_os = "macos"))]
    let _ = (past, bounds, fitting, window);
}
