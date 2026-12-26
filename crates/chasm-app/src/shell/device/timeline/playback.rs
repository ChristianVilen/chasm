//! The picture of a past moment.

use async_channel::Sender;
use gpui::{Bounds, Pixels, SharedString, Window};

use super::story::Film;

/// Decodes what is looked at, and holds nothing while nothing is.
pub(super) struct Playback {
    /// Told, at most once until heard, that there is a new picture.
    changed: Sender<()>,
    #[cfg(target_os = "macos")]
    player: Option<chasm_device_capture::Player>,
    #[cfg(target_os = "macos")]
    shown: Option<chasm_device_capture::Past>,
    /// The file and the picture in it that was asked for last.
    asked: Option<(std::path::PathBuf, usize)>,
    /// Why there is no picture.
    pub failed: Option<SharedString>,
}

impl Playback {
    pub fn new(changed: Sender<()>) -> Self {
        Self {
            changed,
            #[cfg(target_os = "macos")]
            player: None,
            #[cfg(target_os = "macos")]
            shown: None,
            asked: None,
            failed: None,
        }
    }

    /// Shows picture `number` of `film`, once it is decoded. Until then the
    /// last one stays if it is of the same film: between two films may be
    /// what wasn't to be recorded.
    pub fn show(&mut self, film: &Film, number: usize) {
        let path = film.index.path();
        if (self.asked.as_ref()).is_some_and(|(p, n)| p == path && *n == number) {
            return;
        }
        self.asked = Some((path.to_owned(), number));
        self.failed = None;
        #[cfg(target_os = "macos")]
        {
            self.shown.take_if(|past| past.index.path() != path);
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
        #[cfg(target_os = "macos")]
        {
            self.shown = None;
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
            Some(Ok(past)) => {
                let wanted = (self.asked.as_ref()).is_some_and(|(p, _)| p == past.index.path());
                if wanted {
                    self.shown = Some(past);
                }
            }
            Some(Err(why)) => {
                self.shown = None;
                self.failed = Some(why.into());
            }
            None => {}
        }
    }

    #[cfg(test)]
    pub fn is_asked(&self) -> bool {
        self.asked.is_some()
    }

    /// The size of the picture shown, in its own pixels.
    pub fn size(&self) -> Option<(u32, u32)> {
        #[cfg(target_os = "macos")]
        return self.shown.as_ref().map(|s| (s.width, s.height));
        #[cfg(not(target_os = "macos"))]
        None
    }

    /// The picture asked for, once it is there.
    #[cfg(target_os = "macos")]
    pub fn still(&self) -> Option<chasm_device_capture::Past> {
        let asked = self.asked.as_ref()?.1;
        self.shown.clone().filter(|s| s.number == asked)
    }

    /// Paints the picture over `bounds`.
    pub fn painter(&self) -> impl FnOnce(Bounds<Pixels>, &mut Window) + 'static {
        #[cfg(target_os = "macos")]
        let picture = self.shown.as_ref().map(|s| s.picture.buffer().clone());
        move |bounds, window| {
            #[cfg(target_os = "macos")]
            if let Some(picture) = picture {
                window.paint_surface(bounds, picture);
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (bounds, window);
        }
    }
}
