//! The user's own items in the status bar, after Chasm's own at its left:
//! which of them fit, the card each opens on hover, and how one looks whose
//! program broke off.
//!
//! [`StatusBar`](super::StatusBar) leaves them [`room`], and the shell draws
//! [`Items`] over it as a view beside the bar: a view that changes has those
//! it is in draw again, so inside the bar an item that prints ten times a
//! second would draw all of the bar as often.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use chasm_model::status_bar::Piece;
use chasm_protocol::{StatusItemAct, StatusItemRow, StatusItemState};
use chasm_ui::float::Floats as _;
use gpui::{
    Anchor, AnyElement, AnyView, App, AvailableSpace, Bounds, Context, DispatchPhase, Div, Element,
    ElementId, Entity, EventEmitter, FontWeight, GlobalElementId, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    ParentElement, Pixels, Point, Render, SharedString, Size, Stateful, StatefulInteractiveElement,
    Style, Styled, Subscription, Task, Window, anchored, canvas, deferred, div, point, prelude::*,
    px, size,
};

use super::pieces::{Clicked, PictureView, Place};
use crate::icons::{Icon, beside_text, icon};
use crate::sidebar::peek::DWELL;
use crate::style::{self, Typed as _};

/// How long a program may be broken off, or run again without a word,
/// before its item changes for it.
const HOLD: Duration = Duration::from_secs(2);
/// How long the pointer may be on its way from an item to its card, or to
/// the item beside it, before the card goes.
const GRACE: Duration = Duration::from_millis(200);
/// How often an open card's "3 min ago" is brought up to date.
const TICK: Duration = Duration::from_secs(20);
/// An item's greatest width, in design pixels.
const MAX_WIDTH: f32 = 240.;
/// How much room must be left over, in design pixels, for a folded item to
/// come back: one that gets a little wider and narrower doesn't have the
/// others come and go.
const SLACK: f32 = 24.;

/// Where the bar has room for the items, as last laid out.
pub type Room = Rc<Cell<Option<Bounds<Pixels>>>>;

/// The room the bar leaves for the items: all that is left between what is
/// at its left and at its right.
pub fn room(room: &Room) -> impl IntoElement + use<> {
    let room = room.clone();
    canvas(move |bounds, _, _| room.set(Some(bounds)), |_, _, _, _| {})
        .flex_1()
        .min_w_0()
        .h_full()
}

/// What the user asked of an item, for the shell to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Asked {
    Act {
        file: String,
        act: StatusItemAct,
    },
    /// The item's menu, at that place in the window.
    Menu {
        file: String,
        at: Point<Pixels>,
    },
    /// A chat about the item's failure.
    Fix(Failure),
}

/// What there is to say of an item whose program broke off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub file: String,
    pub path: String,
    pub error: String,
    pub stderr: Option<String>,
}

/// Whether an item's program does its work, as the item shows it: a
/// failure that is over within [`HOLD`] never shows, and one that shows
/// stays through starts that fail again.
#[derive(Debug, Default)]
struct Health(Option<Trouble>);

#[derive(Debug)]
struct Trouble {
    error: String,
    stderr: Option<String>,
    since: Instant,
    /// When its picture was printed: a newer one ends the trouble.
    printed_ms: Option<i64>,
    /// Since when the program runs again, without having printed.
    running: Option<Instant>,
    shown: bool,
}

impl Health {
    /// The trouble that shows.
    fn trouble(&self) -> Option<&Trouble> {
        self.0.as_ref().filter(|t| t.shown)
    }

    fn observe(&mut self, row: &StatusItemRow, now: Instant) {
        match (&row.state, &mut self.0) {
            (StatusItemState::Failed { error, stderr, .. }, Some(t)) => {
                t.error.clone_from(error);
                t.stderr.clone_from(stderr);
                t.printed_ms = row.printed_ms;
                t.running = None;
            }
            (StatusItemState::Failed { error, stderr, .. }, None) => {
                self.0 = Some(Trouble {
                    error: error.clone(),
                    stderr: stderr.clone(),
                    since: now,
                    printed_ms: row.printed_ms,
                    running: None,
                    shown: false,
                });
            }
            (StatusItemState::Running { .. }, Some(t)) if t.printed_ms == row.printed_ms => {
                t.running.get_or_insert(now);
            }
            _ => self.0 = None,
        }
    }

    /// Takes in the time gone by, and returns how long to wait before
    /// doing so again.
    fn settle(&mut self, now: Instant) -> Option<Duration> {
        let t = self.0.as_mut()?;
        let left = |since: Instant| {
            HOLD.checked_sub(now.saturating_duration_since(since))
                .filter(|left| !left.is_zero())
        };
        if let Some(running) = t.running {
            let left = left(running);
            if left.is_none() {
                self.0 = None;
            }
            return left;
        }
        let left = left(t.since).filter(|_| !t.shown);
        t.shown |= left.is_none();
        left
    }
}

struct Item {
    row: StatusItemRow,
    health: Health,
    /// Until its health is to be looked at again.
    wait: Option<Task<()>>,
    bar: Entity<PictureView>,
    /// The size of `bar` as drawn at this size of the rem; `None` once it
    /// changed.
    size: Option<(Pixels, Size<Pixels>)>,
    _bar: [Subscription; 2],
}

/// What an item draws in the bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Nothing,
    Picture,
    /// A warning and its name, for one that broke off with no picture.
    Name,
}

impl Item {
    fn look(&self) -> Look {
        let drawn = (self.row.picture.as_ref()).is_some_and(|p| !p.bar.is_empty());
        match (drawn, self.health.trouble()) {
            (true, _) => Look::Picture,
            (false, Some(_)) => Look::Name,
            (false, None) => Look::Nothing,
        }
    }

    fn card(&self) -> &[Piece] {
        self.row.picture.as_ref().map_or(&[], |p| &p.card)
    }

    fn name(&self) -> SharedString {
        self.row.name().to_owned().into()
    }
}

/// What a card tells of.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Of {
    /// An item, by its file.
    Item(String),
    /// Those that don't fit.
    Rest,
}

struct Card {
    of: Of,
    /// Whether the pointer is on what opened it, and on the card. They
    /// hear of a move from one to the other in either order.
    over_item: bool,
    over_card: bool,
    /// Where what opened it was last laid out.
    item: Option<Bounds<Pixels>>,
    /// Where the pointer has been still since that slid from under it, as
    /// an item before it changed its width. It counts as on it until it
    /// moves.
    slid: Option<Point<Pixels>>,
    /// Its left edge, which stays as what opened it slides, and the right
    /// end of the bar's room it was placed by.
    left: Option<(Pixels, Pixels)>,
    /// An item's own pieces.
    pieces: Entity<PictureView>,
    _clicks: Subscription,
    _tick: Task<()>,
}

pub struct Items {
    items: Vec<Item>,
    connected: bool,
    room: Room,
    /// How many of those with something to show the bar shows, while not
    /// all fit.
    kept: Option<usize>,
    card: Option<Card>,
    /// What the pointer rests on, until its card opens.
    resting: Option<(Of, Task<()>)>,
    /// Closes the card unless the pointer comes back.
    leaving: Option<Task<()>>,
    /// Something covers the window, so no card opens.
    covered: bool,
}

impl EventEmitter<Asked> for Items {}

impl Items {
    pub fn new(room: Room) -> Self {
        Self {
            items: Vec::new(),
            connected: false,
            room,
            kept: None,
            card: None,
            resting: None,
            leaving: None,
            covered: false,
        }
    }

    /// Whether any item has something to show in the bar.
    pub fn any(&self) -> bool {
        self.items.iter().any(|i| i.look() != Look::Nothing)
    }

    /// The item of the program `file`, unless it is off or gone.
    pub fn row(&self, file: &str) -> Option<&StatusItemRow> {
        self.find(file).map(|i| &i.row)
    }

    /// How many times the picture of `file` in the bar rendered.
    #[cfg(test)]
    pub fn renders(&self, file: &str) -> usize {
        let id = self.find(file).expect(file).bar.entity_id();
        super::pieces::RENDERS.with_borrow(|n| n.get(&id).copied().unwrap_or(0))
    }

    fn find(&self, file: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.row.file == file)
    }

    /// Whether the items are up to date with `rows` and `connected`.
    pub fn has(&self, rows: &BTreeMap<String, StatusItemRow>, connected: bool) -> bool {
        let same = self.items.iter().map(|i| &i.row).eq(on(rows));
        // Who has no items has nothing that a lost connection changes.
        same && (self.connected == connected || self.items.is_empty())
    }

    /// Takes in the items as chasmd has them, and whether it is there to
    /// keep them up to date.
    pub fn set(
        &mut self,
        rows: &BTreeMap<String, StatusItemRow>,
        connected: bool,
        cx: &mut Context<Self>,
    ) {
        if self.has(rows, connected) {
            return;
        }
        let reconnected = std::mem::replace(&mut self.connected, connected) != connected;
        let mut old = std::mem::take(&mut self.items);
        let mut changed = Vec::new();
        for row in on(rows) {
            let known = old.iter().position(|i| i.row.file == row.file);
            let mut item = match known {
                Some(at) => old.remove(at),
                None => Self::item(row, cx),
            };
            if known.is_none() || reconnected || item.row != *row {
                item.row = row.clone();
                let now = cx.background_executor().now();
                item.health.observe(row, now);
                changed.push(row.file.clone());
            }
            self.items.push(item);
        }
        for file in changed {
            self.settle(&file, cx);
        }
        cx.notify();
    }

    fn item(row: &StatusItemRow, cx: &mut Context<Self>) -> Item {
        let bar = cx.new(|cx| PictureView::new(Place::Bar, cx));
        let file = row.file.clone();
        let drawn = cx.observe(&bar, |this: &mut Self, bar, cx| {
            if let Some(item) = this.items.iter_mut().find(|i| i.bar == bar) {
                item.size = None;
                cx.notify();
            }
        });
        let clicks = cx.subscribe(&bar, move |_, _, e: &Clicked, cx| click(&file, e, cx));
        Item {
            row: row.clone(),
            health: Health::default(),
            wait: None,
            bar,
            size: None,
            _bar: [drawn, clicks],
        }
    }

    /// Brings the item of `file` up to date with its program's health, and
    /// has it looked at again when that may change by itself.
    fn settle(&mut self, file: &str, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(item) = self.items.iter_mut().find(|i| i.row.file == file) else {
            return;
        };
        item.wait = item.health.settle(now).map(|left| {
            let file = file.to_owned();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(left).await;
                let _ = this.update(cx, |this, cx| this.settle(&file, cx));
            })
        });
        let faint = !self.connected || item.health.trouble().is_some();
        let pieces = item.row.picture.as_ref().map_or(&[][..], |p| &p.bar);
        item.bar.update(cx, |bar, cx| bar.show(pieces, faint, cx));
        if let Some(card) = &self.card
            && card.of == Of::Item(file.to_owned())
        {
            let pieces = item.card();
            (card.pieces).update(cx, |card, cx| card.show(pieces, faint, cx));
        }
        cx.notify();
    }

    fn has_card(&self, of: &Of) -> bool {
        match of {
            Of::Item(file) => (self.find(file))
                .is_some_and(|i| !i.card().is_empty() || i.health.trouble().is_some()),
            Of::Rest => self.kept.is_some(),
        }
    }

    /// The pointer came to what opens the card `of`, or left it.
    fn hovered(&mut self, of: Of, on: bool, window: &Window, cx: &mut Context<Self>) {
        if !on {
            self.resting.take_if(|(resting, _)| *resting == of);
        }
        if let Some(card) = self.card.as_mut().filter(|c| c.of == of) {
            if !on && card.slid == Some(window.mouse_position()) {
                return;
            }
            card.slid = None;
            card.over_item = on;
            return self.stay_or_leave(cx);
        }
        if !on || self.covered || !self.has_card(&of) {
            return;
        }
        // With a card open, the next one follows the pointer, unless it
        // only passes on its way into the card.
        let rest = if self.card.is_some() { GRACE } else { DWELL };
        let resting = of.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(rest).await;
            let _ = this.update(cx, |this, cx| this.open(resting, cx));
        });
        self.resting = Some((of, task));
    }

    /// The pointer came to the open card, or left it.
    fn card_hovered(&mut self, on: bool, cx: &mut Context<Self>) {
        if on {
            self.resting = None;
        }
        if let Some(card) = &mut self.card {
            card.over_card = on;
            self.stay_or_leave(cx);
        }
    }

    /// The pointer moved, after what opened the card slid from under it.
    fn moved(&mut self, to: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(card) = &mut self.card
            && card.slid.is_some_and(|at| at != to)
        {
            card.slid = None;
            card.over_item = card.item.is_some_and(|item| item.contains(&to));
            self.stay_or_leave(cx);
        }
    }

    /// Whether the open card waits for the pointer to move.
    fn awaits_move(&self) -> bool {
        self.card.as_ref().is_some_and(|c| c.slid.is_some())
    }

    /// Has the card go in a while if the pointer is neither on it nor on
    /// what opened it.
    fn stay_or_leave(&mut self, cx: &mut Context<Self>) {
        if (self.card.as_ref()).is_none_or(|c| c.over_item || c.over_card) {
            self.leaving = None;
            return;
        }
        self.leaving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GRACE).await;
            let _ = this.update(cx, |this, cx| {
                // The pointer may rest on another item by now.
                this.card = None;
                this.leaving = None;
                cx.notify();
            });
        }));
    }

    fn open(&mut self, of: Of, cx: &mut Context<Self>) {
        self.close();
        if self.covered || !self.has_card(&of) {
            return;
        }
        let pieces = cx.new(|cx| PictureView::new(Place::Card, cx));
        let file = match &of {
            Of::Item(file) => file.clone(),
            Of::Rest => String::new(),
        };
        if let Some(item) = self.find(&file) {
            let faint = !self.connected || item.health.trouble().is_some();
            pieces.update(cx, |view, cx| view.show(item.card(), faint, cx));
        }
        let clicks = cx.subscribe(&pieces, move |_, _, e: &Clicked, cx| click(&file, e, cx));
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        self.card = Some(Card {
            of,
            over_item: true,
            over_card: false,
            item: None,
            slid: None,
            left: None,
            pieces,
            _clicks: clicks,
            _tick: tick,
        });
        cx.notify();
    }

    fn close(&mut self) {
        self.card = None;
        self.resting = None;
        self.leaving = None;
    }

    /// Closes the card for Escape; whether one was open.
    pub fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.card.is_some();
        self.close();
        if open {
            cx.notify();
        }
        open
    }

    /// Whether something covers the window, before a frame of it: no card
    /// shows then.
    pub fn cover(&mut self, covered: bool) {
        self.covered = covered;
        if covered {
            self.close();
        }
    }

    /// Lays out what the bar has room for, and the open card.
    fn lay_out(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(room) = self.room.get() else {
            return Vec::new();
        };
        let rem = window.rem_size();
        let gap = style::space::S10.to_pixels(rem);
        let line = style::border::HAIRLINE;
        let shown: Vec<usize> = (0..self.items.len())
            .filter(|&i| self.items[i].look() != Look::Nothing)
            .collect();
        let sizes: Vec<Size<Pixels>> = (shown.iter())
            .map(|&i| self.measure(i, window, cx))
            .collect();
        let widths: Vec<Pixels> = sizes.iter().map(|s| s.width).collect();
        let more = |n: usize| text().child(format!("+{n}"));
        let more_width = natural(more(shown.len()), window, cx).width;
        let fits = Fit {
            widths: &widths,
            more: more_width,
            before: line + gap,
            between: gap,
        };
        let slack = style::r(SLACK).to_pixels(rem);
        let kept = fits.choose(room.size.width, slack, self.kept);
        let folded = shown.len() - kept;
        self.kept = (folded > 0).then_some(kept);

        let mut out = Vec::new();
        let mut x = room.left();
        // Where the open card belongs.
        let mut at = None;
        let mut put = |el: AnyElement, width: Pixels, window: &mut Window, cx: &mut App| {
            let left = x;
            for (mut el, width) in [(separator(), line), (el, width)] {
                let scale = window.scale_factor();
                let origin = point(px((f32::from(x) * scale).round() / scale), room.top());
                let space = size(width, room.size.height).map(AvailableSpace::Definite);
                el.layout_as_root(space, window, cx);
                el.prepaint_at(origin, window, cx);
                out.push(el);
                x += width + gap;
            }
            left + line + gap
        };
        let open = self.card.as_ref().map(|c| c.of.clone());
        for (&i, &size) in shown.iter().zip(&sizes).take(kept) {
            let item = &self.items[i];
            let el = self.in_bar(item, size, cx).into_any_element();
            let left = put(el, size.width, window, cx);
            if open == Some(Of::Item(item.row.file.clone())) {
                at = Some((left, size.width));
            }
        }
        // Too little room even to say how many there are.
        if folded > 0 && (kept > 0 || fits.need(0) <= room.size.width) {
            let el = more(folded)
                .id("status-more")
                .debug_selector(|| "status-more".to_owned())
                .relative()
                .h_full()
                .cursor_pointer()
                .hover(|s| s.text_color(style::text()))
                .on_hover(cx.listener(|this, on: &bool, window, cx| {
                    this.hovered(Of::Rest, *on, window, cx)
                }))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.card.as_ref().is_none_or(|c| c.of != Of::Rest) {
                        this.open(Of::Rest, cx);
                    }
                }))
                .children(crate::dev_control::maybe_target(|| "status-more"));
            let left = put(el.into_any_element(), more_width, window, cx);
            if open == Some(Of::Rest) {
                at = Some((left, more_width));
            }
        }
        match (at, open) {
            (Some((left, width)), Some(of)) if self.has_card(&of) => {
                let item = Bounds::new(point(left, room.top()), size(width, room.size.height));
                let left = self.follow(item, room.right(), window.mouse_position());
                let folded: Vec<usize> = shown[kept..].to_vec();
                let card = self.card_over(&of, &folded, room.top(), window, cx);
                out.push(place_card(card, point(left, room.top()), window, cx));
            }
            // What it tells of went, or is told of elsewhere now.
            (_, Some(_)) => self.close(),
            _ => {}
        }
        out
    }

    /// Takes in where what opened the card is now, with the pointer at
    /// `pointer`, and returns the card's left edge.
    fn follow(&mut self, item: Bounds<Pixels>, end: Pixels, pointer: Point<Pixels>) -> Pixels {
        let Some(card) = &mut self.card else {
            return item.left();
        };
        let was_on = card.item.is_some_and(|was| was.contains(&pointer));
        if was_on && card.over_item && !item.contains(&pointer) {
            card.slid = Some(pointer);
        }
        card.item = Some(item);
        match card.left {
            Some((left, of)) if of == end => left,
            _ => card.left.insert((item.left(), end)).0,
        }
    }

    /// How large item `i` is in the bar.
    fn measure(&mut self, i: usize, window: &mut Window, cx: &mut App) -> Size<Pixels> {
        let rem = window.rem_size();
        let item = &mut self.items[i];
        let natural = match (item.look(), item.size) {
            (Look::Picture, Some((at, size))) if at == rem => size,
            (Look::Picture, _) => {
                let size = natural(text().child(item.bar.clone()), window, cx);
                item.size = Some((rem, size));
                size
            }
            _ => natural(name(item, self.connected, cx), window, cx),
        };
        let most = style::r(MAX_WIDTH).to_pixels(rem);
        size(natural.width.min(most), natural.height)
    }

    /// An item in the bar, whose picture is `size` large.
    fn in_bar(&self, item: &Item, size: Size<Pixels>, cx: &mut Context<Self>) -> Stateful<Div> {
        let of = Of::Item(item.row.file.clone());
        let id = SharedString::from(format!("status-item-{}", item.row.file));
        let selector = id.to_string();
        let target = id.clone();
        let content = match item.look() {
            Look::Name => name(item, self.connected, cx).into_any_element(),
            _ => {
                let mut frame = div().flex_none().w(size.width).h(size.height);
                AnyView::from(item.bar.clone())
                    .cached(frame.style().clone())
                    .into_any_element()
            }
        };
        self.with_menu(text(), item, cx)
            .id(id)
            .debug_selector(move || selector)
            .relative()
            .h_full()
            .overflow_hidden()
            .on_hover(cx.listener(move |this, on: &bool, window, cx| {
                this.hovered(of.clone(), *on, window, cx)
            }))
            .child(content)
            .children(crate::dev_control::maybe_target(|| target))
    }

    fn with_menu(&self, el: Div, item: &Item, cx: &mut Context<Self>) -> Div {
        let file = item.row.file.clone();
        el.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.close();
                cx.emit(Asked::Menu {
                    file: file.clone(),
                    at: e.position,
                });
                cx.notify();
            }),
        )
    }

    /// The open card `of`, at most as tall as the window has room for over
    /// `bar`, the bar's top.
    fn card_over(
        &self,
        of: &Of,
        folded: &[usize],
        bar: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let body = div()
            .id("status-card-body")
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(style::space::S10)
            .pt(style::space::S10)
            .px(style::space::S12)
            .pb(style::r(11.));
        let body = match of {
            Of::Item(file) => {
                let item = self.find(file);
                let pieces = (self.card.as_ref())
                    .filter(|_| item.is_some_and(|i| !i.card().is_empty()))
                    .map(|c| c.pieces.clone());
                let ruled = pieces.is_some();
                body.children(pieces)
                    .children(item.and_then(|i| self.failure(i, true, ruled, cx)))
            }
            Of::Rest => body.children(folded.iter().map(|&i| self.folded(&self.items[i], cx))),
        };
        let rem = window.rem_size();
        div()
            .id("status-card")
            .debug_selector(|| "status-card".to_owned())
            .occlude()
            .max_w(style::r(420.))
            .max_h((bar - style::r(16.).to_pixels(rem)).max(px(0.)))
            .flex()
            .flex_col()
            .rounded(style::radius::R8)
            .floats()
            .border_1()
            .border_color(style::edge())
            .bg(style::panel2())
            .shadow(vec![chasm_ui::shadow(style::shadow().into(), 12., 32., 0.)])
            .ty(style::ty::LABEL)
            .text_color(style::text2())
            .on_hover(cx.listener(|this, on: &bool, _, cx| this.card_hovered(*on, cx)))
            .child(body)
            .children(crate::dev_control::maybe_target(|| "status-card"))
    }

    /// An item that didn't fit, in the card that lists them: its name, then
    /// as it is in the bar.
    fn folded(&self, item: &Item, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = SharedString::from(format!("status-folded-{}", item.row.file));
        let selector = id.to_string();
        let picture = match item.look() {
            Look::Picture => text().child(item.bar.clone()).into_any_element(),
            _ => warning(cx).into_any_element(),
        };
        self.with_menu(div(), item, cx)
            .id(id)
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap(style::space::S4)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(style::space::S16)
                    .child(
                        div()
                            .flex_none()
                            .text_color(match self.connected {
                                true => style::muted(),
                                false => style::faint(),
                            })
                            .child(item.name()),
                    )
                    .child(picture),
            )
            .children(self.failure(item, false, false, cx))
    }

    /// What went wrong with `item`'s program, under its name if `named`,
    /// and under a line if `ruled`.
    fn failure(
        &self,
        item: &Item,
        named: bool,
        ruled: bool,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let trouble = item.health.trouble()?;
        let failure = Failure {
            file: item.row.file.clone(),
            path: item.row.path.clone(),
            error: trouble.error.clone(),
            stderr: trouble.stderr.clone(),
        };
        let age = (item.row.printed_ms).map(|ms| last_updated(ms, crate::sidebar::now_ms()));
        Some(
            div()
                .w(style::r(290.))
                .flex()
                .flex_col()
                .gap(style::space::S4)
                .when(ruled, |d| {
                    d.pt(style::space::S10)
                        .border_t_1()
                        .border_color(style::border())
                })
                .when(named, |d| {
                    d.child(
                        div()
                            .text_color(style::strong())
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.name()),
                    )
                })
                .child(
                    div()
                        .text_color(style::fail())
                        .child(SharedString::from(trouble.error.clone())),
                )
                .children(age.map(|age| {
                    div()
                        .ty(style::ty::CAPTION)
                        .text_color(style::faint())
                        .child(age)
                }))
                .child(
                    div().flex().pt(style::space::S4).child(
                        crate::shell::button("status-ask", "Ask an agent to fix it")
                            .relative()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close();
                                cx.emit(Asked::Fix(failure.clone()));
                                cx.notify();
                            }))
                            .children(crate::dev_control::maybe_target(|| "status-ask")),
                    ),
                ),
        )
    }
}

/// The items not switched off, in their order.
fn on(rows: &BTreeMap<String, StatusItemRow>) -> impl Iterator<Item = &StatusItemRow> {
    (rows.values()).filter(|r| r.state != StatusItemState::Off {})
}

fn click(file: &str, clicked: &Clicked, cx: &mut Context<Items>) {
    cx.emit(Asked::Act {
        file: file.to_owned(),
        act: StatusItemAct::Click {
            id: clicked.id.clone(),
        },
    });
}

/// How old a picture printed at `ms` is, in words.
fn last_updated(ms: i64, now_ms: i64) -> String {
    let minutes = (now_ms - ms).max(0) / 60_000;
    let ago = match minutes {
        0 => return "Last updated just now".to_owned(),
        m if m < 60 => format!("{m} min"),
        m if m < 1440 => format!("{} h", m / 60),
        m if m < 2880 => "1 day".to_owned(),
        m => format!("{} days", m / 1440),
    };
    format!("Last updated {ago} ago")
}

/// The bar's text, beside the bar itself.
fn text() -> Div {
    div()
        .flex()
        .items_center()
        .ty(style::ty::CAPTION)
        .whitespace_nowrap()
        .text_color(style::muted())
}

fn separator() -> AnyElement {
    div()
        .h_full()
        .flex()
        .items_center()
        .child(super::sep())
        .into_any_element()
}

fn warning(cx: &App) -> Div {
    let glyph = icon(Icon::Warn, style::icon::I13).text_color(style::wait());
    beside_text(glyph, style::ty::CAPTION, cx)
}

/// An item that broke off before it had a picture.
fn name(item: &Item, connected: bool, cx: &App) -> Div {
    text()
        .gap(style::space::S5)
        .text_color(style::text2())
        .when(!connected, |d| d.opacity(0.5))
        .child(warning(cx))
        .child(item.name())
}

/// The size `el` takes by itself.
fn natural(el: Div, window: &mut Window, cx: &mut App) -> Size<Pixels> {
    let space = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
    el.into_any_element().layout_as_root(space, window, cx)
}

/// Lays `card` out over everything, its bottom left a little above `at`.
fn place_card(
    card: Stateful<Div>,
    at: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let gap = style::space::S4.to_pixels(window.rem_size());
    let mut layer = div()
        .size_full()
        .child(
            deferred(
                anchored()
                    .anchor(Anchor::BottomLeft)
                    .position(point(at.x, at.y - gap))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            )
            .with_priority(1),
        )
        .into_any_element();
    let space = window.viewport_size().map(AvailableSpace::Definite);
    layer.layout_as_root(space, window, cx);
    layer.prepaint_at(Point::default(), window, cx);
    layer
}

/// The widths that decide how many items the bar shows.
struct Fit<'a> {
    widths: &'a [Pixels],
    /// The width of the count of those that don't fit.
    more: Pixels,
    /// The separator before each, and the gap after it.
    before: Pixels,
    between: Pixels,
}

impl Fit<'_> {
    /// The room that the first `n` items take, with the count of the rest.
    fn need(&self, n: usize) -> Pixels {
        let more = (n < self.widths.len()).then_some(self.more);
        let mut total = Pixels::ZERO;
        for (i, &width) in self.widths[..n].iter().chain(&more).enumerate() {
            if i > 0 {
                total += self.between;
            }
            total += self.before + width;
        }
        total
    }

    /// The most items that fit in `room`.
    fn most(&self, room: Pixels) -> usize {
        (0..=self.widths.len())
            .rev()
            .find(|&n| self.need(n) <= room)
            .unwrap_or(0)
    }

    /// How many items to show in `room`: as many as before (`kept`; `None`
    /// is all) while they fit, and more only once `slack` is left over.
    fn choose(&self, room: Pixels, slack: Pixels, kept: Option<usize>) -> usize {
        let most = self.most(room);
        match kept {
            Some(kept) if kept < most && self.need(kept) <= room => {
                self.most(room - slack).max(kept)
            }
            _ => most,
        }
    }
}

impl Render for Items {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        Strip(cx.entity())
    }
}

/// Draws the items in the bar's room, wherever it is itself: how many there
/// are is known only once the bar is laid out.
struct Strip(Entity<Items>);

impl IntoElement for Strip {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Strip {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: gpui::Position::Absolute,
            ..Style::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        self.0.update(cx, |items, cx| items.lay_out(window, cx))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        parts: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for part in parts {
            part.paint(window, cx);
        }
        if self.0.read(cx).awaits_move() {
            let items = self.0.downgrade();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    let _ = items.update(cx, |items, cx| items.moved(e.position, cx));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn fit(widths: &[Pixels]) -> Fit<'_> {
        Fit {
            widths,
            more: px(20.),
            before: px(10.),
            between: px(10.),
        }
    }

    #[test]
    fn items_that_do_not_fit_fold_from_the_right() {
        let widths = [px(50.); 4];
        let fit = fit(&widths);
        // Four take 4 × 60 and three gaps.
        assert_eq!(fit.need(4), px(270.));
        assert_eq!(fit.choose(px(270.), px(24.), None), 4);
        // Three with the count: 3 × 60, 30 and three gaps.
        assert_eq!(fit.choose(px(269.), px(24.), None), 3);
        assert_eq!(fit.choose(px(239.), px(24.), None), 2);
        assert_eq!(fit.choose(px(0.), px(24.), None), 0);
    }

    #[test]
    fn a_folded_item_comes_back_only_with_room_to_spare() {
        let widths = [px(50.); 4];
        let fit = fit(&widths);
        assert_eq!(fit.choose(px(270.), px(24.), Some(3)), 3);
        assert_eq!(fit.choose(px(293.), px(24.), Some(3)), 3);
        assert_eq!(fit.choose(px(294.), px(24.), Some(3)), 4);
        // Fewer fit at once, however many were shown.
        assert_eq!(fit.choose(px(180.), px(24.), Some(3)), 2);
    }

    #[test]
    fn a_count_wider_than_the_item_it_stands_for_never_overflows() {
        let widths = [px(50.), px(5.)];
        let fit = fit(&widths);
        // All take 85; the first and the count 100.
        assert_eq!(fit.choose(px(85.), px(24.), Some(1)), 2);
    }

    fn row(state: StatusItemState, printed_ms: i64) -> StatusItemRow {
        StatusItemRow {
            file: "buildbox.py".into(),
            path: "/Users/me/.config/chasm/statusbar/buildbox.py".into(),
            state,
            picture: None,
            printed_ms: Some(printed_ms),
            warnings: Vec::new(),
        }
    }

    fn failed() -> StatusItemState {
        StatusItemState::Failed {
            error: "exited with 1".into(),
            stderr: None,
            again_ms: None,
        }
    }

    const RUNNING: StatusItemState = StatusItemState::Running { since_ms: 0 };

    #[test]
    fn a_failure_shows_only_once_it_lasts() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut health = Health::default();
        health.observe(&row(failed(), 1), at(0));
        assert_eq!(health.settle(at(0)), Some(HOLD));
        // Up again after a second, with a new picture.
        health.observe(&row(RUNNING, 2), at(1000));
        assert_eq!(health.settle(at(1000)), None);
        assert!(health.0.is_none());

        // Up again without one: a failure still, but not one that shows.
        health.observe(&row(failed(), 2), at(5000));
        health.observe(&row(RUNNING, 2), at(6000));
        assert_eq!(health.settle(at(7500)), Some(Duration::from_millis(500)));
        assert!(health.trouble().is_none());
        assert_eq!(health.settle(at(8000)), None);
        assert!(health.0.is_none());
    }

    #[test]
    fn a_failure_that_shows_stays_through_starts_that_fail() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut health = Health::default();
        health.observe(&row(failed(), 1), at(0));
        assert_eq!(health.settle(at(2000)), None);
        assert!(health.trouble().is_some());
        health.observe(&row(RUNNING, 1), at(3000));
        health.settle(at(3000));
        assert!(health.trouble().is_some());
        health.observe(&row(failed(), 1), at(3100));
        health.settle(at(3100));
        assert!(health.trouble().is_some());
        health.observe(&row(StatusItemState::Waiting { again_ms: 0 }, 1), at(4000));
        assert!(health.trouble().is_none());
    }

    #[test]
    fn the_age_of_a_picture_is_in_plain_words() {
        let minute = 60_000;
        for (gone, said) in [
            (59_999, "Last updated just now"),
            (3 * minute, "Last updated 3 min ago"),
            (125 * minute, "Last updated 2 h ago"),
            (1500 * minute, "Last updated 1 day ago"),
            (2880 * minute, "Last updated 2 days ago"),
        ] {
            assert_eq!(last_updated(1000, 1000 + gone), said);
        }
    }
}
