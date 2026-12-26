//! The device's picture: the newest one the shim's frame service gave, and
//! painting it.

use async_channel::Sender;
use chasm_device_protocol::FrameService;
use gpui::{Bounds, Pixels, Window};

use super::phase::Picture;

/// A picture the device's shim gave. Its memory is the shim's, which leaves
/// it alone for as long as this is kept.
#[derive(Clone)]
struct Shown {
    width: u32,
    height: u32,
    #[cfg(target_os = "macos")]
    frame: Option<chasm_device_capture::Frame>,
}

pub(super) struct Frames {
    shown: Option<Shown>,
    /// Counts the pictures that came.
    pictures: u64,
    visible: bool,
    /// Told, at most once until heard, that there is a new picture.
    changed: Sender<()>,
    #[cfg(target_os = "macos")]
    client: Option<chasm_device_capture::FrameClient>,
    /// The source stands in for a frame service in tests.
    #[cfg(test)]
    faked: bool,
}

impl Frames {
    pub fn new(changed: Sender<()>) -> Self {
        Self {
            shown: None,
            pictures: 0,
            visible: false,
            changed,
            #[cfg(target_os = "macos")]
            client: None,
            #[cfg(test)]
            faked: false,
        }
    }

    /// Follows `service`, or none. The last picture stays.
    pub fn set_service(&mut self, service: Option<&FrameService>) {
        #[cfg(target_os = "macos")]
        match (service, &self.client) {
            (Some(service), Some(client)) => client.set_service(&service.name),
            (Some(service), None) => {
                let changed = self.changed.clone();
                self.client = Some(chasm_device_capture::FrameClient::connect(
                    &service.name,
                    self.visible,
                    move || {
                        let _ = changed.try_send(());
                    },
                ));
            }
            (None, _) => self.client = None,
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (service, &self.changed);
        #[cfg(test)]
        if service.is_none() {
            self.faked = false;
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        #[cfg(target_os = "macos")]
        if let Some(client) = &self.client {
            client.set_visible(visible);
        }
    }

    /// Takes the newest picture if there is one. The next is made only once
    /// this one is taken, so this belongs where it is drawn.
    pub fn take(&mut self) {
        #[cfg(target_os = "macos")]
        if self.visible
            && let Some(frame) = self.client.as_ref().and_then(|client| client.take())
        {
            self.pictures += 1;
            self.shown = Some(Shown {
                width: frame.width,
                height: frame.height,
                frame: Some(frame),
            });
        }
    }

    pub fn clear(&mut self) {
        self.set_service(None);
        self.shown = None;
    }

    /// The size of the picture shown, in its own pixels.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.shown.as_ref().map(|s| (s.width, s.height))
    }

    /// Whether there is anything but black in the middle, where iOS has all
    /// it shows while it starts.
    pub fn shows_something(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(shown) = &self.shown
            && let Some(frame) = &shown.frame
        {
            const ACROSS: u32 = 240;
            let across = ACROSS.min(shown.width).min(shown.height);
            let left = (shown.width - across) / 2;
            let top = (shown.height - across) / 2;
            let middle = frame.rgb([left, top, across, across]);
            // What can't be read is shown.
            return middle.is_none_or(|rgb| rgb.iter().any(|&v| v > 40));
        }
        self.shown.is_some()
    }

    pub fn picture(&self) -> Picture {
        #[cfg(test)]
        if self.faked {
            return Picture::Live;
        }
        #[cfg(target_os = "macos")]
        if let Some(client) = &self.client {
            use chasm_device_capture::{ClientState, ScreenState};
            match client.state() {
                ClientState::Refused(why) => {
                    return Picture::Refused(why.to_string().into());
                }
                ClientState::Connected(ScreenState::Unsupported) => {
                    return Picture::Refused(
                        "This version of Xcode or macOS can't show it.".into(),
                    );
                }
                ClientState::Connected(ScreenState::Live) if self.shown.is_some() => {
                    return Picture::Live;
                }
                _ => {}
            }
        }
        match self.shown {
            Some(_) => Picture::Old,
            None => Picture::None,
        }
    }

    /// Paints the picture over `bounds`.
    pub fn painter(&self) -> impl FnOnce(Bounds<Pixels>, &mut Window) + 'static {
        let shown = self.shown.clone();
        move |bounds, window| {
            #[cfg(target_os = "macos")]
            if let Some(frame) = shown.and_then(|shown| shown.frame) {
                window.paint_surface(bounds, frame.picture.buffer().clone());
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (shown, bounds, window);
        }
    }

    /// Whether the picture is black, by some lines across it.
    pub fn is_black(&self) -> bool {
        let Some(shown) = &self.shown else {
            return false;
        };
        #[cfg(target_os = "macos")]
        if let Some(frame) = &shown.frame {
            return (1..10).all(|tenth| {
                let line = frame.rgb([0, shown.height / 10 * tenth, shown.width, 2]);
                line.is_some_and(|line| line.iter().all(|&v| v < 16))
            });
        }
        cfg!(test) && shown.height > 0
    }

    /// How many pictures came. Another number is another picture.
    pub fn pictures(&self) -> u64 {
        self.pictures
    }

    /// Stands in for a source whose picture is `width` by `height`.
    #[cfg(test)]
    pub fn fake(&mut self, width: u32, height: u32) {
        self.faked = true;
        self.pictures += 1;
        self.shown = Some(Shown {
            width,
            height,
            #[cfg(target_os = "macos")]
            frame: None,
        });
    }
}
