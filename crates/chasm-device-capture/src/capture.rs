//! Following one device's screen and handing its pictures out.

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use dispatch2::{DispatchQoS, DispatchQueue, DispatchQueueAttr, DispatchRetained, DispatchTime};
use objc2::rc::autoreleasepool;

use crate::clock::now_ns;
use crate::geometry::{Geometry, Orientation};
use crate::gpu::{Canvas, Gpu, Layout, Size, Source};
use crate::lit;
use crate::mach::{PortError, ReceiveRight, ReceiveSource, Received};
use crate::motion::{self, Motion};
use crate::peer;
use crate::record::{Recorder, RecordingConfig, RecordingEvent};
use crate::simulator::{
    Device, DeviceState, Framebuffer, Frameworks, Missing, Screen, ScreenEvent,
};
use crate::still::{Drawn, Still, StillError};
use crate::viewer::{Pool, Viewer, refuse};
use crate::wire::{self, Message as _, ScreenState};

/// Viewers at once. Each has surfaces of its own, some 80 MB for a phone.
const MAX_VIEWERS: usize = 8;
/// The encoder holds a few pictures while it works on them; this many leaves
/// one free to draw into.
const RECORDING_SLOTS: usize = 6;
const RECORDING: Layout = Layout::Nv12 { luma_scale: 1 };
/// How soon to look again for a free surface when all are in use. Nothing
/// tells when a surface's use count drops, and an eighth of a frame's time
/// goes unnoticed.
const STARVED: Duration = Duration::from_millis(2);

/// What to capture and where to offer it.
#[derive(Clone, Debug)]
pub struct CaptureConfig {
    /// The simulator, by the UDID `simctl list` shows.
    pub udid: String,
    /// The device set it is in, as `simctl --set` takes it. `None` is the
    /// user's own.
    pub device_set: Option<PathBuf>,
    /// The Xcode to use, as `xcode-select -p` prints it.
    pub developer_dir: PathBuf,
    /// The name viewers look up. Any program of the user can list the names
    /// in use, and only one process can hold one, so make it unique to the
    /// launch.
    pub service: String,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    #[error("screen capture is unavailable: {0}")]
    Unavailable(#[from] Missing),
    #[error("no simulator {0} in this device set")]
    NoDevice(String),
    #[error(transparent)]
    Service(#[from] PortError),
    #[error("a recording is already running")]
    Recording,
}

/// What happens to a capture, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureEvent {
    /// Whether there are pictures. Known only while something follows the
    /// screen; until then a booted device is [`ScreenState::Starting`].
    State(ScreenState),
    /// Why the state is [`ScreenState::Unsupported`].
    Unavailable(Missing),
    /// The device turned, folded or unfolded, or shows its first picture.
    Geometry(Geometry),
    Recording(RecordingEvent),
}

/// A device's screen, shared with any number of viewers and recorded on
/// request.
///
/// The device needn't be booted: the capture waits for it, and carries on
/// through shutdowns and boots. The screen is followed only while a viewer is
/// visible, a recording runs or a still is asked for. Dropping the capture
/// ends a recording and disconnects the viewers.
pub struct Capture {
    shared: Arc<Shared>,
}

struct Shared {
    engine: Mutex<Engine>,
    signal: Mutex<Signal>,
    signalled: Condvar,
}

/// For whoever waits in [`Capture::wait_for_change`], which holds up no work
/// on the engine.
#[derive(Default)]
struct Signal {
    change: u64,
    nudged: bool,
}

/// A recording that takes no more pictures. Dropping it completes its last
/// file, which waits for the encoder.
#[must_use = "dropping it waits for the encoder"]
pub struct Ending(#[expect(dead_code, reason = "held for its drop")] Recorder);

struct Engine {
    me: Weak<Shared>,
    queue: DispatchRetained<DispatchQueue>,
    events: Sender<CaptureEvent>,
    gpu: Gpu,
    device: Device,
    service: Option<ReceiveSource>,

    screens: Vec<Watched>,
    /// The screen in use, an index into `screens`.
    active: usize,
    /// Counts the times `screens` was filled, so a late callback of an
    /// earlier filling isn't taken for one of this.
    watch: u64,
    /// More than one screen was lit when last looked at.
    contested: bool,
    source: Option<Source>,
    orientation: Orientation,
    state: ScreenState,
    geometry: Option<Geometry>,

    /// Counts the changes of the screen; a taker is owed a picture while the
    /// change it was last given isn't this one.
    change: u64,
    changed_ns: u64,
    /// The framebuffer's seed as of `change`.
    seed: u32,
    motion: Motion,
    /// Counts the changes of `source` and `orientation`: a picture drawn
    /// across one isn't of the size its takers expect.
    layout: u64,
    drawing: bool,
    retrying: bool,

    viewers: Vec<Viewer>,
    next_viewer: u64,
    recording: Option<Recording>,
    next_recording: u64,
    stills: Vec<StillRequest>,
    next_still: u64,
}

// SAFETY: the objects in it (of Metal, IOSurface and SimulatorKit) may be
// used from any thread, one at a time, which the mutex around it ensures.
unsafe impl Send for Engine {}

struct Watched {
    screen: Screen,
    framebuffer: Option<Framebuffer>,
}

struct Recording {
    id: u64,
    recorder: Recorder,
    pool: Option<Pool>,
    shown: u64,
}

struct StillRequest {
    id: u64,
    reply: Sender<Drawn>,
}

/// Who a picture being drawn is for.
enum Taker {
    Viewer { id: u64, slot: usize },
    Recording(u64),
    Still(u64),
}

/// A picture being drawn.
struct Pass {
    takers: Vec<(Taker, Arc<Canvas>)>,
    change: u64,
    captured_ns: u64,
    layout: u64,
    seed: u32,
    geometry: Geometry,
}

impl Capture {
    /// Starts capturing. Events arrive on `events`, which may be dropped.
    pub fn start(
        config: &CaptureConfig,
        events: Sender<CaptureEvent>,
    ) -> Result<Self, CaptureError> {
        autoreleasepool(|_| {
            let frameworks = Frameworks::load(&config.developer_dir)?;
            let gpu = Gpu::new()?;
            let device = Device::find(
                frameworks,
                &config.developer_dir,
                config.device_set.as_deref(),
                &config.udid,
            )?
            .ok_or_else(|| CaptureError::NoDevice(config.udid.clone()))?;
            let port = ReceiveRight::check_in(&config.service)?;
            // Pictures are awaited by a person's eyes.
            let attributes =
                DispatchQueueAttr::with_qos_class(None, DispatchQoS::UserInteractive, 0);
            let queue = DispatchQueue::new("chasm.device-capture", Some(&attributes));
            let shared = Arc::new_cyclic(|me| Shared {
                engine: Mutex::new(Engine::new(me.clone(), queue, events, gpu, device)),
                signal: Mutex::default(),
                signalled: Condvar::new(),
            });
            shared.run(|engine| engine.begin(port));
            Ok(Self { shared })
        })
    }

    /// Counts the changes of the screen while something follows it.
    pub fn changes(&self) -> u64 {
        self.shared.signal().change
    }

    /// Whether nothing on the screen is on its way to somewhere, such as a
    /// sheet that slides in, during which apps take no touches. What moves all
    /// the time doesn't count. Not known, and `true`, while nothing follows
    /// the screen.
    pub fn is_at_rest(&self) -> bool {
        self.shared.run(|engine| engine.motion.is_at_rest(now_ns()))
    }

    /// How long nothing has been on its way to somewhere, as
    /// [`is_at_rest`](Self::is_at_rest) sees it. `Duration::MAX` if nothing
    /// was yet.
    pub fn still_for(&self) -> Duration {
        self.shared.run(|engine| engine.motion.still_for(now_ns()))
    }

    /// Waits until [`changes`](Self::changes) isn't `seen`, a
    /// [`nudge`](Self::nudge) or the `timeout`, and returns the changes. For
    /// one thread at a time.
    pub fn wait_for_change(&self, seen: u64, timeout: Duration) -> u64 {
        let waited =
            self.shared
                .signalled
                .wait_timeout_while(self.shared.signal(), timeout, |signal| {
                    signal.change == seen && !signal.nudged
                });
        let mut signal = waited.unwrap_or_else(PoisonError::into_inner).0;
        signal.nudged = false;
        signal.change
    }

    /// Ends the wait for a change, or the next one if there is none now.
    pub fn nudge(&self) {
        self.shared.signal().nudged = true;
        self.shared.signalled.notify_all();
    }

    /// The screen as it is now, waiting up to `timeout` for a picture of a
    /// device that is still starting. One that is off is an error at once.
    pub fn still(&self, timeout: Duration) -> Result<Still, StillError> {
        let (reply, drawn) = mpsc::channel();
        let id = self
            .shared
            .run(|engine| engine.request_still(reply))
            .map_err(StillError::NoPicture)?;
        if let Ok(drawn) = drawn.recv_timeout(timeout) {
            return drawn.encode();
        }
        Err(StillError::NoPicture(self.shared.run(|engine| {
            engine.stills.retain(|request| request.id != id);
            engine.follow();
            engine.state
        })))
    }

    /// Records from now on, starting with the picture on the screen.
    pub fn start_recording(&self, config: RecordingConfig) -> Result<(), CaptureError> {
        self.shared.run(|engine| {
            if engine
                .recording
                .as_ref()
                .is_some_and(|recording| !recording.recorder.stopped())
            {
                return Err(CaptureError::Recording);
            }
            let events = engine.events.clone();
            let recorder = Recorder::new(config, move |event| {
                let _ = events.send(CaptureEvent::Recording(event));
            });
            engine.next_recording += 1;
            engine.recording = Some(Recording {
                id: engine.next_recording,
                recorder,
                pool: None,
                shown: 0,
            });
            engine.follow();
            Ok(())
        })
    }

    /// Lets a [reviewed](RecordingConfig::reviewed) recording write the
    /// pictures captured up to `until_ns`.
    pub fn clear_recording(&self, until_ns: u64) {
        self.shared.run(|engine| {
            if let Some(recording) = &engine.recording {
                recording.recorder.clear(until_ns);
            }
        });
    }

    /// Ends the recording, if there is one. What the screen shows from here
    /// on isn't in it.
    pub fn stop_recording(&self) -> Option<Ending> {
        let recording = self.shared.run(|engine| {
            let recording = engine.recording.take();
            engine.follow();
            recording
        });
        recording.map(|recording| Ending(recording.recorder))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        drop(self.stop_recording());
        // A callback in progress may hold `shared` a little longer; with
        // these gone it has nothing to do.
        self.shared.run(|engine| {
            engine.viewers.clear();
            engine.stills.clear();
            engine.service = None;
            engine.stop_watching();
        });
    }
}

impl Shared {
    /// Runs `work` on the engine. It may be called on any thread; CoreSimulator,
    /// Metal and Mach call in on its queue.
    fn run<T>(&self, work: impl FnOnce(&mut Engine) -> T) -> T {
        autoreleasepool(|_| {
            let mut engine = self.engine.lock().unwrap_or_else(PoisonError::into_inner);
            let before = engine.change;
            let result = work(&mut engine);
            if engine.change != before {
                self.signal().change = engine.change;
                self.signalled.notify_all();
            }
            result
        })
    }

    fn signal(&self) -> MutexGuard<'_, Signal> {
        self.signal.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A callback that runs `work` on the engine while there is one.
fn on_engine(
    me: &Weak<Shared>,
    work: impl Fn(&mut Engine) + Clone + Send + 'static,
) -> impl Fn() + Clone + Send + 'static {
    let me = me.clone();
    move || {
        if let Some(shared) = me.upgrade() {
            shared.run(&work);
        }
    }
}

impl Engine {
    fn new(
        me: Weak<Shared>,
        queue: DispatchRetained<DispatchQueue>,
        events: Sender<CaptureEvent>,
        gpu: Gpu,
        device: Device,
    ) -> Self {
        Self {
            me,
            queue,
            events,
            gpu,
            device,
            service: None,
            screens: Vec::new(),
            active: 0,
            watch: 0,
            contested: false,
            source: None,
            orientation: Orientation::default(),
            state: ScreenState::Off,
            geometry: None,
            change: 0,
            changed_ns: 0,
            seed: 0,
            motion: Motion::default(),
            layout: 0,
            drawing: false,
            retrying: false,
            viewers: Vec::new(),
            next_viewer: 0,
            recording: None,
            next_recording: 0,
            stills: Vec::new(),
            next_still: 0,
        }
    }

    fn begin(&mut self, port: ReceiveRight) {
        let greet = on_engine(&self.me, Self::greet);
        self.service = Some(ReceiveSource::new(port, &self.queue, greet));
        self.device
            .watch(&self.queue, on_engine(&self.me, Self::follow));
        if self.device.state() == DeviceState::Booted {
            self.state = ScreenState::Starting;
        }
        self.send(CaptureEvent::State(self.state));
        self.follow();
    }

    fn send(&self, event: CaptureEvent) {
        // The owner may not be listening.
        let _ = self.events.send(event);
    }

    // The device and its screens.

    fn wanted(&self) -> bool {
        self.viewers.iter().any(|viewer| viewer.visible)
            || !self.stills.is_empty()
            || self
                .recording
                .as_ref()
                .is_some_and(|recording| !recording.recorder.stopped())
    }

    /// Watches the screens if the device is on and someone wants pictures,
    /// and only then. Called again whenever either may have changed.
    fn follow(&mut self) {
        if self.device.state() == DeviceState::Off {
            self.stop_watching();
            self.geometry = None;
            self.set_state(ScreenState::Off);
            return;
        }
        if self.state == ScreenState::Off {
            self.set_state(ScreenState::Starting);
        }
        if !self.wanted() {
            self.stop_watching();
        } else if self.screens.is_empty() {
            self.start_watching();
        } else {
            self.draw();
        }
    }

    fn start_watching(&mut self) {
        match self.device.screens() {
            // There are none for a moment in a device's first boot, whose
            // progress `Device::watch` reports.
            Ok(screens) if screens.is_empty() => return,
            Ok(screens) => {
                let watched = screens.into_iter().map(|screen| Watched {
                    screen,
                    framebuffer: None,
                });
                self.screens = watched.collect();
            }
            Err(missing) => return self.unsupported(missing),
        }
        self.watch += 1;
        self.active = 0;
        for index in 0..self.screens.len() {
            let (me, watch) = (self.me.clone(), self.watch);
            let watched = self.screens[index].screen.watch(&self.queue, move |event| {
                if let Some(shared) = me.upgrade() {
                    shared.run(|engine| engine.screen_event(watch, index, event));
                }
            });
            if let Err(missing) = watched {
                return self.unsupported(missing);
            }
        }
        for index in 0..self.screens.len() {
            self.read_framebuffer(index);
        }
        self.choose_screen();
        self.read_orientation();
        self.use_active();
    }

    fn stop_watching(&mut self) {
        self.screens.clear();
        self.source = None;
        self.motion = Motion::default();
        self.layout += 1;
        for viewer in &mut self.viewers {
            viewer.drop_pool();
        }
        if let Some(recording) = &mut self.recording {
            recording.pool = None;
        }
    }

    fn screen_event(&mut self, watch: u64, index: usize, event: ScreenEvent) {
        if watch != self.watch || self.screens.is_empty() {
            return;
        }
        let active = index == self.active;
        match event {
            ScreenEvent::Drew => {
                if (!active || self.contested) && self.choose_screen() {
                    self.use_active();
                } else if active {
                    self.drew();
                }
            }
            ScreenEvent::SurfaceChanged => {
                self.read_framebuffer(index);
                if self.choose_screen() || active {
                    self.use_active();
                }
            }
            ScreenEvent::PropertiesChanged if active => {
                if self.read_orientation() {
                    self.layout += 1;
                    self.note_change();
                    self.announce_geometry();
                    self.draw();
                }
            }
            ScreenEvent::PropertiesChanged => {}
        }
    }

    fn read_framebuffer(&mut self, index: usize) {
        match self.screens[index].screen.surface() {
            Ok(framebuffer) => self.screens[index].framebuffer = framebuffer,
            Err(missing) => self.unsupported(missing),
        }
    }

    /// Looks at which screen is lit. True if another one is in use now.
    fn choose_screen(&mut self) -> bool {
        if self.screens.len() < 2 {
            return false;
        }
        let lit: Vec<bool> = self
            .screens
            .iter()
            .map(|watched| {
                watched
                    .framebuffer
                    .as_ref()
                    .is_some_and(Framebuffer::is_lit)
            })
            .collect();
        self.contested = lit.iter().filter(|lit| **lit).count() > 1;
        let chosen = lit::choose(self.active, lit);
        if chosen == self.active {
            return false;
        }
        self.active = chosen;
        self.read_orientation();
        true
    }

    /// True if it changed.
    fn read_orientation(&mut self) -> bool {
        let Some(watched) = self.screens.get(self.active) else {
            return false;
        };
        let orientation = watched.screen.orientation();
        std::mem::replace(&mut self.orientation, orientation) != orientation
    }

    /// Captures the active screen's framebuffer from here on.
    fn use_active(&mut self) {
        self.layout += 1;
        self.source = self
            .screens
            .get(self.active)
            .and_then(|watched| watched.framebuffer.clone())
            .and_then(|framebuffer| self.gpu.source(framebuffer));
        if self.source.is_none() {
            if self.state == ScreenState::Live {
                self.set_state(ScreenState::Starting);
            }
            return;
        }
        self.set_state(ScreenState::Live);
        self.note_change();
        self.announce_geometry();
        self.draw();
    }

    fn unsupported(&mut self, missing: Missing) {
        self.stop_watching();
        self.set_state(ScreenState::Unsupported);
        self.send(CaptureEvent::Unavailable(missing));
    }

    fn set_state(&mut self, state: ScreenState) {
        if std::mem::replace(&mut self.state, state) == state {
            return;
        }
        self.send(CaptureEvent::State(state));
        self.viewers
            .retain(|viewer| viewer.send_state(state).is_ok());
    }

    fn announce_geometry(&mut self) {
        if let Some(geometry) = self.current_geometry()
            && self.geometry.replace(geometry) != Some(geometry)
        {
            self.send(CaptureEvent::Geometry(geometry));
        }
    }

    fn current_geometry(&self) -> Option<Geometry> {
        let (width, height) = self.source.as_ref()?.size();
        let (width, height) = self.orientation.upright(width, height);
        Some(Geometry {
            screen: self.screens.get(self.active)?.screen.id(),
            width,
            height,
            orientation: self.orientation,
        })
    }

    // Pictures.

    fn drew(&mut self) {
        let Some(source) = &self.source else { return };
        if source.framebuffer.seed() == self.seed {
            return;
        }
        self.note_change();
        self.draw();
    }

    fn note_change(&mut self) {
        self.change += 1;
        self.changed_ns = now_ns();
        if let Some(source) = &self.source {
            self.seed = source.framebuffer.seed();
            let colors = source.framebuffer.sample(motion::COLUMNS, motion::ROWS);
            self.motion.see(&colors, self.changed_ns);
        }
    }

    /// Draws the screen for every taker that is owed a picture and ready for
    /// one. Called again whenever either may have become true.
    fn draw(&mut self) {
        if self.drawing {
            return;
        }
        let (Some(geometry), Some(source)) = (self.current_geometry(), &self.source) else {
            return;
        };
        let size: Size = (geometry.width, geometry.height);
        let change = self.change;
        let mut takers = Vec::new();
        let mut starved = false;
        for viewer in &mut self.viewers {
            if !viewer.is_ready() || viewer.shown == change {
                continue;
            }
            match viewer.canvas(&self.gpu, size) {
                Some((slot, canvas)) => {
                    let id = viewer.id;
                    takers.push((Taker::Viewer { id, slot }, canvas));
                }
                None => starved = true,
            }
        }
        if let Some(recording) = &mut self.recording
            && recording.shown != change
            && !recording.recorder.stopped()
        {
            if recording.pool.as_ref().is_none_or(|p| p.size() != size) {
                recording.pool = Pool::new(&self.gpu, RECORDING, size, RECORDING_SLOTS);
            }
            match recording.pool.as_ref().and_then(Pool::free) {
                Some((_, canvas)) => takers.push((Taker::Recording(recording.id), canvas)),
                None => starved = true,
            }
        }
        for request in &self.stills {
            if let Some(canvas) = self.gpu.canvas(Layout::Bgra, size) {
                takers.push((Taker::Still(request.id), Arc::new(canvas)));
            }
        }
        if takers.is_empty() {
            if starved {
                self.draw_soon();
            }
            return;
        }
        let pass = Pass {
            takers,
            change,
            captured_ns: self.changed_ns,
            layout: self.layout,
            // Read before drawing, so a change from here on shows.
            seed: source.framebuffer.seed(),
            geometry,
        };
        let pass = Arc::new(Mutex::new(Some(pass)));
        let (me, queue) = (self.me.clone(), self.queue.clone());
        let drawn = {
            let pass = pass.clone();
            move |completed: bool| {
                let taken = pass.lock().unwrap_or_else(PoisonError::into_inner).take();
                let (me, Some(pass)) = (me.clone(), taken) else {
                    return;
                };
                queue.exec_async(move || {
                    if let Some(shared) = me.upgrade() {
                        shared.run(|engine| engine.finish(pass, completed));
                    }
                });
            }
        };
        let guard = pass.lock().unwrap_or_else(PoisonError::into_inner);
        let canvases = guard
            .iter()
            .flat_map(|pass| pass.takers.iter().map(|(_, canvas)| &**canvas));
        self.drawing = self.gpu.draw(source, self.orientation, canvases, drawn);
        // A starved taker's turn comes when this pass is finished.
    }

    fn draw_soon(&mut self) {
        if std::mem::replace(&mut self.retrying, true) {
            return;
        }
        let again = on_engine(&self.me, |engine| {
            engine.retrying = false;
            engine.draw();
        });
        let when = DispatchTime::try_from(STARVED).unwrap_or(DispatchTime::NOW);
        // Only a time too far ahead to represent is refused.
        let _ = self.queue.after(when, again);
    }

    fn finish(&mut self, pass: Pass, completed: bool) {
        self.drawing = false;
        let current = self
            .source
            .as_ref()
            .filter(|_| pass.layout == self.layout)
            .map(|source| source.framebuffer.seed());
        match (current, completed) {
            // Turned, folded or shut down meanwhile.
            (None, _) => {}
            (Some(_), false) => {
                // Not again until the screen changes, or it might fail for
                // ever.
                self.settle(&pass);
            }
            // The screen was redrawn while it was read, so the picture may
            // mix two of its frames.
            (Some(seed), true) if seed != pass.seed => {
                if self.change == pass.change {
                    self.note_change();
                }
            }
            (Some(_), true) => {
                self.settle(&pass);
                self.hand_out(pass);
            }
        }
        self.draw();
    }

    /// Notes that the pass's takers are owed nothing for its change.
    fn settle(&mut self, pass: &Pass) {
        for (taker, _) in &pass.takers {
            match taker {
                Taker::Viewer { id, .. } => {
                    if let Some(viewer) = self.viewers.iter_mut().find(|v| v.id == *id) {
                        viewer.shown = pass.change;
                    }
                }
                Taker::Recording(id) => {
                    if let Some(recording) = self.recording.as_mut().filter(|r| r.id == *id) {
                        recording.shown = pass.change;
                    }
                }
                Taker::Still(_) => {}
            }
        }
    }

    fn hand_out(&mut self, pass: Pass) {
        let (mut left, mut still) = (false, false);
        for (taker, canvas) in pass.takers {
            match taker {
                Taker::Viewer { id, slot } => {
                    let found = self.viewers.iter_mut().position(|v| v.id == id);
                    if let Some(index) = found
                        && let viewer = &mut self.viewers[index]
                        && viewer.visible
                        && viewer
                            .send_frame(slot, &pass.geometry, pass.captured_ns)
                            .is_err()
                    {
                        // Gone, or no longer reading; it connects again if it
                        // wakes up.
                        self.viewers.remove(index);
                        left = true;
                    }
                }
                Taker::Recording(id) => {
                    if let Some(recording) = self.recording.as_ref().filter(|r| r.id == id)
                        && let Some(picture) = canvas.pixel_buffer()
                    {
                        recording
                            .recorder
                            .add(picture, pass.geometry, pass.captured_ns);
                    }
                }
                Taker::Still(id) => {
                    if let Some(index) = self.stills.iter().position(|s| s.id == id) {
                        let drawn = Drawn {
                            canvas,
                            geometry: pass.geometry,
                            captured_ns: pass.captured_ns,
                        };
                        // The caller may have given up.
                        let _ = self.stills.remove(index).reply.send(drawn);
                        still = true;
                    }
                }
            }
        }
        if left || still {
            self.follow();
        }
    }

    fn request_still(&mut self, reply: Sender<Drawn>) -> Result<u64, ScreenState> {
        if !matches!(self.state, ScreenState::Live | ScreenState::Starting) {
            return Err(self.state);
        }
        self.next_still += 1;
        self.stills.push(StillRequest {
            id: self.next_still,
            reply,
        });
        self.follow();
        Ok(self.next_still)
    }

    // Viewers.

    /// Reads what was sent to the service.
    fn greet(&mut self) {
        while let Some(service) = &self.service
            && let Some(message) = crate::mach::receive(service.port())
        {
            self.hello(message);
        }
    }

    fn hello(&mut self, mut message: Received) {
        if message.id != wire::Hello::ID || message.ports.len() != 1 {
            return;
        }
        let Some(to) = message.ports.pop() else {
            return;
        };
        let Some(hello) = wire::Hello::decode(&message.payload) else {
            return;
        };
        if peer::check(&message.sender).is_err() {
            return refuse(&to, wire::REFUSED_PEER);
        }
        if hello.protocol != wire::PROTOCOL {
            return refuse(&to, wire::REFUSED_PROTOCOL);
        }
        if self.viewers.len() >= MAX_VIEWERS {
            return refuse(&to, wire::REFUSED_FULL);
        }
        self.next_viewer += 1;
        let id = self.next_viewer;
        let spoke = on_engine(&self.me, move |engine| engine.viewer_spoke(id));
        let gone = on_engine(&self.me, move |engine| {
            engine.viewers.retain(|viewer| viewer.id != id);
            engine.follow();
        });
        let welcomed = Viewer::welcome(id, &hello, to, &self.queue, spoke, gone);
        // One that is gone already needs nothing.
        if let Ok(viewer) = welcomed
            && viewer.send_state(self.state).is_ok()
        {
            self.viewers.push(viewer);
            self.follow();
        }
    }

    fn viewer_spoke(&mut self, id: u64) {
        let Some(viewer) = self.viewers.iter_mut().find(|v| v.id == id) else {
            return;
        };
        let visible = viewer.visible;
        let acknowledged = viewer.read();
        if viewer.visible != visible {
            if !viewer.visible {
                viewer.drop_pool();
            }
            self.follow();
        } else if acknowledged {
            self.draw();
        }
    }
}
