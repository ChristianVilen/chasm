//! [`TerminalPane`]: a live terminal, painting what a [`Viewer`] attached to
//! one terminal run sees.
//!
//! The viewer applies every frame in order on its own thread and wakes the
//! pane once per batch; the pane then copies the rows that changed into its
//! [`TerminalView`] and notifies once. Effects (bell, clipboard writes,
//! notifications) never touch the screen: the pane emits them as
//! [`TerminalPaneEvent`]s, once each.
//!
//! The pane sizes the terminal to the cells that fit its bounds, sends its
//! theme so the program's colour queries are answered with the colours
//! painted, and takes ownership of size and theme when it gains focus.
//! Unfocused, its size applies when it is the terminal's only display and
//! nobody owns it, so a visible pane that never had focus still sizes its
//! terminal; an older shim waits for focus. The viewer remembers all three
//! and restores them when it reconnects to the run. Status (connecting, exited, failed) and refusals are drawn over the
//! last screen without changing the grid's size.
//!
//! A pane its host no longer shows stops its frames after [`PARK_AFTER`],
//! so the program's output costs the shim, the viewer and the main thread
//! nothing while hidden. It stays attached: input, events and the exit,
//! with the run's last frame, still arrive. Shown again, it gets what
//! changed meanwhile.

use std::path::PathBuf;
use std::time::Duration;

use chasm_client::ssh::{RemoteTerminalConnector, SshConfig};
use chasm_client::terminal::{
    Ran, SendError, ShimSocket, Status, Target as TerminalTarget, Viewer, fit,
};
use chasm_core::channel::ChannelPaths;
use chasm_model::{RunSeq, TerminalId};
use chasm_shim_protocol::{
    Effect, Features, InputEvent, Key, KeyKind, MAX_CELLS, MAX_COLS, MAX_ROWS, Mods, Screen,
};
use chasm_ui::tokens::ty::{self, Typed};
use chasm_ui::tokens::{border, color, radius, space};
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, KeyUpEvent, ParentElement, Pixels, Point, Render, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, div,
};

use crate::element::TerminalElement;
use crate::find::FindBar;
use crate::geometry::CellGeometry;
use crate::ime::{Preedit, ime_layer};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use crate::keyboard::PastePrimary;
use crate::keyboard::{
    Clear, KEY_CONTEXT, KeyDown, Keyboard, Paste, Scroll, SelectAll, key_events,
};
use crate::pointer;
use crate::selection::Selection;
use crate::theme::TerminalTheme;
use crate::trace;
use crate::view::{Missing, SelectedText, TerminalFont, TerminalView, ViewRequest};

mod paste;
pub use paste::{file_drag, restore_drag_hover};

/// How long a refusal or unsent input stays on screen.
const NOTICE_FOR: Duration = Duration::from_secs(4);
/// How long a pane stays attached once its host hides it, so switching
/// back and forth keeps the connection.
const PARK_AFTER: Duration = Duration::from_secs(2);
/// How long a starting terminal shows only its background before saying
/// it is still connecting. Most programs draw their first screen well
/// within it, so opening a terminal doesn't flash a label; a slow start
/// still says so before it feels stuck.
pub const START_GRACE: Duration = Duration::from_millis(400);
/// How long a new shell may take to get to its prompt before the command it
/// was opened for isn't typed any more.
const RUN_FIRST_WITHIN: Duration = Duration::from_secs(60);

/// Something the program did that isn't on its screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalPaneEvent {
    Bell,
    /// Text the program asked to copy (OSC 52). The shim sends it only to
    /// the viewer owning the terminal.
    Clipboard(String),
    Notify {
        title: String,
        body: String,
    },
    /// ⌘-click (Ctrl-click off macOS) on a link the pane's
    /// [`LinkRouter`](crate::view::LinkRouter) opens: the host opens it
    /// where the router said, or the other place when `inverted`.
    OpenLink {
        target: crate::links::Target,
        inverted: bool,
    },
    /// Right click where the program doesn't take it: the host offers the
    /// terminal's menu at `at` in the window, with `link`'s items first when
    /// it was on one, and Copy when text is `selection`.
    ContextMenu {
        link: Option<String>,
        selection: bool,
        at: Point<Pixels>,
    },
    /// A copy lacks lines of its selection: the host says so. With
    /// [`Missing::All`] the clipboard is as it was.
    CopyMissing(Missing),
    /// What came of [`TerminalPane::run`] or [`TerminalPane::run_first`].
    Ran(Ran),
}

/// The terminal size asked for: columns, rows, and the cell's size in
/// device pixels.
type Size = (u16, u16, u16, u16);

/// Host settings that apply to every [`TerminalPane`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSettings {
    /// Whether a focused terminal's cursor blinks when its program hasn't
    /// asked for a blinking one.
    pub cursor_blink: bool,
    /// What colours the padding round every pane's grid.
    pub padding_color: chasm_config::PaddingColor,
    /// Whether Option chords reach every pane's program as Alt (Meta).
    pub option_as_meta: bool,
    /// Whether every pane copies a mouse selection to the clipboard when it
    /// ends.
    pub copy_on_select: bool,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            cursor_blink: false,
            padding_color: chasm_config::PaddingColor::default(),
            option_as_meta: false,
            copy_on_select: true,
        }
    }
}

impl TerminalSettings {
    pub(crate) fn get(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }
}

impl gpui::Global for TerminalSettings {}

/// Validated remote SSH endpoint config guaranteed to carry a non-empty pinned
/// `store_id` and valid channel.
#[derive(Clone)]
pub struct PinnedSshConfig(Box<SshConfig>);

/// Where a [`TerminalPane`] attaches for one terminal run.
#[derive(Clone)]
pub enum TerminalEndpoint {
    /// Local PTY shim socket in `paths`.
    Local { paths: ChannelPaths },
    /// Remote PTY shim attached over a dedicated SSH bridge stream.
    Remote(PinnedSshConfig),
}

impl TerminalEndpoint {
    pub fn local(paths: ChannelPaths) -> Self {
        Self::Local { paths }
    }

    pub fn remote(config: SshConfig) -> Result<Self, String> {
        if config.pinned_store_id.as_deref().is_none_or(str::is_empty) {
            return Err("remote terminal requires a pinned store_id".to_owned());
        }
        // Validate transport and channel early before mounting any pane.
        let _ = RemoteTerminalConnector::new(config.clone())?;
        Ok(Self::Remote(PinnedSshConfig(Box::new(config))))
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote(_))
    }

    pub(crate) fn local_paths(&self) -> Option<&ChannelPaths> {
        match self {
            Self::Local { paths } => Some(paths),
            Self::Remote(_) => None,
        }
    }

    fn target(&self, terminal: TerminalId, run: RunSeq) -> TerminalTarget {
        match self {
            Self::Local { paths } => TerminalTarget::new(paths, terminal, run),
            Self::Remote(PinnedSshConfig(config)) => {
                TerminalTarget::for_channel(&config.channel, terminal, run)
            }
        }
    }

    fn attach(
        &self,
        terminal: TerminalId,
        run: RunSeq,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Viewer, String> {
        let target = self.target(terminal, run);
        match self {
            Self::Local { paths } => Ok(Viewer::attach(target, ShimSocket(paths.clone()), wake)),
            Self::Remote(PinnedSshConfig(config)) => {
                let connector = RemoteTerminalConnector::new((**config).clone())?;
                Ok(Viewer::attach(target, connector, wake))
            }
        }
    }

    fn reattach(
        &self,
        viewer: &Viewer,
        terminal: TerminalId,
        run: RunSeq,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Viewer, String> {
        let target = self.target(terminal, run);
        match self {
            Self::Local { paths } => Ok(viewer.reattach(target, ShimSocket(paths.clone()), wake)),
            Self::Remote(PinnedSshConfig(config)) => {
                let connector = RemoteTerminalConnector::new((**config).clone())?;
                Ok(viewer.reattach(target, connector, wake))
            }
        }
    }
}

/// Result returned by a pane's host-level reconnect callback.
pub enum ReconnectOutcome {
    /// Host reconnection has been initiated; the pane should wait until the
    /// host reaches `Ready` before reattaching its terminal stream.
    WaitingForHost,
    /// Host is `Ready` with a freshly validated endpoint to attach/reattach.
    Attach(TerminalEndpoint),
}

/// Callback invoked when the user clicks `Reconnect` or presses Enter on a
/// suspended or failed remote terminal. Must NOT re-enter this pane's entity;
/// returning [`ReconnectOutcome::Attach`] triggers reattachment inside the pane
/// itself, while [`ReconnectOutcome::WaitingForHost`] signals that host
/// reconnection has been initiated and the pane should wait for `Ready`.
type ReconnectFn = std::rc::Rc<dyn Fn(&mut Window, &mut App) -> Result<ReconnectOutcome, String>>;

/// Files on their way to the server of a remote terminal. Dropping it
/// cancels them.
pub struct Sending {
    /// Their paths on the server in the order given, or why they aren't
    /// all there.
    pub done: Task<Result<Vec<PathBuf>, String>>,
    /// What is on its way now, and how far it is.
    pub shown: Box<dyn Fn() -> String>,
    pub cancel: Box<dyn Fn()>,
}

impl Drop for Sending {
    fn drop(&mut self) {
        (self.cancel)();
    }
}

/// Host callback that sends this machine's files to the pane's server. Must
/// NOT re-enter the pane's entity.
type SendFilesFn = std::rc::Rc<dyn Fn(Vec<PathBuf>, &mut App) -> Sending>;

/// A live view of one terminal run.
pub struct TerminalPane {
    endpoint: TerminalEndpoint,
    /// The terminal and the run it shows; none before [`Self::start`].
    of: Option<(TerminalId, RunSeq)>,
    pub(crate) viewer: Option<Viewer>,
    pub(crate) view: Entity<TerminalView>,
    pub(crate) focus_handle: FocusHandle,
    /// The find bar, while open.
    pub(crate) find: Option<FindBar>,
    status: Status,
    /// The last verified connection number observed in `Ready(Attached)`.
    last_conn: Option<u64>,
    /// True once the owning daemon's Index reports the run ended/failed.
    host_ended: bool,
    /// True while the host is explicitly disconnected or revoked.
    suspended: bool,
    /// True once `set_suspended(true)` closed the active viewer stream so the
    /// next host `Ready` transition reattaches a fresh viewer.
    needs_reattach: bool,
    /// True while the user asked to reconnect and the owning host is still
    /// connecting back to `Ready`.
    waiting_for_host: bool,
    /// Optional reconnect action handler owned by the host shell.
    on_reconnect: Option<ReconnectFn>,
    /// How a remote terminal's host takes files, once the shell set it.
    send_files: Option<SendFilesFn>,
    size: Option<Size>,
    /// Whether the pane has focus in an active window, as last told to
    /// the viewer.
    focused: bool,
    /// A focused cursor's blink is in its off phase: a block drawn
    /// hollow, another shape not drawn.
    blink_off: bool,
    _blink: Option<Task<()>>,
    keyboard: Keyboard,
    pending_paste: Option<paste::Pending>,
    /// What was typed before the terminal first connects: for a new one
    /// from when it was asked for, for one on a server from when it is
    /// opened here. The viewer keeps what comes after.
    ahead: Option<paste::Ahead>,
    /// The command its new shell runs once it is attached.
    runs_first: Option<String>,
    /// The shim was asked to run a command and hasn't answered.
    running: bool,
    /// It takes the keys without being on screen, so it has no size.
    offstage: bool,
    /// Why files didn't get to the server, until dismissed.
    paste_failed: Option<SharedString>,
    /// Text an input method is composing, drawn at the cursor.
    pub(crate) preedit: Option<Preedit>,
    notice: Option<SharedString>,
    /// Whether it says on screen that the program exited; off where the
    /// host says so itself.
    exit_notice: bool,
    _notice_timer: Option<Task<()>>,
    /// Runs until [`START_GRACE`] passes with no screen; while it does,
    /// "Connecting…" isn't drawn.
    start_grace: Option<Task<()>>,
    _pump: Task<()>,
    /// The `Theme` global's colour revision last applied to `view` and sent to
    /// `viewer`, or `None` when `Theme` was absent.
    last_color_revision: Option<u64>,
    /// Whether the host shows the pane.
    shown: bool,
    /// Hidden past [`PARK_AFTER`]: frames are stopped until the pane is
    /// shown again.
    parked: bool,
    _park: Option<Task<()>>,
}

impl EventEmitter<TerminalPaneEvent> for TerminalPane {}

impl TerminalPane {
    /// Attaches to run `run` of `terminal` in `paths`' channel.
    pub fn open(
        paths: ChannelPaths,
        terminal: TerminalId,
        run: RunSeq,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (wake, pump) = pump(cx);
        let viewer = Viewer::open(paths.clone(), terminal, run, wake);
        Self::with_viewer(
            TerminalEndpoint::local(paths),
            terminal,
            run,
            Some(viewer),
            pump,
            window,
            cx,
        )
    }

    /// Attaches to run `run` of `terminal` through `endpoint`.
    pub fn open_with_endpoint(
        endpoint: TerminalEndpoint,
        terminal: TerminalId,
        run: RunSeq,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Self, String> {
        let (wake, pump) = pump(cx);
        let viewer = endpoint.attach(terminal, run, wake)?;
        // A viewer here takes input before it is attached.
        let ahead = endpoint.is_remote().then(paste::Ahead::default);
        let mut pane = Self::with_viewer(endpoint, terminal, run, Some(viewer), pump, window, cx);
        pane.ahead = ahead;
        Ok(pane)
    }

    /// Mounts a remote terminal directly in suspended state without opening or
    /// attaching an SSH viewer stream. When the host later reaches `Ready`,
    /// [`Self::reconnect_with_endpoint`] attaches the viewer.
    pub fn open_suspended(
        endpoint: TerminalEndpoint,
        terminal: TerminalId,
        run: RunSeq,
        waiting_for_host: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut pane = Self::with_viewer(
            endpoint,
            terminal,
            run,
            None,
            gpui::Task::ready(()),
            window,
            cx,
        );
        pane.ahead = Some(paste::Ahead::default());
        pane.suspended = true;
        pane.needs_reattach = true;
        pane.waiting_for_host = waiting_for_host;
        pane.start_grace = None;
        pane
    }

    /// A pane for a terminal that was asked for and has no ID yet. It
    /// keeps what is typed and pasted for it, off screen until
    /// [`Self::set_offstage`] says otherwise, and gives it to the terminal
    /// it is [started](Self::start) with.
    pub fn awaiting(
        endpoint: TerminalEndpoint,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let pump = gpui::Task::ready(());
        let mut pane = Self::build(endpoint, None, None, pump, window, cx);
        pane.ahead = Some(paste::Ahead::default());
        pane.offstage = true;
        pane
    }

    /// Attaches an [awaiting](Self::awaiting) pane to run `run` of
    /// `terminal`.
    pub fn start(
        &mut self,
        endpoint: TerminalEndpoint,
        terminal: TerminalId,
        run: RunSeq,
        cx: &mut Context<Self>,
    ) {
        self.of = Some((terminal, run));
        self.endpoint = endpoint;
        self.reconnect(cx);
    }

    /// Like [`Self::start`] while the terminal's host is away, as
    /// [`Self::open_suspended`].
    pub fn start_suspended(
        &mut self,
        endpoint: TerminalEndpoint,
        terminal: TerminalId,
        run: RunSeq,
        waiting_for_host: bool,
        cx: &mut Context<Self>,
    ) {
        self.of = Some((terminal, run));
        self.endpoint = endpoint;
        self.suspended = true;
        self.needs_reattach = true;
        self.waiting_for_host = waiting_for_host;
        self.start_grace = None;
        cx.notify();
    }

    /// The terminal couldn't be opened: what was typed for it is dropped,
    /// and what is typed yet goes nowhere.
    pub fn refuse(&mut self, cx: &mut Context<Self>) {
        self.set_host_ended(true, cx);
    }

    /// Types `command` and Enter at the shell's prompt if the shell is there
    /// now with nothing typed; [`TerminalPaneEvent::Ran`] says whether it
    /// was. False if the shim can't be asked.
    pub fn run(&mut self, command: String, wait: Duration, cx: &mut Context<Self>) -> bool {
        let asks = !self.suspended && !self.host_ended && self.ahead.is_none();
        let Some(viewer) = self.viewer.as_ref().filter(|_| asks && !self.running) else {
            return false;
        };
        if viewer.run(command, wait).is_err() {
            return false;
        }
        self.running = true;
        self.view.update(cx, |view, cx| view.follow_live(cx));
        true
    }

    /// Has the new shell this pane is for run `command` once it is at its
    /// first prompt.
    pub fn run_first(&mut self, command: String) {
        self.runs_first = Some(command);
    }

    fn ran(&mut self, ran: Ran, cx: &mut Context<Self>) {
        self.running = false;
        self.runs_first = None;
        cx.emit(TerminalPaneEvent::Ran(ran));
    }

    /// Has the pane only take the keys, or be on screen.
    pub fn set_offstage(&mut self, offstage: bool, cx: &mut Context<Self>) {
        if self.offstage != offstage {
            self.offstage = offstage;
            cx.notify();
        }
    }

    /// Whether anything was typed or pasted for a terminal that takes no
    /// input yet.
    pub fn has_ahead(&self) -> bool {
        self.ahead.as_ref().is_some_and(|ahead| !ahead.is_empty())
    }

    /// The text typed so far for a terminal that takes no input yet.
    pub fn text_ahead(&self) -> String {
        self.ahead
            .as_ref()
            .map(paste::Ahead::text)
            .unwrap_or_default()
    }

    fn with_viewer(
        endpoint: TerminalEndpoint,
        terminal: TerminalId,
        run: RunSeq,
        viewer: Option<Viewer>,
        pump: Task<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(endpoint, Some((terminal, run)), viewer, pump, window, cx)
    }

    fn build(
        endpoint: TerminalEndpoint,
        of: Option<(TerminalId, RunSeq)>,
        viewer: Option<Viewer>,
        pump: Task<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let is_remote = endpoint.is_remote();
        let last_color_revision = cx
            .try_global::<chasm_ui::theme::Theme>()
            .map(|t| t.color_revision);
        let initial_theme = TerminalTheme::in_force(cx);
        let view = cx.new(|cx| {
            let mut view = TerminalView::empty(cx);
            view.set_font(TerminalFont::from_theme(cx), cx);
            view.set_theme(initial_theme, cx);
            view.set_remote_mode(is_remote, cx);
            view.set_takes_input(!is_remote, cx);
            view
        });
        // The config's font, terminal size, and terminal colours are the theme's.
        cx.observe_global::<chasm_ui::theme::Theme>(|pane: &mut Self, cx| {
            let font = TerminalFont::from_theme(cx);
            pane.view.update(cx, |view, cx| view.set_font(font, cx));
            let color_revision = cx
                .try_global::<chasm_ui::theme::Theme>()
                .map(|t| t.color_revision);
            if color_revision != pane.last_color_revision {
                pane.last_color_revision = color_revision;
                let theme = TerminalTheme::in_force(cx);
                pane.set_theme(theme, cx);
            }
        })
        .detach();
        // Host terminal settings (cursor blink, padding colour, Option-as-Meta,
        // copy-on-select): repaint and keep keyboard/blink state in sync.
        cx.observe_global::<TerminalSettings>(|pane: &mut Self, cx| {
            pane.keyboard.option_as_meta = TerminalSettings::get(cx).option_as_meta;
            if !pane.blinks(cx) {
                pane.blink_off = false;
            }
            cx.notify();
        })
        .detach();
        let focus_handle = view.read(cx).focus_handle(cx);
        // Focus moving and the window (de)activating change who owns the
        // terminal, even while the pane isn't rendered.
        cx.on_focus(&focus_handle, window, Self::sync_focus)
            .detach();
        cx.on_blur(&focus_handle, window, Self::sync_focus).detach();
        cx.observe_window_activation(window, Self::sync_focus)
            .detach();
        // A pane closed while composing goes before its blur is seen.
        cx.on_release_in(window, |pane, window, _| {
            if pane.preedit.is_some() {
                chasm_ui::system::discard_composition(window);
            }
        })
        .detach();
        // The view's font and theme change the cell size and the painting.
        cx.observe(&view, |pane: &mut Self, view, cx| {
            if view.read(cx).screen().is_some() {
                pane.start_grace = None;
            }
            cx.notify();
        })
        .detach();
        let start_grace = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(START_GRACE).await;
            this.update(cx, |pane, cx| {
                pane.start_grace = None;
                cx.notify();
            })
            .ok();
        });
        cx.subscribe(&view, Self::view_request).detach();
        let mut keyboard = Keyboard::default();
        keyboard.option_as_meta = TerminalSettings::get(cx).option_as_meta;
        let pane = Self {
            endpoint,
            of,
            viewer,
            view,
            focus_handle,
            find: None,
            status: Status::Connecting,
            last_conn: None,
            host_ended: false,
            suspended: false,
            needs_reattach: false,
            waiting_for_host: false,
            on_reconnect: None,
            send_files: None,
            size: None,
            focused: false,
            blink_off: false,
            _blink: None,
            keyboard,
            pending_paste: None,
            ahead: None,
            runs_first: None,
            running: false,
            offstage: false,
            paste_failed: None,
            preedit: None,
            notice: None,
            exit_notice: true,
            _notice_timer: None,
            start_grace: Some(start_grace),
            _pump: pump,
            last_color_revision,
            shown: true,
            parked: false,
            _park: None,
        };
        pane.send_theme(cx);
        pane
    }

    pub fn view(&self) -> &Entity<TerminalView> {
        &self.view
    }

    /// The heap bytes the pane keeps of its terminal, near enough: the
    /// connection's screen, the view's copy of it and the history the view
    /// fetched. The terminal's own grid and scrollback are the shim's.
    pub fn held_bytes(&self, cx: &App) -> usize {
        let view = self.view.read(cx);
        self.viewer
            .as_ref()
            .map_or(0, |v| v.with_screen(|s| s.map_or(0, Screen::held_bytes)))
            + view.screen.as_ref().map_or(0, Screen::held_bytes)
            + view.scroll.held_bytes()
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// The program's title, once there is a screen.
    pub fn title<'a>(&self, cx: &'a App) -> Option<&'a str> {
        self.view.read(cx).screen().map(|s| s.title.as_str())
    }

    /// Leaves saying that the program exited to the host.
    pub fn hide_exit_notice(&mut self) {
        self.exit_notice = false;
    }

    pub fn set_theme(&mut self, theme: TerminalTheme, cx: &mut Context<Self>) {
        if self.view.read(cx).theme() == &theme {
            return;
        }
        self.view.update(cx, |view, cx| view.set_theme(theme, cx));
        self.send_theme(cx);
    }

    pub fn endpoint(&self) -> &TerminalEndpoint {
        &self.endpoint
    }

    /// Sets whether the host's Index reports that this run has exited or failed.
    pub fn set_host_ended(&mut self, ended: bool, cx: &mut Context<Self>) {
        if self.host_ended != ended {
            self.host_ended = ended;
            if ended {
                self.needs_reattach = false;
                self.waiting_for_host = false;
                self.pending_paste = None;
                self.ahead = None;
                if self.runs_first.is_some() {
                    self.ran(Ran::NotTyped, cx);
                }
            }
            self.sync_mouse(cx);
            if !self.takes_input() {
                self.keyboard.reset();
                self.preedit = None;
            }
            cx.notify();
        }
    }

    /// Returns true when the pane's viewer stream must be reattached once its
    /// remote host is `Ready` again.
    pub fn needs_reattach(&self) -> bool {
        self.needs_reattach || matches!(self.status, Status::Failed(_))
    }

    /// Updates whether the pane is waiting on a host-level reconnect to reach
    /// `Ready` before reattaching its terminal stream.
    pub fn set_waiting_for_host(&mut self, waiting: bool, cx: &mut Context<Self>) {
        if self.waiting_for_host != waiting {
            self.waiting_for_host = waiting;
            cx.notify();
        }
    }

    /// Suspends or resumes a remote terminal pane when the host connection is
    /// disconnected, identity-mismatched, or revoked. Suspending closes the
    /// underlying SSH viewer stream while keeping the last rendered screen.
    /// Never falls back to local.
    pub fn set_suspended(&mut self, suspended: bool, cx: &mut Context<Self>) {
        if self.suspended != suspended {
            self.suspended = suspended;
            if suspended {
                if let Some(viewer) = &self.viewer {
                    viewer.disconnect();
                }
                self.needs_reattach = true;
                if !self.takes_input() {
                    self.keyboard.reset();
                    self.preedit = None;
                }
                if self.pending_paste.is_some() {
                    let why = "Files not sent: the server disconnected".into();
                    self.paste_failed = Some(self.drop_paste(why).into());
                }
                self._blink = None;
                self.blink_off = false;
            }
            self.sync_mouse(cx);
            cx.notify();
        }
    }

    /// Installs an optional host-level reconnect callback invoked when the user
    /// clicks `Reconnect` or presses Enter on a suspended/failed remote
    /// terminal.
    pub fn set_on_reconnect(
        &mut self,
        cb: impl Fn(&mut Window, &mut App) -> Result<ReconnectOutcome, String> + 'static,
    ) {
        self.on_reconnect = Some(std::rc::Rc::new(cb));
    }

    /// Has `send` take the files pasted or dropped here to the terminal's
    /// server, whose paths are then pasted.
    pub fn set_send_files(&mut self, send: impl Fn(Vec<PathBuf>, &mut App) -> Sending + 'static) {
        self.send_files = Some(std::rc::Rc::new(send));
    }

    /// Reattaches using a freshly resolved `endpoint` (for example after host
    /// re-pair or config edit), keeping the verified child identity and screen.
    pub fn reconnect_with_endpoint(&mut self, endpoint: TerminalEndpoint, cx: &mut Context<Self>) {
        if self.host_ended || matches!(self.status, Status::Exited { .. }) {
            return;
        }
        self.endpoint = endpoint;
        self.reconnect(cx);
    }

    fn trigger_reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.host_ended || matches!(self.status, Status::Exited { .. }) {
            return;
        }
        if let Some(cb) = self.on_reconnect.clone() {
            match cb(window, cx) {
                Ok(ReconnectOutcome::Attach(endpoint)) => {
                    self.reconnect_with_endpoint(endpoint, cx)
                }
                Ok(ReconnectOutcome::WaitingForHost) => {
                    self.needs_reattach = true;
                    self.waiting_for_host = true;
                    self.sync_mouse(cx);
                    cx.notify();
                }
                Err(err) => self.show_notice(err, cx),
            }
        } else {
            self.reconnect(cx);
        }
    }

    /// Attaches again to the same run with a new viewer, keeping the last
    /// screen until the new one arrives: after the viewer gave up. The new
    /// viewer keeps the size, theme and focus, and accepts only the child
    /// the old one reached (or performs the initial attach if mounted
    /// suspended).
    pub fn reconnect(&mut self, cx: &mut Context<Self>) {
        if self.host_ended || matches!(self.status, Status::Exited { .. }) {
            return;
        }
        let Some((terminal, run)) = self.of else {
            return;
        };
        let (wake, pump) = pump(cx);
        let viewer = match match &self.viewer {
            Some(prev) => self.endpoint.reattach(prev, terminal, run, wake),
            None => self.endpoint.attach(terminal, run, wake),
        } {
            Ok(viewer) => viewer,
            Err(err) => {
                self.show_notice(format!("couldn't reconnect: {err}"), cx);
                return;
            }
        };
        if self.running {
            self.ran(Ran::Unknown, cx);
        }
        // Dropping the old viewer closes its connection.
        self.viewer = Some(viewer);
        self._pump = pump;
        self.status = Status::Connecting;
        self.suspended = false;
        self.needs_reattach = false;
        self.waiting_for_host = false;
        // Keys held and a composition go on where typing does.
        if !self.takes_input() {
            self.keyboard.reset();
            self.preedit = None;
        }
        self.send_theme(cx);
        if let Some((cols, rows, w, h)) = self.size
            && let Some(viewer) = &self.viewer
        {
            viewer.resize(cols, rows, w, h).ok();
        }
        if let Some(viewer) = &self.viewer {
            viewer.set_focus(self.focused).ok();
        }
        self.sync_mouse(cx);
        cx.notify();
    }

    /// Says whether the host shows the pane. Hidden for [`PARK_AFTER`],
    /// it parks; shown, it takes frames again at once.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if shown == self.shown {
            return;
        }
        self.shown = shown;
        if shown {
            self._park = None;
            if self.parked {
                self.unpark(cx);
            }
            return;
        }
        self._park = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PARK_AFTER).await;
            this.update(cx, |pane, cx| pane.park(cx)).ok();
        }));
    }

    /// Stops frames while hidden, keeping the last screen and where the
    /// view is, and drops what the view holds only to paint. A shim that
    /// can't stop them keeps sending.
    fn park(&mut self, cx: &mut Context<Self>) {
        self._park = None;
        if self.shown || self.parked || !self.takes_input() {
            return;
        }
        // Not attached, the viewer asks once it is.
        let Some(viewer) = &self.viewer else {
            return;
        };
        if let Err(SendError::NotNegotiated(_)) = viewer.set_frames(false) {
            return;
        }
        self.parked = true;
        self._blink = None;
        self.blink_off = false;
        self.view.update(cx, |view, _| view.park());
        if trace::enabled() {
            self.trace("park", cx);
        }
    }

    /// Takes frames again after [`park`](Self::park).
    fn unpark(&mut self, cx: &mut Context<Self>) {
        self.parked = false;
        // Not attached, the viewer asks for none to stop.
        if let Some(viewer) = &self.viewer {
            viewer.set_frames(true).ok();
        }
        self.restart_blink(cx);
    }

    /// Mouse reports and history requests from the view's pointer
    /// handling.
    fn view_request(
        &mut self,
        view: Entity<TerminalView>,
        request: &ViewRequest,
        cx: &mut Context<Self>,
    ) {
        match request {
            ViewRequest::Input(input) => {
                if !self.takes_mouse() {
                    return;
                }
                let Some(viewer) = &self.viewer else {
                    return;
                };
                if let Err(e) = viewer.input(input.clone()) {
                    self.show_notice(format!("not sent: {e}"), cx);
                }
            }
            ViewRequest::History => {
                let Some(viewer) = &self.viewer else {
                    return;
                };
                view.update(cx, |view, _| view.request_history(viewer));
            }
            ViewRequest::OpenLink { target, inverted } => cx.emit(TerminalPaneEvent::OpenLink {
                target: target.clone(),
                inverted: *inverted,
            }),
            ViewRequest::ContextMenu {
                link,
                selection,
                at,
            } => cx.emit(TerminalPaneEvent::ContextMenu {
                link: link.clone(),
                selection: *selection,
                at: *at,
            }),
            ViewRequest::CopyMissing(missing) => {
                cx.emit(TerminalPaneEvent::CopyMissing(*missing));
            }
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            ViewRequest::PastePrimary => self.paste_primary_selection(cx),
        }
    }

    /// Tells the viewer whether the pane has focus in an active window.
    fn sync_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focus_handle.is_focused(window) && window.is_window_active();
        if focused != self.focused {
            self.focused = focused;
            if !focused {
                // Releases and composition go elsewhere now; the input
                // method's composition goes with the preedit, or it would
                // be committed to the input focused next.
                self.keyboard.reset();
                if self.preedit.take().is_some() {
                    chasm_ui::system::discard_composition(window);
                }
            }
            // Remembered by the viewer while it isn't attached.
            if let Some(viewer) = &self.viewer {
                viewer.set_focus(focused).ok();
            }
            self.restart_blink(cx);
            cx.notify();
        }
    }

    /// Whether the cursor blinks: when [`TerminalSettings::cursor_blink`]
    /// says so, or its program asked for a blinking one.
    fn blinks(&self, cx: &gpui::App) -> bool {
        TerminalSettings::get(cx).cursor_blink
            || (self.view.read(cx).screen()).is_some_and(|s| s.cursor.blinking)
    }

    /// Shows the cursor solid, then, while the pane has the keyboard,
    /// blinks it if it [blinks](Self::blinks): half of `TERMINAL_BLINK`
    /// on, half off.
    fn restart_blink(&mut self, cx: &mut Context<Self>) {
        self.blink_off = false;
        if !self.focused || self.parked || cx.reduce_motion() {
            self._blink = None;
            return;
        }
        let half = chasm_ui::tokens::motion::TERMINAL_BLINK / 2;
        self._blink = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(half).await;
                // It stops, solid, while no program is attached; typing
                // starts it again. Asked for or not as it runs, it keeps
                // time to blink once it is.
                let blinking = this.update(cx, |pane, cx| {
                    let ready = matches!(pane.status, Status::Ready(_));
                    let blinks = ready && pane.blinks(cx);
                    if blinks || pane.blink_off {
                        pane.blink_off = blinks && !pane.blink_off;
                        cx.notify();
                    }
                    ready
                });
                if !blinking.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// Sends the theme painted with, not the program's changes to it, so
    /// that a program resetting a colour gets the theme's back. Remembered
    /// by the viewer, so an error only means it isn't sent yet.
    fn send_theme(&self, cx: &App) {
        let Some(viewer) = &self.viewer else {
            return;
        };
        let theme = self.view.read(cx).theme();
        viewer
            .set_theme(
                theme.foreground,
                theme.background,
                theme.cursor,
                Some(theme.ansi),
            )
            .ok();
    }

    /// Takes the viewer's updates: the screen, status, effects and
    /// refusals.
    fn pump(&mut self, cx: &mut Context<Self>) {
        let Some(viewer) = &self.viewer else {
            return;
        };
        let mut updates = self
            .view
            .update(cx, |view, cx| view.take_updates(viewer, cx));
        if trace::enabled() {
            self.trace("pump", cx);
        }
        // The view notifies for the screen; the pane repaints with it.
        let mut reattached = false;
        let next_conn = match &updates.status {
            Status::Ready(attached) => Some(attached.conn),
            _ => None,
        };
        if next_conn != self.last_conn {
            // Where input doesn't outlive the connection, neither do the
            // keys held and the composition.
            let outlives = match &updates.status {
                Status::Ready(attached) => attached.features.contains(Features::NUMBERED_INPUT),
                _ => viewer.takes_input(),
            };
            if self.ahead.is_none() && !outlives {
                self.keyboard.reset();
                self.preedit = None;
            }
            self.last_conn = next_conn;
        }
        if updates.status != self.status {
            reattached = matches!(updates.status, Status::Ready(_));
            self.status = updates.status;
            let ended = match &self.status {
                Status::Exited { .. } => true,
                Status::Failed(failure) => failure.is_final(),
                Status::Connecting | Status::Ready(_) => false,
            };
            if ended {
                self.ahead = None;
                if self.runs_first.is_some() {
                    self.ran(Ran::NotTyped, cx);
                }
            }
            if !self.takes_input() {
                self.pending_paste = None;
            }
            cx.notify();
        }
        if matches!(self.status, Status::Ready(_)) && !self.suspended {
            self.send_ahead(cx);
            if self.ahead.is_none()
                && let Some(command) = self.runs_first.take()
                && !self.run(command, RUN_FIRST_WITHIN, cx)
            {
                self.ran(Ran::NotTyped, cx);
            }
        }
        if let Some(ran) = updates.ran {
            self.ran(ran, cx);
        }
        self.sync_mouse(cx);
        self.find_updates(updates.found.take(), reattached, cx);
        for effect in updates.effects {
            cx.emit(match effect {
                Effect::Bell => TerminalPaneEvent::Bell,
                Effect::Clipboard(text) => TerminalPaneEvent::Clipboard(text),
                Effect::Notify { title, body } => TerminalPaneEvent::Notify { title, body },
            });
        }
        if let Some(refused) = updates.refusals.last() {
            self.show_notice(format!("refused: {refused}"), cx);
        }
    }

    /// Sizes the terminal to the cells that fit, within the shim's limits.
    fn layout(&mut self, geometry: CellGeometry) {
        let cols = geometry.fit.0.clamp(2, MAX_COLS);
        let mut rows = geometry.fit.1.clamp(1, MAX_ROWS);
        if usize::from(cols) * usize::from(rows) > MAX_CELLS {
            rows = (MAX_CELLS / usize::from(cols)) as u16;
        }
        let (mut w, mut h) = geometry.device_cell_size();
        // Pixel sizes are for the whole text area and must fit too.
        if cols.checked_mul(w).is_none() || rows.checked_mul(h).is_none() {
            (w, h) = (0, 0);
        }
        let size = (cols, rows, w, h);
        if self.size != Some(size) {
            self.size = Some(size);
            // Remembered by the viewer while it isn't attached.
            if let Some(viewer) = &self.viewer {
                viewer.resize(cols, rows, w, h).ok();
            }
        }
    }

    fn show_notice(&mut self, text: String, cx: &mut Context<Self>) {
        self.notice = Some(text.into());
        self._notice_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_FOR).await;
            this.update(cx, |pane, cx| {
                pane.notice = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Repaints the pointer's shape for new modifiers: over a program
    /// taking mouse reports, Shift and Option keep the mouse local. GPUI
    /// sends modifier changes only to the focused element and its
    /// ancestors, so the host passes them on to every pane.
    pub fn modifiers_changed(&mut self, cx: &mut Context<Self>) {
        if self.shown && self.view.read(cx).reporting().is_some() {
            cx.notify();
        }
    }

    /// Has `router` say which links open and where.
    pub fn set_link_router(&mut self, router: crate::view::LinkRouter, cx: &mut Context<Self>) {
        self.view
            .update(cx, |view, cx| view.set_link_router(router, cx));
    }

    /// Sets the least space round the grid, which the pane paints.
    pub fn set_padding(&mut self, padding: gpui::Edges<gpui::Rems>, cx: &mut Context<Self>) {
        self.view
            .update(cx, |view, cx| view.set_padding(padding, cx));
    }

    /// Sends `event` to the program while it runs, as the shim supports
    /// it, showing why when it can't be sent. For input the pane doesn't produce itself,
    /// such as a key an app binding took and passes on.
    pub fn send_input(&mut self, event: InputEvent, cx: &mut Context<Self>) {
        if self.takes_input() {
            self.deliver(event, cx);
        }
    }

    /// Sends `event`, showing the live screen again if it was scrolled
    /// back; false if it wasn't sent.
    fn deliver(&mut self, event: InputEvent, cx: &mut Context<Self>) -> bool {
        if self.ahead.is_some() {
            return self.keep_ahead(paste::Held::Input(event), cx);
        }
        if let Some(pending) = &mut self.pending_paste {
            if pending.push(event) {
                return true;
            }
            self.show_notice("Not sent: too much input during a paste".into(), cx);
            return false;
        }
        let Some(viewer) = &self.viewer else {
            return false;
        };
        let events = match viewer.status() {
            Status::Ready(attached) => fit(event, attached.features),
            _ => vec![event],
        };
        for event in events {
            if let Err(e) = viewer.input(event) {
                self.show_notice(format!("not sent: {e}"), cx);
                return false;
            }
        }
        self.view.update(cx, |view, cx| view.follow_live(cx));
        // Typing shows it solid, for a whole phase.
        let was_off = self.blink_off;
        self.restart_blink(cx);
        if was_off {
            cx.notify();
        }
        true
    }

    /// Sends a key event from the keyboard, which forgets presses that
    /// weren't sent.
    fn send_key(&mut self, event: InputEvent, cx: &mut Context<Self>) {
        if !self.deliver(event.clone(), cx) {
            self.keyboard.undelivered(&event);
        }
    }

    /// Whether what is typed reaches the program, now or, kept in order,
    /// once it is connected again. A shim that can't tell what it has gets
    /// only what is typed while connected.
    fn takes_input(&self) -> bool {
        if self.host_ended || matches!(self.status, Status::Exited { .. }) {
            return false;
        }
        self.ahead.is_some() || self.viewer.as_ref().is_some_and(Viewer::takes_input)
    }

    /// Whether the program gets mouse reports: they don't wait for a
    /// connection, so without one the mouse stays local.
    fn takes_mouse(&self) -> bool {
        if self.host_ended || self.suspended || self.needs_reattach || self.ahead.is_some() {
            return false;
        }
        if self.endpoint.is_remote() {
            self.viewer
                .as_ref()
                .is_some_and(|v| matches!(v.status(), Status::Ready(_)))
        } else {
            !matches!(self.status, Status::Exited { .. } | Status::Failed(_))
        }
    }

    fn sync_mouse(&self, cx: &mut Context<Self>) {
        let takes = self.takes_mouse();
        self.view
            .update(cx, |view, cx| view.set_takes_input(takes, cx));
    }

    /// Prints a trace line with the screen's revision.
    fn trace(&self, event: &str, cx: &App) {
        let rev = self.view.read(cx).screen().map_or(0, |s| s.rev);
        trace::line(event, self.view.entity_id(), format_args!("rev={rev}"));
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if cx.has_active_drag() {
            paste::restore_drag_hover(window, cx);
        }
        if trace::enabled() {
            self.trace("key", cx);
        }
        match self.status {
            Status::Failed(_) => {
                if event.keystroke.key == "enter" && !event.keystroke.modifiers.modified() {
                    // After something typed it ends that line too.
                    let types = self.has_ahead()
                        || self.pending_paste.is_some()
                        || (self.viewer.as_ref()).is_some_and(Viewer::input_waiting);
                    if types && let Some(events) = key_events(&event.keystroke) {
                        for event in events {
                            self.send_input(event, cx);
                        }
                    }
                    self.trigger_reconnect(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if !self.takes_input() {
                    return;
                }
            }
            Status::Exited { .. } => return,
            _ if !self.takes_input() => {
                if self.endpoint.is_remote() || self.offstage {
                    cx.stop_propagation();
                }
                return;
            }
            _ => {}
        }
        let capslock = window.capslock().on;
        match self
            .keyboard
            .key_down(&event.keystroke, event.is_held, capslock)
        {
            KeyDown::Send(input) => {
                cx.stop_propagation();
                self.send_key(input, cx);
            }
            KeyDown::TextInput | KeyDown::Ignore => {}
        }
    }

    fn key_up(&mut self, event: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.keyboard.key_up(&event.keystroke) {
            cx.stop_propagation();
            if self.takes_input() {
                self.send_input(input, cx);
            }
        }
    }

    /// Text the platform's text input committed.
    pub(crate) fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.preedit.is_some() {
            // Ends a composition: not the pending key's text.
            self.keyboard.compose();
            self.mark_text(None, window, cx);
        }
        if !self.takes_input() {
            return;
        }
        if let Some(input) = self.keyboard.insert(text) {
            self.send_key(input, cx);
        }
    }

    /// Sets or clears the text being composed.
    pub(crate) fn mark_text(
        &mut self,
        preedit: Option<Preedit>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Nothing composes for a program that can't take it.
        let preedit = preedit.filter(|_| self.takes_input());
        if preedit.is_some() {
            self.keyboard.compose();
            // The composition is drawn at the cursor, on the live screen.
            self.view.update(cx, |view, cx| view.follow_live(cx));
        }
        if self.preedit != preedit {
            self.preedit = preedit;
            window.invalidate_character_coordinates();
            cx.notify();
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        self.paste_clipboard(cx);
    }

    /// Pastes the clipboard, as ⌘V does.
    pub fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Some(read) = paste::clipboard_image(cx) {
            self.paste_image(read, cx);
            return;
        }
        if let Some(item) = chasm_editor::take_clipboard(cx) {
            self.paste_item(item, cx);
        }
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn paste_primary(&mut self, _: &PastePrimary, _: &mut Window, cx: &mut Context<Self>) {
        self.paste_primary_selection(cx);
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn paste_primary_selection(&mut self, cx: &mut Context<Self>) {
        if !self.takes_input() {
            return;
        }
        if let Some(text) = chasm_editor::read_primary_text(cx) {
            self.paste_text(text, cx);
        }
    }

    /// Copies the selection to the clipboard, as ⌘C does.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        self.view.update(cx, |view, cx| view.copy(cx));
    }

    /// Whether text is selected.
    pub fn has_selection(&self, cx: &App) -> bool {
        self.view.read(cx).has_selection()
    }

    /// What is selected: see [`TerminalView::selection`].
    pub fn selection(&self, cx: &App) -> Option<Selection> {
        self.view.read(cx).selection().cloned()
    }

    /// Lets go of the selection: see [`TerminalView::deselect`].
    pub fn deselect(&mut self, selection: &Selection, cx: &mut Context<Self>) {
        (self.view).update(cx, |view, cx| view.deselect(selection, cx));
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn show_selected(&mut self, text: &str, lost: bool, cx: &mut Context<Self>) {
        (self.view).update(cx, |view, cx| view.show_selected(text, lost, cx));
    }

    /// The selection's text: see [`TerminalView::selected_text`].
    pub fn selected_text(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<async_channel::Receiver<SelectedText>> {
        self.view.update(cx, |view, cx| view.selected_text(cx))
    }

    /// Selects the scrollback and the screen.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.view.update(cx, |view, cx| view.select_all(cx));
    }

    fn select_all_action(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all(cx);
    }

    /// Drops the scrollback and the rows above the cursor, whose row
    /// becomes the top one. A program on the alternate screen keeps it.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if !self.takes_input() {
            return;
        }
        let Some(viewer) = &self.viewer else {
            return;
        };
        match viewer.clear() {
            Ok(()) => self.view.update(cx, |view, cx| {
                view.clear_selection();
                view.follow_live(cx);
            }),
            Err(SendError::NotNegotiated(_)) => self.show_notice(
                "This terminal started before Clear existed; a new one can clear".into(),
                cx,
            ),
            Err(e) => self.show_notice(format!("not cleared: {e}"), cx),
        }
    }

    fn scroll_action(&mut self, scroll: &Scroll, _: &mut Window, cx: &mut Context<Self>) {
        let taken = (self.view).update(cx, |view, cx| view.scroll_by_key(*scroll, cx));
        if !taken {
            cx.propagate();
        }
    }

    fn clear_action(&mut self, _: &Clear, _: &mut Window, cx: &mut Context<Self>) {
        self.clear(cx);
    }

    /// Pastes `text`, as ⌘V does: bracketed when the program asked for
    /// it, without touching the clipboard.
    pub fn paste_text(&mut self, text: String, cx: &mut Context<Self>) {
        if !text.is_empty() && self.takes_input() {
            self.send_input(InputEvent::Paste(text), cx);
        }
    }

    /// Types `text` key by key, as if the user had: a newline is Enter.
    pub fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if !self.takes_input() {
            return;
        }
        for c in text.chars() {
            let (key, text) = match c {
                '\n' | '\r' => (Key::Enter, None),
                '\t' => (Key::Tab, None),
                c => (Key::Char(c.to_lowercase().to_string()), Some(c.to_string())),
            };
            for kind in [KeyKind::Press, KeyKind::Release] {
                self.send_input(
                    InputEvent::Key {
                        key: key.clone(),
                        mods: Mods(0),
                        text: text.clone(),
                        kind,
                        shifted_key: None,
                        base_layout_key: None,
                    },
                    cx,
                );
            }
        }
    }

    /// Whether it says "Connecting…" over a terminal with no screen yet:
    /// not before [`START_GRACE`] passes.
    fn connecting_label(&self, cx: &App) -> bool {
        matches!(self.status, Status::Connecting)
            && self.view.read(cx).screen().is_none()
            && self.start_grace.is_none()
    }

    /// What to draw over the screen, if anything.
    fn overlay(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.host_ended && !self.exit_notice {
            return None;
        }
        let has_screen = self.view.read(cx).screen().is_some();
        let is_remote = self.endpoint.is_remote();
        let show_reconnect = !self.host_ended
            && (self.suspended
                || self.needs_reattach
                || matches!(self.status, Status::Failed(_))
                || (is_remote && has_screen && matches!(self.status, Status::Connecting)));
        let blocked = !self.takes_input();
        let reconnecting = || -> SharedString {
            if blocked {
                "Disconnected · reconnecting… (input blocked)".into()
            } else {
                "Disconnected · reconnecting…".into()
            }
        };
        let text: SharedString = if self.suspended && !self.waiting_for_host {
            if blocked {
                "Disconnected · input blocked".into()
            } else {
                "Disconnected".into()
            }
        } else if self.suspended || self.needs_reattach {
            reconnecting()
        } else {
            match &self.status {
                Status::Connecting if !has_screen => {
                    if !self.connecting_label(cx) {
                        return None;
                    }
                    return Some(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(color::muted())
                            .child("Connecting…"),
                    );
                }
                Status::Connecting if is_remote => reconnecting(),
                Status::Connecting => "Reconnecting…".into(),
                Status::Ready(_) => {
                    let sending = || Some(self.pending_paste.as_ref()?.sending()?.into());
                    (self.notice.clone().or_else(sending)).or_else(|| self.paste_failed.clone())?
                }
                Status::Exited { .. } if !self.exit_notice => return None,
                Status::Exited { status, signal } => match (status, signal) {
                    (_, Some(signal)) => format!("Exited: killed by signal {signal}").into(),
                    (Some(status), None) => format!("Exited with status {status}").into(),
                    (None, None) => "Exited".into(),
                },
                Status::Failed(failure) if blocked => {
                    format!("{failure}. Input is blocked.").into()
                }
                Status::Failed(failure) => format!("{failure}.").into(),
            }
        };
        let fg = if (self.suspended && !self.waiting_for_host)
            || matches!(self.status, Status::Failed(_))
        {
            color::fail()
        } else if self.waiting_for_host
            || self.needs_reattach
            || (is_remote && has_screen && matches!(self.status, Status::Connecting))
        {
            color::wait()
        } else {
            match &self.status {
                Status::Exited {
                    status: Some(0), ..
                } => color::muted(),
                Status::Exited { .. } => color::wait(),
                _ => color::text(),
            }
        };
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .debug_selector(|| id.into())
                .flex_none()
                .px(space::S8)
                .py(space::S2)
                .rounded(radius::R5)
                .border_1()
                .border_color(color::edge())
                .bg(color::panel2())
                .cursor_pointer()
                .ty(ty::LABEL)
                .text_color(color::text())
                .hover(|s| s.bg(color::hover()))
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(label)
        };
        let reconnect_btn = show_reconnect.then(|| {
            button("terminal-reconnect", "Reconnect").on_click(cx.listener(
                |this, _, window, cx| {
                    cx.stop_propagation();
                    this.trigger_reconnect(window, cx);
                },
            ))
        });
        let sending = matches!(self.status, Status::Ready(_))
            && (self.pending_paste.as_ref()).is_some_and(|p| p.sending().is_some());
        let failed = matches!(self.status, Status::Ready(_))
            && !show_reconnect
            && !sending
            && self.notice.is_none()
            && self.paste_failed.is_some();
        let dismiss_btn = failed.then(|| {
            button("terminal-dismiss-paste", "Dismiss").on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.paste_failed = None;
                cx.notify();
            }))
        });
        // The whole reason, on as many lines as it takes.
        let text = div().flex_1().min_w_0().child(text);
        let text = match failed {
            true => text.text_color(color::fail()),
            false => text.truncate(),
        };
        let cancel_btn = (sending && !show_reconnect).then(|| {
            button("terminal-cancel-paste", "Cancel").on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.cancel_paste(cx);
            }))
        });
        Some(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap(space::S8)
                .bg(color::alpha(color::panel(), 0.94))
                .border_t(border::HAIRLINE)
                .border_color(color::edge())
                .ty(ty::LABEL)
                .text_color(fg)
                .child(text)
                .children(reconnect_btn)
                .children(cancel_btn)
                .children(dismiss_btn),
        )
    }
}

/// A viewer's wake, and the task it wakes to take the viewer's updates on
/// the main thread, once per batch.
fn pump(cx: &mut Context<TerminalPane>) -> (impl Fn() + Send + Sync + 'static, Task<()>) {
    // One pending wake is enough: the pump takes everything that changed.
    let (wake, woken) = async_channel::bounded::<()>(1);
    // The deterministic scheduler cannot receive wakes from the viewer's
    // OS thread. Tests with a connected viewer pump its updates explicitly.
    // `is_test` alone would also stop headless demos, which run on gpui's
    // test platform and need the wakes.
    if cfg!(any(test, feature = "test-support")) && cx.is_test() {
        woken.close();
    }
    let task = cx.spawn(async move |this, cx| {
        while woken.recv().await.is_ok() {
            if this.update(cx, |pane, cx| pane.pump(cx)).is_err() {
                return;
            }
        }
    });
    (
        move || {
            let _ = wake.try_send(());
        },
        task,
    )
}

impl Focusable for TerminalPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TerminalPane {
    /// `el` with the focus, the keys and the actions of the terminal.
    fn takes_keys<E: InteractiveElement>(&self, el: E, cx: &mut Context<Self>) -> E {
        let el = el
            .track_focus(&self.focus_handle)
            .key_context(KEY_CONTEXT)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all_action))
            .on_action(cx.listener(Self::clear_action))
            .on_action(cx.listener(Self::scroll_action));
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let el = el.on_action(cx.listener(Self::paste_primary));
        el
    }
}

impl Render for TerminalPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Focus given before the pane first rendered.
        self.sync_focus(window, cx);
        let pane = cx.entity().downgrade();
        let pane_handle = pane.clone();
        if self.offstage {
            return self
                .takes_keys(div().absolute().size_0(), cx)
                .child(ime_layer(
                    pane_handle,
                    self.view.clone(),
                    self.focus_handle.clone(),
                    self.preedit.clone(),
                ))
                .into_any_element();
        }
        let element = TerminalElement::new(self.view.clone(), self.focused)
            .blink_off(self.blink_off)
            .on_layout(move |geometry, _, cx| {
                pane.update(cx, |pane, _| pane.layout(geometry)).ok();
            });
        let terminal = self.takes_keys(pointer::pane_listeners(div(), &self.view), cx);
        let terminal = terminal
            .on_drag_move(paste::file_drag)
            .on_drop(cx.listener(Self::drop_paths))
            .on_action(cx.listener(Self::open_find))
            .relative()
            .size_full()
            .child(element)
            .child(ime_layer(
                pane_handle,
                self.view.clone(),
                self.focus_handle.clone(),
                self.preedit.clone(),
            ))
            .children(self.overlay(cx))
            .children(pointer::link_hint(&self.view, cx));
        // The find bar is beside the terminal's element, not in it, so its
        // keys and pointer never reach the program.
        div()
            .relative()
            .size_full()
            .child(terminal)
            .children(self.render_find(window, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
