//! Mouse and trackpad on a terminal view: reports to the program, local
//! selection, scrollback and hyperlinks.
//!
//! A button press picks who gets the whole gesture, through its release:
//!
//! 1. ⌘ on a link, an OSC 8 one or a plain URL in the text (see
//!    [`crate::links`]), with an `http`, `https` or `file` URI opens it on
//!    release over the same link, even when the program asked for mouse
//!    reports. Holding ⌘ underlines the whole link and shows a pointing
//!    hand. A right click on a link asks for its menu (open, copy) unless
//!    the program has the mouse and ⌘, Shift and Option are up.
//! 2. When the program asked for mouse reports and the view shows the live
//!    screen, the program gets presses, releases and motion as cells, for
//!    the shim to encode. Shift or Option keeps the gesture local.
//! 3. Otherwise the left button selects: drag for cells, double-click for
//!    words, triple-click for lines. Dragging past the top or bottom edge
//!    scrolls.
//!
//! The wheel goes to the program when it can take input, the view is
//! live, no selection is being dragged, neither Shift nor Option is held,
//! and the program asked for mouse reports or, on the alternate screen,
//! for alternate scroll (the shim sends it arrow keys). Otherwise it
//! scrolls through the primary screen's history. A program that exited,
//! or whose connection failed, gets no mouse reports.

use std::ops::Range;
use std::time::Duration;

use chasm_shim_protocol::{Button, InputEvent, Modes, MouseKind};
use chasm_ui::tokens::ty::{self, Typed};
use chasm_ui::tokens::{border, color};
use gpui::{
    App, Context, CursorStyle, DispatchPhase, Div, Entity, Focusable, Hitbox, InteractiveElement,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, ScrollDelta, ScrollEvent, SharedString, Styled, Task, TouchPhase, Window, actions, div,
    point, px,
};

use crate::geometry::CellGeometry;
use crate::keyboard::{KEY_CONTEXT, mods};
use crate::links::{self, Link};
use crate::selection::{Mode, Point as SelectionPoint, Selection};
use crate::view::{TerminalView, ViewRequest};

actions!(
    terminal,
    [
        /// Copies the selection to the clipboard.
        Copy
    ]
);

/// How often dragging past an edge scrolls.
const AUTOSCROLL_EVERY: Duration = Duration::from_millis(50);
/// Lines a wheel notch scrolls through history.
const LINES_PER_NOTCH: f32 = 3.;
/// Wheel reports sent for one scroll event at most.
const MAX_REPORTS: i32 = 10;

#[derive(Debug, Default)]
enum Gesture {
    #[default]
    None,
    /// The program gets this button's motion and release.
    Report {
        button: Button,
        cell: (u16, u16),
    },
    Select,
    /// ⌘ pressed on this link.
    Link(Link),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    /// To the program: both axes as mouse reports, or only vertical steps
    /// for alternate scroll, which the shim sends as arrow keys.
    Program {
        horizontal: bool,
    },
    History,
}

/// Pointer state a view keeps between events.
#[derive(Default)]
pub struct Pointer {
    gesture: Gesture,
    /// Scrolled pixels not yet a whole line, and where they go.
    scrolled: Point<f32>,
    route: Option<Route>,
    /// The last cell buttonless motion was reported in.
    motion_cell: Option<(u16, u16)>,
    /// The link under the pointer while ⌘ is held.
    pub hover: Option<Link>,
    /// Lines to scroll per tick while dragging past an edge, towards
    /// history when positive.
    autoscroll_lines: i64,
    autoscroll: Option<Task<()>>,
    last_position: Point<Pixels>,
}

impl Pointer {
    /// Forgets a gesture in progress.
    pub fn cancel(&mut self) {
        self.gesture = Gesture::None;
        self.autoscroll = None;
        self.autoscroll_lines = 0;
        self.motion_cell = None;
        self.scrolled = Point::default();
    }
}

/// Cells of a displayed row: the row and the columns.
pub(crate) type RowCells = (usize, Range<usize>);

/// A cell under the pointer, clamped to the grid.
#[derive(Clone, Copy, Debug)]
struct Hit {
    col: usize,
    row: usize,
    /// The column boundary nearest the pointer.
    boundary: usize,
}

impl Hit {
    fn cell(self) -> (u16, u16) {
        (self.col as u16, self.row as u16)
    }
}

fn button(b: MouseButton) -> Option<Button> {
    match b {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::Right => Some(Button::Right),
        MouseButton::Navigate(_) => None,
    }
}

/// Shift or Option: the user wants the gesture, not the program.
fn local_override(m: Modifiers) -> bool {
    m.shift || m.alt
}

/// Where the wheel goes, given whether the program may have it (`open`:
/// it takes input and nothing keeps the wheel local) and its `modes` on
/// the screen shown: to the program when it asked for mouse reports, or
/// for alternate scroll on the alternate screen; else to history.
fn wheel_route(open: bool, modes: Option<Modes>, alt_screen: bool) -> Route {
    match modes {
        Some(m) if open && m.intersects(Modes::MOUSE_ANY) => Route::Program { horizontal: true },
        Some(m) if open && alt_screen && m.contains(Modes::ALTERNATE_SCROLL) => {
            Route::Program { horizontal: false }
        }
        _ => Route::History,
    }
}

/// Adds what a pane's focused element handles for its view: ⌘C, and ⌘
/// pressed or released over a link.
pub fn pane_listeners(div: Div, view: &Entity<TerminalView>) -> Div {
    let copy = view.clone();
    let hover = view.clone();
    div.key_context(KEY_CONTEXT)
        .on_action(move |_: &Copy, _, cx| copy.update(cx, |view, cx| view.copy(cx)))
        .on_modifiers_changed(move |event, window, cx| {
            let position = window.mouse_position();
            hover.update(cx, |view, cx| {
                view.update_hover(position, event.modifiers, cx);
            });
        })
}

/// The URL of the link under the pointer while ⌘ is held, to draw in a
/// corner of the pane, as a browser shows where a link goes.
pub fn link_hint(view: &Entity<TerminalView>, cx: &App) -> Option<Div> {
    let link = view.read(cx).pointer.hover.as_ref()?;
    Some(
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .max_w_full()
            .px_2()
            .py_0p5()
            .bg(color::alpha(color::panel(), 0.94))
            .border_t(border::HAIRLINE)
            .border_r(border::HAIRLINE)
            .border_color(color::edge())
            .ty(ty::LABEL)
            .text_color(color::text())
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(SharedString::from(link.uri.clone())),
    )
}

/// Registers the pointer listeners of `view`'s element, painted in
/// `hitbox` with `geometry`. Called while painting.
pub fn paint(
    view: &Entity<TerminalView>,
    hitbox: &Hitbox,
    geometry: CellGeometry,
    window: &mut Window,
    cx: &mut App,
) {
    let state = view.read(cx);
    let style = if state.pointer.hover.is_some() {
        CursorStyle::PointingHand
    } else if state.reporting().is_some() && !local_override(window.modifiers()) {
        CursorStyle::Arrow
    } else {
        CursorStyle::IBeam
    };
    window.set_cursor_style(style, hitbox);

    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            let focus = view.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            if view.update(cx, |view, cx| view.mouse_down(event, &geometry, cx)) {
                window.capture_pointer(hitbox.id);
                cx.stop_propagation();
            }
        }
    });
    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let hovered = hitbox.is_hovered(window);
            view.update(cx, |view, cx| {
                view.mouse_move(event, hovered, &geometry, cx);
            });
        }
    });
    window.on_mouse_event({
        let view = view.clone();
        move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            view.update(cx, |view, cx| view.mouse_up(event, &geometry, cx));
        }
    });
    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                return;
            }
            view.update(cx, |view, cx| view.scroll_wheel(event, &geometry, cx));
            cx.stop_propagation();
        }
    });
}

impl TerminalView {
    /// The program's modes, when it gets mouse reports.
    pub(crate) fn reporting(&self) -> Option<Modes> {
        let modes = self.screen()?.modes?;
        (self.takes_input && self.is_live() && modes.intersects(Modes::MOUSE_ANY)).then_some(modes)
    }

    fn hit(&self, g: &CellGeometry, position: Point<Pixels>) -> Option<Hit> {
        let screen = self.screen()?;
        let cols = usize::from(screen.size.0);
        let rows = screen.rows.len();
        if cols == 0 || rows == 0 {
            return None;
        }
        let at = point(position.x.max(g.col_x(0)), position.y.max(g.row_y(0)));
        let (col, row) = g.cell_at(at)?;
        let (boundary, _) = g.cell_at(at + point(g.cell_size().width / 2., px(0.)))?;
        Some(Hit {
            col: col.min(cols - 1),
            row: row.min(rows - 1),
            boundary: boundary.min(cols),
        })
    }

    /// The openable link on the displayed cell at `position`, which must
    /// be inside the grid: a press, release or hover beside an edge link
    /// isn't on it. An OSC 8 link wins over a URL in the text.
    fn link_at(&self, g: &CellGeometry, position: Point<Pixels>) -> Option<Link> {
        let screen = self.screen()?;
        let (col, r) = g.cell_at(position)?;
        if col >= usize::from(screen.size.0) || r >= screen.rows.len() {
            return None;
        }
        let (line, row, rowlinks) = self.display_row(r)?;
        let link = match row.cells.get(col)?.link {
            Some(id) => self.hyperlink(rowlinks.get(&id)?, screen.rows.len()),
            None => {
                let rows = |l| self.scroll.row(screen, l).map(|(row, _)| row);
                let (joined, hit) = links::wrapped_rows(line, rows)?;
                links::url_at(&joined, hit, col)?
            }
        };
        links::openable(&link.uri).then_some(link)
    }

    /// The cells of an OSC 8 link, `uri`, on the first `rows` displayed
    /// rows.
    fn hyperlink(&self, uri: &str, rows: usize) -> Link {
        let mut spans = Vec::new();
        for r in 0..rows {
            let Some((line, row, rowlinks)) = self.display_row(r) else {
                continue;
            };
            let mut start = None;
            for c in 0..=row.cells.len() {
                let on = row
                    .cells
                    .get(c)
                    .and_then(|cell| rowlinks.get(&cell.link?))
                    .is_some_and(|u| u == uri);
                match (on, start) {
                    (true, None) => start = Some(c),
                    (false, Some(s)) => {
                        spans.push((line, s..c));
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        Link {
            uri: uri.to_owned(),
            spans,
        }
    }

    /// Ends the pointer gesture without its release event, releasing a
    /// button reported to the program so that it isn't left held.
    pub(crate) fn cancel_pointer(&mut self, cx: &mut Context<Self>) {
        if let Gesture::Report { button, cell } = self.pointer.gesture
            && self.reporting().is_some()
        {
            let size = self.screen().map_or((1, 1), |s| s.size);
            let cell = (
                cell.0.min(size.0.saturating_sub(1)),
                cell.1.min(size.1.saturating_sub(1)),
            );
            cx.emit(self.report(button, MouseKind::Release, cell, Modifiers::default()));
        }
        self.pointer.cancel();
    }

    fn report(
        &self,
        button: Button,
        kind: MouseKind,
        cell: (u16, u16),
        m: Modifiers,
    ) -> ViewRequest {
        ViewRequest::Input(InputEvent::Mouse {
            col: cell.0,
            row: cell.1,
            button,
            kind,
            mods: mods(m),
        })
    }

    /// Returns whether the view takes the gesture.
    fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        g: &CellGeometry,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(hit) = self.hit(g, event.position) else {
            return false;
        };
        let m = event.modifiers;
        // One gesture at a time. A press of the button that started it
        // means its release was lost (say, to another window).
        let started_by = match &self.pointer.gesture {
            Gesture::None => None,
            Gesture::Report { button: b, .. } => Some(*b),
            Gesture::Select | Gesture::Link(_) => Some(Button::Left),
        };
        match started_by {
            None => {}
            Some(b) if button(event.button) == Some(b) => self.cancel_pointer(cx),
            Some(_) => return false,
        }
        self.pointer.last_position = event.position;
        if m.platform
            && event.button == MouseButton::Left
            && let Some(link) = self.link_at(g, event.position)
        {
            self.pointer.gesture = Gesture::Link(link);
            return true;
        }
        if event.button == MouseButton::Right
            && (self.reporting().is_none() || m.platform || local_override(m))
            && let Some(link) = self.link_at(g, event.position)
        {
            cx.emit(ViewRequest::LinkMenu {
                uri: link.uri,
                at: event.position,
            });
            return true;
        }
        if self.reporting().is_some()
            && !local_override(m)
            && let Some(button) = button(event.button)
        {
            self.clear_selection();
            self.pointer.gesture = Gesture::Report {
                button,
                cell: hit.cell(),
            };
            cx.emit(self.report(button, MouseKind::Press, hit.cell(), m));
            cx.notify();
            return true;
        }
        if event.button != MouseButton::Left {
            return false;
        }
        let Some(screen) = self.screen() else {
            return false;
        };
        let Some(line) = self.scroll.line(screen, hit.row) else {
            return false;
        };
        let mode = match event.click_count {
            0 | 1 => Mode::Cells,
            2 => Mode::Words,
            _ => Mode::Lines,
        };
        let cols = usize::from(screen.size.0);
        let at = SelectionPoint {
            line,
            col: hit.boundary,
        };
        let scroll = &self.scroll;
        let rows = |l| scroll.row(screen, l).map(|(row, _)| row);
        let selection = Selection::new(mode, at, hit.col, cols, rows);
        self.clear_selection();
        self.selection = Some(selection);
        self.pointer.gesture = Gesture::Select;
        cx.notify();
        true
    }

    fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        hovered: bool,
        g: &CellGeometry,
        cx: &mut Context<Self>,
    ) {
        self.pointer.last_position = event.position;
        match &self.pointer.gesture {
            Gesture::Report { button, cell } => {
                let (button, cell) = (*button, *cell);
                let drag = Modes::MOUSE_DRAG | Modes::MOUSE_MOTION;
                if let (Some(modes), Some(hit)) = (self.reporting(), self.hit(g, event.position))
                    && modes.intersects(drag)
                    && hit.cell() != cell
                {
                    self.pointer.gesture = Gesture::Report {
                        button,
                        cell: hit.cell(),
                    };
                    cx.emit(self.report(button, MouseKind::Motion, hit.cell(), event.modifiers));
                }
            }
            Gesture::Select => {
                self.extend_selection(event.position, g);
                let top = g.row_y(0);
                let rows = self.screen().map_or(0, |s| s.rows.len());
                let bottom = g.row_y(rows);
                let cell = f32::from(g.cell_size().height).max(1.);
                let lines = if event.position.y < top {
                    1 + (f32::from(top - event.position.y) / cell) as i64
                } else if event.position.y > bottom {
                    -1 - (f32::from(event.position.y - bottom) / cell) as i64
                } else {
                    0
                };
                self.set_autoscroll(lines, cx);
                cx.notify();
            }
            Gesture::Link(_) => {}
            Gesture::None => {
                self.update_hover(event.position, event.modifiers, cx);
                if !hovered || local_override(event.modifiers) || event.pressed_button.is_some() {
                    return;
                }
                if let (Some(modes), Some(hit)) = (self.reporting(), self.hit(g, event.position))
                    && modes.contains(Modes::MOUSE_MOTION)
                    && self.pointer.motion_cell != Some(hit.cell())
                {
                    self.pointer.motion_cell = Some(hit.cell());
                    cx.emit(self.report(
                        Button::None,
                        MouseKind::Motion,
                        hit.cell(),
                        event.modifiers,
                    ));
                }
            }
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, g: &CellGeometry, cx: &mut Context<Self>) {
        // Only the button that started a local gesture ends it.
        if matches!(self.pointer.gesture, Gesture::Select | Gesture::Link(_))
            && event.button != MouseButton::Left
        {
            return;
        }
        match std::mem::take(&mut self.pointer.gesture) {
            Gesture::None => {}
            Gesture::Report { button: b, cell } => {
                if button(event.button) != Some(b) {
                    self.pointer.gesture = Gesture::Report { button: b, cell };
                    return;
                }
                let cell = self.hit(g, event.position).map_or(cell, Hit::cell);
                cx.emit(self.report(b, MouseKind::Release, cell, event.modifiers));
            }
            Gesture::Select => {
                self.set_autoscroll(0, cx);
                if self.selection.as_ref().is_some_and(Selection::is_empty) {
                    self.clear_selection();
                }
                cx.notify();
            }
            Gesture::Link(link) => {
                if self.link_at(g, event.position).as_ref() == Some(&link) {
                    cx.emit(ViewRequest::OpenLink(link.uri));
                }
            }
        }
    }

    fn scroll_wheel(&mut self, event: &ScrollEvent, g: &CellGeometry, cx: &mut Context<Self>) {
        if event.touch_phase == TouchPhase::Started {
            self.pointer.scrolled = Point::default();
        }
        let local = !self.is_live()
            || matches!(self.pointer.gesture, Gesture::Select)
            || local_override(event.modifiers);
        let route = match self.screen() {
            Some(screen) => {
                wheel_route(self.takes_input && !local, screen.modes, screen.alt_screen)
            }
            None => Route::History,
        };
        if self.pointer.route != Some(route) {
            self.pointer.route = Some(route);
            self.pointer.scrolled = Point::default();
        }
        let cell = g.cell_size();
        // Lines are cells on either axis.
        let delta = match event.delta {
            ScrollDelta::Lines(l) => point(cell.width * l.x, cell.height * l.y),
            ScrollDelta::Pixels(p) => p,
        };
        let scrolled = &mut self.pointer.scrolled;
        scrolled.y += f32::from(delta.y);
        scrolled.x += f32::from(delta.x);
        let step = |acc: &mut f32, size: Pixels| {
            let size = f32::from(size).max(1.);
            let lines = (*acc / size).trunc();
            *acc -= lines * size;
            lines as i32
        };
        let lines = step(&mut scrolled.y, cell.height);
        let columns = step(&mut scrolled.x, cell.width);
        match route {
            Route::Program { horizontal } => {
                let Some(hit) = self.hit(g, event.position) else {
                    return;
                };
                let columns = if horizontal { columns } else { 0 };
                let vertical = (lines, Button::WheelUp, Button::WheelDown);
                let horizontal = (columns, Button::WheelLeft, Button::WheelRight);
                for (steps, positive, negative) in [vertical, horizontal] {
                    let button = if steps > 0 { positive } else { negative };
                    for _ in 0..steps.abs().min(MAX_REPORTS) {
                        cx.emit(self.report(button, MouseKind::Press, hit.cell(), event.modifiers));
                    }
                }
            }
            Route::History => {
                let lines = if event.delta.precise() {
                    lines
                } else {
                    (lines as f32 * LINES_PER_NOTCH) as i32
                };
                if self.scroll_by(i64::from(lines), cx)
                    && matches!(self.pointer.gesture, Gesture::Select)
                {
                    self.extend_selection(event.position, g);
                }
            }
        }
    }

    /// Scrolls `lines` towards history. Returns whether the view moved.
    fn scroll_by(&mut self, lines: i64, cx: &mut Context<Self>) -> bool {
        let Some(screen) = &self.screen else {
            return false;
        };
        if !self.scroll.scroll(screen, lines) {
            return false;
        }
        self.pointer.hover = None;
        cx.emit(ViewRequest::History);
        cx.notify();
        true
    }

    fn extend_selection(&mut self, position: Point<Pixels>, g: &CellGeometry) {
        let Some(hit) = self.hit(g, position) else {
            return;
        };
        let Some(screen) = &self.screen else {
            return;
        };
        let Some(line) = self.scroll.line(screen, hit.row) else {
            return;
        };
        let cols = usize::from(screen.size.0);
        let scroll = &self.scroll;
        let rows = |l| scroll.row(screen, l).map(|(row, _)| row);
        let at = SelectionPoint {
            line,
            col: hit.boundary,
        };
        if let Some(selection) = &mut self.selection {
            selection.extend(at, hit.col, cols, rows);
        }
    }

    fn set_autoscroll(&mut self, lines: i64, cx: &mut Context<Self>) {
        self.pointer.autoscroll_lines = lines;
        if lines == 0 {
            self.pointer.autoscroll = None;
        } else if self.pointer.autoscroll.is_none() {
            self.pointer.autoscroll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(AUTOSCROLL_EVERY).await;
                    let ticked = this.update(cx, |view, cx| view.autoscroll_tick(cx));
                    if !ticked.unwrap_or(false) {
                        return;
                    }
                }
            }));
        }
    }

    /// Scrolls while a selection is dragged past an edge. Returns whether
    /// to keep going.
    fn autoscroll_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let lines = self.pointer.autoscroll_lines;
        let (Gesture::Select, Some(g), true) = (&self.pointer.gesture, self.geometry(), lines != 0)
        else {
            // Dropping its own task ends it once this tick returns.
            self.pointer.autoscroll = None;
            return false;
        };
        if self.scroll_by(lines, cx) {
            self.extend_selection(self.pointer.last_position, &g);
        }
        true
    }

    /// Underlines the link under `position` while ⌘ is held.
    pub(crate) fn update_hover(
        &mut self,
        position: Point<Pixels>,
        m: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let hover = match self.geometry() {
            Some(g) if m.platform => self.link_at(&g, position),
            _ => None,
        };
        if hover != self.pointer.hover {
            self.pointer.hover = hover;
            cx.notify();
        }
    }

    /// The selected cells and the hovered link's cells on displayed rows
    /// `0..rows`, by row.
    pub(crate) fn decorations(&self, rows: usize) -> (Vec<RowCells>, Vec<RowCells>) {
        let mut selected = Vec::new();
        let mut linked = Vec::new();
        let cols = self.screen().map_or(0, |s| usize::from(s.size.0));
        for r in 0..rows {
            let Some((line, row, _)) = self.display_row(r) else {
                continue;
            };
            if let Some(cells) = self
                .selection
                .as_ref()
                .and_then(|s| s.cells_on(line, row, cols))
            {
                selected.push((r, cells));
            }
            if let Some(hover) = &self.pointer.hover {
                let on = hover.spans.iter().filter(|(l, _)| *l == line);
                linked.extend(on.map(|(_, cols)| (r, cols.clone())));
            }
        }
        (selected, linked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wheel_goes_to_programs_that_take_it() {
        let modes = |bits| Some(Modes(bits));
        let both = Route::Program { horizontal: true };
        let vertical = Route::Program { horizontal: false };
        // `less` and `man`: no mouse reports, alternate scroll, which has
        // no horizontal steps.
        assert_eq!(
            wheel_route(true, modes(Modes::ALTERNATE_SCROLL), true),
            vertical
        );
        assert_eq!(wheel_route(true, modes(Modes::MOUSE_CLICK), true), both);
        assert_eq!(wheel_route(true, modes(Modes::MOUSE_CLICK), false), both);
        // A shell on the primary screen, with alternate scroll on as it is
        // by default.
        assert_eq!(
            wheel_route(true, modes(Modes::ALTERNATE_SCROLL), false),
            Route::History
        );
        assert_eq!(wheel_route(true, modes(0), true), Route::History);
        assert_eq!(wheel_route(true, None, true), Route::History);
        // Exited, or kept local: the wheel scrolls history.
        let all = Modes::ALTERNATE_SCROLL | Modes::MOUSE_CLICK;
        assert_eq!(wheel_route(false, modes(all), true), Route::History);
    }
}
