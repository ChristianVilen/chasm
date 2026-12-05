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
//! painted, and takes ownership of size and theme when it gains focus. The
//! viewer remembers all three and restores them when it reconnects to the
//! run. Status (connecting, exited, failed) and refusals are drawn over the
//! last screen without changing the grid's size.

use std::time::Duration;

use chasm_client::terminal::{Status, Viewer};
use chasm_core::channel::ChannelPaths;
use chasm_model::{RunSeq, TerminalId};
use chasm_shim_protocol::{Effect, InputEvent, Key, Mods};
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, Modifiers, ParentElement, Render, SharedString, Styled, Task,
    Window, div, rgb, rgba,
};

use crate::element::TerminalElement;
use crate::geometry::CellGeometry;
use crate::theme::TerminalTheme;
use crate::view::TerminalView;

/// How long a refusal or unsent input stays on screen.
const NOTICE_FOR: Duration = Duration::from_secs(4);

// The largest terminal a shim accepts.
const MAX_COLS: u16 = 1000;
const MAX_ROWS: u16 = 1000;
const MAX_CELLS: usize = 100_000;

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
}

/// The terminal size asked for: columns, rows, and the cell's size in
/// device pixels.
type Size = (u16, u16, u16, u16);

/// A live view of one terminal run.
pub struct TerminalPane {
    paths: ChannelPaths,
    terminal: TerminalId,
    run: RunSeq,
    viewer: Viewer,
    view: Entity<TerminalView>,
    focus_handle: FocusHandle,
    status: Status,
    size: Option<Size>,
    /// Whether the pane has focus in an active window, as last told to
    /// the viewer.
    focused: bool,
    notice: Option<SharedString>,
    _notice_timer: Option<Task<()>>,
    _pump: Task<()>,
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
        let view = cx.new(TerminalView::empty);
        let focus_handle = view.read(cx).focus_handle(cx);
        // Focus moving and the window (de)activating change who owns the
        // terminal, even while the pane isn't rendered.
        cx.on_focus(&focus_handle, window, Self::sync_focus)
            .detach();
        cx.on_blur(&focus_handle, window, Self::sync_focus).detach();
        cx.observe_window_activation(window, Self::sync_focus)
            .detach();
        // The view's font and theme change the cell size and the painting.
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        let (wake, pump) = pump(cx);
        let viewer = Viewer::open(paths.clone(), terminal, run, wake);
        let pane = Self {
            paths,
            terminal,
            run,
            viewer,
            view,
            focus_handle,
            status: Status::Connecting,
            size: None,
            focused: false,
            notice: None,
            _notice_timer: None,
            _pump: pump,
        };
        pane.send_theme(cx);
        pane
    }

    pub fn view(&self) -> &Entity<TerminalView> {
        &self.view
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// The program's title, once there is a screen.
    pub fn title<'a>(&self, cx: &'a App) -> Option<&'a str> {
        self.view.read(cx).screen().map(|s| s.title.as_str())
    }

    pub fn set_theme(&mut self, theme: TerminalTheme, cx: &mut Context<Self>) {
        self.view.update(cx, |view, cx| view.set_theme(theme, cx));
        self.send_theme(cx);
    }

    /// Attaches again to the same run with a new viewer, keeping the last
    /// screen until the new one arrives: after the viewer gave up. The new
    /// viewer keeps the size, theme and focus, and accepts only the child
    /// the old one reached.
    pub fn reconnect(&mut self, cx: &mut Context<Self>) {
        let (wake, pump) = pump(cx);
        let viewer = (self.viewer).reopen(self.paths.clone(), self.terminal, self.run, wake);
        // Dropping the old viewer closes its connection.
        self.viewer = viewer;
        self._pump = pump;
        self.status = Status::Connecting;
        cx.notify();
    }

    /// Tells the viewer whether the pane has focus in an active window.
    fn sync_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focus_handle.is_focused(window) && window.is_window_active();
        if focused != self.focused {
            self.focused = focused;
            // Remembered by the viewer while it isn't attached.
            self.viewer.set_focus(focused).ok();
            cx.notify();
        }
    }

    /// Sends the theme painted with, not the program's changes to it, so
    /// that a program resetting a colour gets the theme's back. Remembered
    /// by the viewer, so an error only means it isn't sent yet.
    fn send_theme(&self, cx: &App) {
        let theme = self.view.read(cx).theme();
        self.viewer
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
        let viewer = &self.viewer;
        let updates = self
            .view
            .update(cx, |view, cx| view.take_updates(viewer, cx));
        if updates.status != self.status || updates.screen_changed {
            self.status = updates.status;
            cx.notify();
        }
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
            self.viewer.resize(cols, rows, w, h).ok();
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

    /// Minimal typing: printable text, Enter, Backspace, Tab and
    /// Ctrl-letter.
    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let m = keystroke.modifiers;
        if m.platform || m.function {
            return;
        }
        match self.status {
            Status::Failed(_) => {
                if keystroke.key == "enter" {
                    self.reconnect(cx);
                    cx.stop_propagation();
                }
                return;
            }
            Status::Exited { .. } => return,
            _ => {}
        }
        // gpui names some keys; the protocol's are characters.
        let key = match keystroke.key.as_str() {
            "space" => " ",
            key => key,
        };
        let input = match key {
            "enter" => InputEvent::key(Key::Enter, mods(m), None),
            "backspace" => InputEvent::key(Key::Backspace, mods(m), None),
            "tab" => InputEvent::key(Key::Tab, mods(m), None),
            _ if m.control && key.len() == 1 => {
                InputEvent::key(Key::Char(key.into()), mods(m), None)
            }
            _ => match &keystroke.key_char {
                Some(text) if !m.control => {
                    InputEvent::key(Key::Char(key.into()), mods(m), Some(text.clone()))
                }
                _ => return,
            },
        };
        cx.stop_propagation();
        if let Err(e) = self.viewer.input(input) {
            self.show_notice(format!("not sent: {e}"), cx);
        }
    }

    /// What to draw over the screen, if anything.
    fn overlay(&self, cx: &App) -> Option<gpui::Div> {
        let has_screen = self.view.read(cx).screen().is_some();
        let text: SharedString = match &self.status {
            Status::Connecting if !has_screen => {
                return Some(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(rgb(0x8a8a8a))
                        .child("Connecting…"),
                );
            }
            Status::Connecting => "Reconnecting…".into(),
            Status::Ready(_) => self.notice.clone()?,
            Status::Exited { status, signal } => match (status, signal) {
                (_, Some(signal)) => format!("Exited: killed by signal {signal}").into(),
                (Some(status), None) => format!("Exited with status {status}").into(),
                (None, None) => "Exited".into(),
            },
            Status::Failed(failure) => format!("{failure}. Press Enter to reconnect.").into(),
        };
        let color = match &self.status {
            Status::Failed(_) => rgb(0xf14c4c),
            Status::Exited {
                status: Some(0), ..
            } => rgb(0x9a9a9a),
            Status::Exited { .. } => rgb(0xe5e510),
            _ => rgb(0xd4d4d4),
        };
        Some(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .px_2()
                .py_1()
                .bg(rgba(0x000000d0))
                .border_t_1()
                .border_color(rgb(0x3a3a3a))
                .text_sm()
                .text_color(color)
                .child(text),
        )
    }
}

/// A viewer's wake, and the task it wakes to take the viewer's updates on
/// the main thread, once per batch.
fn pump(cx: &mut Context<TerminalPane>) -> (impl Fn() + Send + Sync + 'static, Task<()>) {
    // One pending wake is enough: the pump takes everything that changed.
    let (wake, woken) = async_channel::bounded::<()>(1);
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

fn mods(m: Modifiers) -> Mods {
    let mut bits = 0;
    for (on, bit) in [
        (m.shift, Mods::SHIFT),
        (m.alt, Mods::ALT),
        (m.control, Mods::CTRL),
    ] {
        if on {
            bits |= bit;
        }
    }
    Mods(bits)
}

impl Focusable for TerminalPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Focus given before the pane first rendered.
        self.sync_focus(window, cx);
        let pane = cx.entity().downgrade();
        let element = TerminalElement::new(self.view.clone(), self.focused).on_layout(
            move |geometry, _, cx| {
                pane.update(cx, |pane, _| pane.layout(geometry)).ok();
            },
        );
        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::key_down))
            .relative()
            .size_full()
            .child(element)
            .children(self.overlay(cx))
    }
}
