//! Tooltips beside what they describe. GPUI draws a tooltip at the pointer,
//! over the element it names; [`Beside::tooltip_beside`] draws it below the
//! element instead, or above it where there's no room below, a small gap
//! off, never over it; [`Beside::tooltip_right`] to the right of one in a
//! list, whose neighbours it would cover. Nor over a menu on screen, unless
//! the element is in that menu: a menu its element's click opens stays clear
//! of it. Nor after a press, while the pointer stays on what it pressed: who
//! has clicked knows what it does, and looks at what came of it.

use crate::float::Floats as _;
use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, AnyView, App, Bounds, DispatchPhase, Div, Element, ElementId, EmptyView,
    FontWeight, GlobalElementId, InspectorElementId, IntoElement, LayoutId, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, Pixels, Point, SharedString, Style, Window, WindowId, canvas,
    div, point, prelude::*, px,
};

use crate::tokens::ty::{self, Typed as _};
use crate::tokens::{color, r, radius, space};

/// The gap between a tooltip and its element, in design pixels.
const GAP: f32 = 4.;
/// How near the window's edges a tooltip may come.
const EDGE: Pixels = px(4.);

/// Where an element was last drawn, for its tooltip.
type Anchor = Rc<Cell<Option<Bounds<Pixels>>>>;

thread_local! {
    /// The menus on screen, each by its mark's key, window and bounds.
    static MENUS: std::cell::RefCell<Vec<(u64, WindowId, Bounds<Pixels>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static NEXT_MARK: Cell<u64> = const { Cell::new(0) };
    static PRESSED: Cell<Option<Pressed>> = const { Cell::new(None) };
}

/// Where the pointer has been since a button of it last went down in a
/// window. By place and not by element, for a click often puts another
/// element under the resting pointer: the button that undoes it, or one
/// that slid there.
#[derive(Clone, Copy)]
struct Pressed {
    window: WindowId,
    from: Point<Pixels>,
    to: Point<Pixels>,
}

impl Pressed {
    /// Whether the pointer hasn't been outside `anchor` since.
    fn stays_on(&self, anchor: &Bounds<Pixels>) -> bool {
        anchor.contains(&self.from) && anchor.contains(&self.to)
    }
}

/// Keeps [`PRESSED`]. Every element with a tooltip here listens for itself,
/// so that no view has to; hearing an event twice changes nothing.
fn follow_presses(window: &mut Window) {
    let id = window.window_handle().window_id();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, _, _| {
        if phase == DispatchPhase::Capture {
            let (from, to) = (event.position, event.position);
            let window = id;
            PRESSED.set(Some(Pressed { window, from, to }));
        }
    });
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, _| {
        if phase == DispatchPhase::Capture
            && let Some(mut pressed) = PRESSED.get().filter(|p| p.window == id)
        {
            pressed.from = pressed.from.min(&event.position);
            pressed.to = pressed.to.max(&event.position);
            PRESSED.set(Some(pressed));
        }
    });
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, _| {
        if phase == DispatchPhase::Capture && PRESSED.get().is_some_and(|p| p.window == id) {
            PRESSED.set(None);
        }
    });
}

/// Whether the pointer pressed on what is at `anchor` and is still there.
fn is_pressed(anchor: &Bounds<Pixels>, window: &Window) -> bool {
    let id = window.window_handle().window_id();
    (PRESSED.get()).is_some_and(|p| p.window == id && p.stays_on(anchor))
}

/// A menu's entry in [`MENUS`], kept as its element's state: GPUI keeps
/// that while the menu is drawn, a cached view's redraw included, and
/// drops it once a frame no longer draws the menu, which removes the
/// entry.
struct Registered(u64);

impl Drop for Registered {
    fn drop(&mut self) {
        let key = self.0;
        // Not while MENUS is borrowed, as it is when a window's frames
        // are dropped from within a read of it.
        let _ = MENUS.try_with(|m| {
            if let Ok(mut m) = m.try_borrow_mut() {
                m.retain(|(k, ..)| *k != key);
            }
        });
    }
}

/// Marks where a menu is, so a tooltip of an element outside it isn't
/// drawn over it, and a native view keeps clear of it (see
/// [`crate::float`]). It fills its parent, which is the menu, with a
/// border this wide and these `shadows`.
pub fn menu_mark(border: Pixels, shadows: Vec<gpui::BoxShadow>) -> MenuMark {
    MenuMark { border, shadows }
}

pub struct MenuMark {
    border: Pixels,
    shadows: Vec<gpui::BoxShadow>,
}

impl IntoElement for MenuMark {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for MenuMark {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("menu-mark".into())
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
        let mut style = Style {
            position: gpui::Position::Absolute,
            ..Style::default()
        };
        style.inset.top = px(0.).into();
        style.inset.left = px(0.).into();
        style.size.width = gpui::relative(1.).into();
        style.size.height = gpui::relative(1.).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        // A menu's panel, which `menu::panel` rounds.
        let shadows = std::mem::take(&mut self.shadows);
        crate::float::note(
            bounds.dilate(self.border),
            crate::tokens::radius::R8,
            shadows,
            window,
        );
        let Some(id) = id else { return };
        let at = window.window_handle().window_id();
        window.with_element_state::<Registered, _>(id, |mark, _| {
            let mark = mark.unwrap_or_else(|| {
                let key = NEXT_MARK.with(|n| n.replace(n.get() + 1));
                Registered(key)
            });
            MENUS.with_borrow_mut(|m| {
                m.retain(|(k, ..)| *k != mark.0);
                m.push((mark.0, at, bounds));
            });
            ((), mark)
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

/// Whether a tooltip at `tip` for an element at `anchor` would cover a
/// menu of `menus` the element isn't in.
fn covers_menu(tip: Bounds<Pixels>, anchor: Bounds<Pixels>, menus: &[Bounds<Pixels>]) -> bool {
    (menus.iter()).any(|m| !m.contains(&anchor.center()) && m.intersects(&tip))
}

/// Where a tooltip goes if there is room.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Below,
    Right,
}

pub trait Beside: StatefulInteractiveElement + ParentElement + Styled + Sized {
    /// [`StatefulInteractiveElement::tooltip`], drawn beside this element
    /// rather than at the pointer. An element not positioned otherwise
    /// becomes `.relative()`, to learn where it is. A press keeps it away
    /// until the pointer has left the element.
    fn tooltip_beside(self, build: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.tooltip_at(Side::Below, build)
    }

    /// [`Self::tooltip_beside`], to the right of this element if there is
    /// room.
    fn tooltip_right(self, build: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.tooltip_at(Side::Right, build)
    }

    #[doc(hidden)]
    fn tooltip_at(
        mut self,
        side: Side,
        build: impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    ) -> Self {
        if self.style().position.is_none() {
            self = self.relative();
        }
        let anchor = Anchor::default();
        let drawn = anchor.clone();
        self.child(
            canvas(
                move |bounds, _, _| drawn.set(Some(bounds)),
                |_, _, window, _| follow_presses(window),
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .tooltip(move |window, cx| {
            let anchor = anchor.get();
            // GPUI wants a view, and asks again only once the pointer has
            // left the element.
            if anchor.is_some_and(|anchor| is_pressed(&anchor, window)) {
                return cx.new(|_| EmptyView).into();
            }
            placed(build(window, cx), anchor, side, cx)
        })
    }
}

impl<E: StatefulInteractiveElement + ParentElement + Styled> Beside for E {}

/// `tooltip`, drawn beside `anchor` when it is known.
pub fn beside(tooltip: AnyView, anchor: Option<Bounds<Pixels>>, cx: &mut App) -> AnyView {
    placed(tooltip, anchor, Side::Below, cx)
}

fn placed(tooltip: AnyView, anchor: Option<Bounds<Pixels>>, side: Side, cx: &mut App) -> AnyView {
    match anchor {
        Some(anchor) => {
            let placed = Placed {
                tooltip,
                anchor,
                side,
            };
            cx.new(|_| placed).into()
        }
        None => tooltip,
    }
}

struct Placed {
    tooltip: AnyView,
    anchor: Bounds<Pixels>,
    side: Side,
}

impl Render for Placed {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        PlacedElement {
            tooltip: self.tooltip.clone().into_any_element(),
            anchor: self.anchor,
            side: self.side,
        }
    }
}

/// The tooltip, at the size GPUI places it by, moved off its anchor.
struct PlacedElement {
    tooltip: AnyElement,
    anchor: Bounds<Pixels>,
    side: Side,
}

impl IntoElement for PlacedElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for PlacedElement {
    type RequestLayoutState = ();
    /// Whether it is drawn: not over a menu.
    type PrepaintState = bool;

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
        let tooltip = self.tooltip.request_layout(window, cx);
        (window.request_layout(Style::default(), [tooltip], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let gap = r(GAP).to_pixels(window.rem_size());
        let room = window.viewport_size();
        let right = (self.side == Side::Right)
            .then(|| place_right(self.anchor, bounds.size, gap, room))
            .flatten();
        let origin = right.unwrap_or_else(|| {
            let y = place(self.anchor, bounds.size.height, gap, room.height);
            point(bounds.origin.x, y)
        });
        let id = window.window_handle().window_id();
        let menus: Vec<Bounds<Pixels>> = MENUS.with_borrow(|m| {
            (m.iter())
                .filter(|(_, w, _)| *w == id)
                .map(|(.., b)| *b)
                .collect()
        });
        let tip = Bounds::new(origin, bounds.size);
        if covers_menu(tip, self.anchor, &menus) {
            return false;
        }
        window.with_element_offset(origin - bounds.origin, |window| {
            self.tooltip.prepaint(window, cx)
        });
        true
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        drawn: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *drawn {
            self.tooltip.paint(window, cx);
        }
    }
}

/// The top of a tooltip `height` tall for `anchor`, in a window `bottom`
/// tall: `gap` below it if it fits there, else `gap` above it if it fits
/// there, else wherever below it the window has room.
fn place(anchor: Bounds<Pixels>, height: Pixels, gap: Pixels, bottom: Pixels) -> Pixels {
    let below = anchor.bottom() + gap;
    let above = anchor.top() - gap - height;
    if below + height <= bottom - EDGE {
        below
    } else if above >= EDGE {
        above
    } else {
        below.min(bottom - EDGE - height).max(EDGE)
    }
}

/// The origin of a tooltip of `size` to the right of `anchor`, level with
/// its middle, if it fits in a window of the size `room` there.
fn place_right(
    anchor: Bounds<Pixels>,
    size: gpui::Size<Pixels>,
    gap: Pixels,
    room: gpui::Size<Pixels>,
) -> Option<gpui::Point<Pixels>> {
    let x = anchor.right() + gap;
    let y = (anchor.center().y - size.height / 2.).min(room.height - EDGE - size.height);
    (x + size.width <= room.width - EDGE).then(|| point(x, y.max(EDGE)))
}

/// A tooltip's view: `label`, and after it `key` as key caps, one for
/// each step of a sequence such as `⌃F O`. It fades in as it opens.
pub fn labelled(
    label: impl Into<SharedString>,
    key: Option<impl Into<SharedString>>,
    cx: &mut App,
) -> AnyView {
    let tip = Tip {
        label: label.into(),
        key: key.map(Into::into),
        opened: std::time::Instant::now(),
    };
    cx.new(|_| tip).into()
}

/// The view [`labelled`] makes.
pub struct Tip {
    label: SharedString,
    key: Option<SharedString>,
    opened: std::time::Instant,
}

impl Tip {
    pub fn label(&self) -> &SharedString {
        &self.label
    }

    /// The steps of its key, a cap each.
    pub fn steps(&self) -> impl Iterator<Item = SharedString> + '_ {
        self.key.iter().flat_map(|key| key_steps(key))
    }
}

impl Render for Tip {
    fn render(&mut self, window: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .opacity(crate::fade::fade_in(self.opened, window))
            .flex()
            .items_center()
            .gap(space::S8)
            .px(space::S8)
            .py(space::S4)
            .rounded(radius::R6)
            .border_1()
            .border_color(color::edge())
            .bg(color::panel2())
            .ty(ty::CAPTION)
            .text_color(color::text2())
            .floats()
            .child(self.label.clone())
            .children(self.key.as_ref().map(|key| key_caps(key)))
    }
}

fn key_steps(key: &str) -> impl Iterator<Item = SharedString> + '_ {
    key.split(' ')
        .map(|step| SharedString::from(step.to_owned()))
}

/// Show each step of a formatted shortcut as a separate cap in a tooltip.
pub fn key_caps(key: &str) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(r(3.))
        .children(key_steps(key).map(cap))
}

/// A key cap in a tooltip: outlined, in the UI family, as the palette's
/// and the chat's caps are.
fn cap(key: SharedString) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .min_w(r(17.))
        .h(r(17.))
        .px(space::S4)
        .rounded(radius::R4)
        .border_1()
        .border_color(color::edge())
        .bg(color::panel2())
        .ty(ty::MICRO)
        .font_weight(FontWeight::MEDIUM)
        .text_color(color::muted())
        .child(key)
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    #[test]
    fn a_tip_goes_below_its_anchor_or_above_it_near_the_bottom() {
        let anchor = |top: f32| Bounds::new(point(px(10.), px(top)), size(px(80.), px(20.)));
        let place = |top| place(anchor(top), px(24.), px(4.), px(600.));
        // Room below: 4px under it.
        assert_eq!(place(100.), px(124.));
        // Near the bottom: 4px over it.
        assert_eq!(place(560.), px(532.));
        // Just fits below.
        assert_eq!(place(548.), px(572.));
    }

    #[test]
    fn a_tip_goes_right_of_a_row_where_there_is_room() {
        let anchor = Bounds::new(point(px(10.), px(100.)), size(px(80.), px(20.)));
        let place = |width| place_right(anchor, size(px(60.), px(24.)), px(4.), width);
        assert_eq!(
            place(size(px(600.), px(400.))),
            Some(point(px(94.), px(98.)))
        );
        assert_eq!(
            place(size(px(600.), px(110.))),
            Some(point(px(94.), px(82.)))
        );
        assert_eq!(place(size(px(150.), px(400.))), None);
    }

    #[test]
    fn a_tip_keeps_off_a_menu_unless_its_element_is_in_it() {
        let b =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let badge = b(100., 100., 20., 18.);
        let tip = b(90., 122., 160., 24.);
        let menu = b(100., 120., 220., 200.);
        assert!(covers_menu(tip, badge, &[menu]));
        assert!(!covers_menu(tip, badge, &[b(400., 0., 100., 100.)]));
        // A cut label's tip in the menu itself.
        assert!(!covers_menu(tip, b(110., 130., 80., 20.), &[menu]));
    }

    #[test]
    fn a_tip_with_no_room_either_side_stays_in_the_window() {
        let anchor = Bounds::new(point(px(0.), px(2.)), size(px(80.), px(90.)));
        assert_eq!(place(anchor, px(40.), px(4.), px(100.)), px(56.));
    }

    struct Inner {
        open: bool,
        renders: Rc<Cell<u32>>,
    }

    impl Render for Inner {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            gpui::div().size_full().when(self.open, |d| {
                d.child(
                    gpui::div()
                        .relative()
                        .size(px(50.))
                        .child(menu_mark(px(0.), Vec::new())),
                )
            })
        }
    }

    struct Outer {
        inner: gpui::Entity<Inner>,
        ticks: u32,
    }

    impl Render for Outer {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            gpui::div().size_full().child(self.ticks.to_string()).child(
                self.inner
                    .clone()
                    .cached(gpui::StyleRefinement::default().size_full()),
            )
        }
    }

    #[gpui::test]
    fn a_menu_stays_marked_while_drawn_from_a_view_s_cache(cx: &mut gpui::TestAppContext) {
        let marked = || MENUS.with_borrow(Vec::len);
        let renders = Rc::new(Cell::new(0));
        let (outer, cx) = cx.add_window_view(|_, cx| Outer {
            inner: cx.new(|_| Inner {
                open: true,
                renders: renders.clone(),
            }),
            ticks: 0,
        });
        let draw = |cx: &mut gpui::VisualTestContext| cx.update(|w, cx| w.draw(cx).clear(cx));
        draw(cx);
        assert_eq!(marked(), 1);
        // Its view drawn from the cache: no prepaint marks it again.
        outer.update(cx, |o, cx| {
            o.ticks += 1;
            cx.notify();
        });
        draw(cx);
        assert_eq!(marked(), 1);
        assert_eq!(renders.get(), 1, "drawn from the cache");
        let inner = outer.read_with(cx, |o, _| o.inner.clone());
        inner.update(cx, |i, cx| {
            i.open = false;
            cx.notify();
        });
        draw(cx);
        draw(cx);
        assert_eq!(marked(), 0);
    }

    /// Two buttons side by side. A click on the first changes its id, as a
    /// button does that turns into the one that undoes it.
    struct Buttons {
        clicked: bool,
    }

    impl Render for Buttons {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            let button = |id: &'static str| {
                (gpui::div().id(id).size(px(50.)))
                    .tooltip_beside(move |_, cx| cx.new(|_| Says(format!("tip of {id}"))).into())
            };
            let first = match self.clicked {
                true => "undo",
                false => "do",
            };
            gpui::div()
                .size_full()
                .flex()
                .child(button(first).on_click(cx.listener(|this, _, _, cx| {
                    this.clicked = !this.clicked;
                    cx.notify();
                })))
                .child(button("other"))
        }
    }

    struct Says(String);

    impl Render for Says {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let says = self.0.clone();
            gpui::div().size(px(10.)).debug_selector(move || says)
        }
    }

    #[gpui::test]
    fn a_press_keeps_the_tip_away_until_the_pointer_leaves(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Buttons { clicked: false });
        let none = gpui::Modifiers::none();
        let rest = |x: f32, cx: &mut gpui::VisualTestContext| {
            cx.simulate_mouse_move(point(px(x), px(20.)), None, none);
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
            ["tip of do", "tip of undo", "tip of other"]
                .into_iter()
                .find(|tip| cx.debug_bounds(tip).is_some())
        };
        assert_eq!(rest(20., cx), Some("tip of do"));
        assert_eq!(rest(70., cx), Some("tip of other"));

        // Pressed while its tooltip waits to come.
        cx.simulate_mouse_move(point(px(20.), px(20.)), None, none);
        cx.simulate_click(point(px(20.), px(20.)), none);
        assert_eq!(rest(20., cx), None);
        // Nor does what is there now say anything, however the pointer
        // moves on it.
        assert_eq!(rest(30., cx), None);
        // Another does, and so does this one from then on.
        assert_eq!(rest(70., cx), Some("tip of other"));
        assert_eq!(rest(20., cx), Some("tip of undo"));
        // Pressed with its tooltip up.
        cx.simulate_click(point(px(20.), px(20.)), none);
        assert_eq!(rest(25., cx), None);
    }
}
