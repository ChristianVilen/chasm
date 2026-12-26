//! The device's picture: the newest one the shim's frame service gave, and
//! getting it drawn.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_channel::Sender;
use chasm_device_protocol::FrameService;
use gpui::{App, Bounds, Pixels, Window};

use super::fitting::Fitting;
#[cfg(target_os = "macos")]
use super::glass::{Hanger, Place, Shows};
#[cfg(target_os = "macos")]
use super::marks::Mark;
use super::phase::Picture;
use super::relay::{Relay, Shape};
use super::still::Still;

#[cfg(target_os = "macos")]
type SourceState = chasm_device_capture::ClientState;
#[cfg(not(target_os = "macos"))]
type SourceState = ();

/// The pictures, between the thread they come on and the main thread.
#[derive(Clone)]
struct Live(Arc<Mutex<Shared>>);

struct Shared {
    relay: Relay<Still, SourceState>,
    /// What shows them while the window's own drawing isn't needed.
    #[cfg(target_os = "macos")]
    glass: Option<Arc<chasm_device_capture::Glass>>,
}

impl Live {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(super) struct Frames {
    live: Live,
    /// The picture the pane is drawn with, and how many there were by then.
    /// Newer ones may come on their thread while it is.
    now: Option<(Still, Shape)>,
    count: u64,
    visible: bool,
    /// How many pictures there were when the next was waited for.
    awaited: Option<u64>,
    /// Told, at most once until heard, that there is something to draw.
    changed: Sender<()>,
    #[cfg(target_os = "macos")]
    client: Option<chasm_device_capture::FrameClient>,
    #[cfg(target_os = "macos")]
    hanger: Hanger,
    /// The source stands in for a frame service in tests.
    #[cfg(test)]
    faked: bool,
}

impl Frames {
    pub fn new(changed: Sender<()>) -> Self {
        let shared = Shared {
            relay: Relay::new(),
            #[cfg(target_os = "macos")]
            glass: None,
        };
        Self {
            live: Live(Arc::new(Mutex::new(shared))),
            now: None,
            count: 0,
            visible: false,
            awaited: None,
            changed,
            #[cfg(target_os = "macos")]
            client: None,
            #[cfg(target_os = "macos")]
            hanger: Hanger::default(),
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
                let (changed, live) = (self.changed.clone(), self.live.clone());
                self.client = Some(chasm_device_capture::FrameClient::connect(
                    &service.name,
                    self.visible,
                    move |pictures| {
                        if live.arrived(pictures) {
                            let _ = changed.try_send(());
                        }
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

    pub fn set_visible(&mut self, visible: bool, cx: &App) {
        self.visible = visible;
        if !visible {
            self.leave(cx);
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(client) = &self.client {
                client.set_visible(visible);
            }
        }
    }

    /// Takes the newest picture if there is one, for all that is asked of it
    /// from here on. The next is made only once this one is taken, so this
    /// belongs where it is drawn.
    pub fn take(&mut self) {
        #[cfg(target_os = "macos")]
        if self.visible
            && let Some(frame) = self.client.as_ref().and_then(|client| client.take())
        {
            let (still, shape) = still(frame);
            self.live.lock().relay.put(still, shape);
        }
        let live = self.live.lock();
        self.now = live.relay.newest().cloned().zip(live.relay.size());
        self.count = live.relay.count();
    }

    pub fn clear(&mut self, cx: &App) {
        self.set_service(None);
        self.leave(cx);
        self.live.lock().relay.clear();
        self.now = None;
        self.awaited = None;
    }

    /// The window is to be drawn without the picture, or without the pane.
    pub fn leave(&self, cx: &App) {
        #[cfg(target_os = "macos")]
        {
            self.live.lock().set_glass(None);
            self.hanger.leave(cx);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = cx;
    }

    /// The pictures are of interest again after a while in which none was
    /// taken. The newest there is may be from the beginning of that; one of
    /// now comes as soon as it is taken, if the screen has changed since.
    pub fn renew(&mut self) {
        self.take();
        let has_source = self.picture() == Picture::Live;
        self.awaited = has_source.then(|| self.pictures());
    }

    /// Whether the picture may still be from before.
    pub fn is_behind(&self) -> bool {
        self.awaited == Some(self.pictures()) && self.picture() == Picture::Live
    }

    /// The screen hasn't changed: the source would have told by now.
    pub fn stop_waiting(&mut self) {
        self.awaited = None;
    }

    /// The size of the picture shown, in its own pixels.
    pub fn size(&self) -> Option<Shape> {
        self.now.as_ref().map(|(_, shape)| *shape)
    }

    pub fn picture(&self) -> Picture {
        #[cfg(test)]
        if self.faked {
            return Picture::Live;
        }
        let shown = self.size().is_some();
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
                ClientState::Connected(ScreenState::Live) if shown => {
                    return Picture::Live;
                }
                _ => {}
            }
        }
        match shown {
            true => Picture::Old,
            false => Picture::None,
        }
    }

    /// Paints the picture over `bounds`.
    pub fn painter(&self) -> impl FnOnce(Bounds<Pixels>, &Fitting, &mut Window) + 'static {
        let shown = self.still();
        move |bounds, fitting, window| {
            if let Some(shown) = shown {
                shown.paint(bounds, fitting, window)
            }
        }
    }

    /// Has a layer show the pictures by itself where that can be, or the
    /// window. Called in every paint of the pane, with where the window has
    /// the picture and what is over it, unless a layer can't show that. Tells
    /// whether a layer is over it, and has been.
    #[cfg(target_os = "macos")]
    pub fn hanger(
        &self,
    ) -> impl FnOnce(Option<(Place, Vec<Mark>)>, &Window, &mut App) -> bool + 'static {
        let (live, hanger) = (self.live.clone(), self.hanger.clone());
        move |place, window, cx| {
            let picture = place.as_ref().and_then(|(place, _)| place.picture);
            let shows = hanger.painted(place, window, cx);
            let mut live = live.lock();
            let covered = matches!(shows, Shows::AsBefore) && live.glass.is_some();
            match shows {
                Shows::AsBefore => {}
                Shows::Glass(glass) => live.set_glass(picture.map(|shape| (glass, shape))),
                Shows::Window => live.set_glass(None),
            }
            live.show_newest();
            covered
        }
    }

    /// The picture, to be held while newer ones come.
    pub fn still(&self) -> Option<Still> {
        self.now.as_ref().map(|(still, _)| still.clone())
    }

    /// Whether the picture is black all over.
    pub fn is_black(&self) -> bool {
        self.now.as_ref().is_some_and(|(still, _)| still.is_black())
    }

    /// How many pictures came. Another number is another picture.
    pub fn pictures(&self) -> u64 {
        self.count
    }

    /// Stands in for a source whose picture is `width` by `height`.
    #[cfg(test)]
    pub fn fake(&mut self, width: u32, height: u32) {
        self.faked = true;
        let still = Still {
            width,
            height,
            #[cfg(target_os = "macos")]
            frame: None,
        };
        self.live.lock().relay.put(still, (width, height));
        self.take();
    }
}

#[cfg(target_os = "macos")]
impl Live {
    /// Whether the main thread is to hear of what came, on a thread of the
    /// client's.
    fn arrived(&self, pictures: &chasm_device_capture::Pictures) -> bool {
        let mut shared = self.lock();
        let arrival = shared.relay.arrived(pictures.state(), || {
            let frame = pictures.take()?;
            Some(still(frame))
        });
        if arrival.show {
            shared.show_newest();
        }
        arrival.tell
    }
}

#[cfg(target_os = "macos")]
impl Shared {
    /// Pictures of this shape go to the glass from here on, or none do.
    fn set_glass(&mut self, glass: Option<(Arc<chasm_device_capture::Glass>, Shape)>) {
        let (glass, shape) = glass.unzip();
        self.relay.set_alone(shape);
        self.glass = glass;
    }

    /// One that is on the glass already is left as it is.
    fn show_newest(&self) {
        let newest = self.relay.for_glass().and_then(|still| still.frame.clone());
        if let (Some(glass), Some(frame)) = (&self.glass, newest) {
            glass.show(frame);
        }
    }
}

#[cfg(target_os = "macos")]
fn still(frame: chasm_device_capture::Frame) -> (Still, (u32, u32)) {
    let (width, height) = (frame.width, frame.height);
    let frame = Some(frame);
    let still = Still {
        width,
        height,
        frame,
    };
    (still, (width, height))
}
