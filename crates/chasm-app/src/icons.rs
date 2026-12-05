//! The app's icons, from the HTML prototype, served beside `chasm-ui`'s.
//! Each is drawn in one color: an `svg()` paints it in its text color.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chasm_ui::tokens::motion;
use gpui::{
    AnyElement, App, AssetSource, Bounds, ContentMask, ElementId, EntityId, Global,
    GlobalElementId, InspectorElementId, LayoutId, Pixels, Position, Result, Rgba, SharedString,
    Style, Svg, Transformation, TransformationMatrix, Window, percentage, prelude::*, px, svg,
};

macro_rules! icons {
    ($($variant:ident => $file:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Icon {
            $($variant,)*
        }

        impl Icon {
            pub fn path(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("app/icons/", $file),)*
                }
            }
        }

        const ICONS: &[(&str, &[u8])] = &[
            $((
                concat!("app/icons/", $file),
                include_bytes!(concat!("../assets/icons/", $file)),
            ),)*
        ];
    };
}

icons! {
    Agent => "agent.svg",
    Alarm => "alarm.svg",
    Bell => "bell.svg",
    Brain => "brain.svg",
    Branch => "branch.svg",
    Check => "check.svg",
    ChevronDown => "chevron-down.svg",
    ChevronRight => "chevron-right.svg",
    Circle => "circle.svg",
    Claude => "claude.svg",
    Compact => "compact.svg",
    Dot => "dot.svg",
    Pencil => "pencil.svg",
    Plus => "plus.svg",
    Search => "search.svg",
    Shield => "shield.svg",
    ShieldX => "shield-x.svg",
    SplitDown => "split-down.svg",
    SplitRight => "split-right.svg",
    StatusApproval => "status-approval.svg",
    StatusAsk => "status-ask.svg",
    StatusDone => "status-done.svg",
    StatusFailed => "status-failed.svg",
    StatusIdle => "status-idle.svg",
    StatusLimited => "status-limited.svg",
    StatusRunning => "status-running.svg",
    StatusStopped => "status-stopped.svg",
    Steer => "steer.svg",
    StepPending => "step-pending.svg",
    StepRunning => "step-running.svg",
    Terminal => "terminal.svg",
    Undo => "undo.svg",
    Unzoom => "unzoom.svg",
    X => "x.svg",
    Zoom => "zoom.svg",
}

/// `icon` at `size` px square.
pub fn icon(icon: Icon, size: f32) -> Svg {
    svg().path(icon.path()).flex_none().size(px(size))
}

/// An agent's status `glyph` in `color`; the running one turns, in step
/// with every other, unless the system asks for reduced motion.
pub fn status_icon(glyph: Icon, size: f32, color: Rgba) -> AnyElement {
    let svg = icon(glyph, size).text_color(color);
    if glyph == Icon::StatusRunning {
        Spinner {
            glyph,
            color,
            svg: Some(svg),
        }
        .into_any_element()
    } else {
        svg.into_any_element()
    }
}

/// `svg` turning once per [`motion::SPIN`] on the app's [`SpinClock`].
///
/// Inside a [`spin_scope`], it leaves its place empty and a [`Spinners`]
/// draws it instead, so turning it doesn't draw the scope's view again.
struct Spinner {
    glyph: Icon,
    color: Rgba,
    svg: Option<Svg>,
}

/// The phase every spinner shares, the views it redraws, and where the
/// spinners of each scope are: each view that painted a visible spinner
/// gets one redraw a frame later, however many it painted, and none once
/// it paints none.
struct SpinClock {
    epoch: Instant,
    pending: HashSet<EntityId>,
    /// The scope being painted.
    painting: Option<EntityId>,
    /// The visible spinners each scope last painted, kept while its view
    /// reuses that paint.
    slots: HashMap<EntityId, Vec<Slot>>,
}

/// A spinner a [`Spinners`] draws for its scope.
#[derive(Clone, Debug, PartialEq)]
struct Slot {
    glyph: Icon,
    color: Rgba,
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
}

impl Global for SpinClock {}

impl Default for SpinClock {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            pending: HashSet::new(),
            painting: None,
            slots: HashMap::new(),
        }
    }
}

/// A 14 px ring looks smooth at 30 frames a second, and redraws the
/// window half as often as at the display's rate.
const SPIN_FRAME: Duration = Duration::from_micros(1_000_000 / 30);

impl SpinClock {
    /// How far the spinners have turned, from 0 to 1. The elapsed time
    /// is reduced to one turn before it becomes a float, so the phase
    /// keeps its precision however long the app runs.
    fn turn(cx: &mut App) -> f32 {
        let elapsed = cx.default_global::<SpinClock>().epoch.elapsed().as_nanos();
        let period = motion::SPIN.as_nanos().max(1);
        (elapsed % period) as f32 / period as f32
    }

    /// Books the drawing view's redraw a frame from now, unless it has one
    /// or the window isn't on screen: once it is again, the window draws
    /// and the spinners book again. The timer runs on the app, so a closed
    /// window can't strand the booking.
    fn book(window: &mut Window, cx: &mut App) {
        if !window.is_visible() {
            return;
        }
        let view = window.current_view();
        let handle = window.window_handle();
        if !cx.default_global::<SpinClock>().pending.insert(view) {
            return;
        }
        cx.spawn(async move |cx| {
            cx.background_executor().timer(SPIN_FRAME).await;
            cx.update(|cx| {
                cx.global_mut::<SpinClock>().pending.remove(&view);
                let _ = handle.update(cx, |_, window, cx| {
                    if window.is_visible() {
                        cx.notify(view);
                    }
                });
            });
        })
        .detach();
    }
}

/// `child`, whose spinners a [`Spinners`] given `scope` draws. `scope`
/// is the entity of the view that renders it, which a frame can reuse
/// without painting the spinners: they keep turning in the layer, at the
/// layer's opacity rather than theirs.
pub fn spin_scope(scope: EntityId, child: impl IntoElement) -> impl IntoElement {
    SpinScope {
        scope,
        child: Some(child.into_any_element()),
    }
}

struct SpinScope {
    scope: EntityId,
    child: Option<AnyElement>,
}

impl IntoElement for SpinScope {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for SpinScope {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let mut child = self.child.take().expect("a spin scope is laid out once");
        (child.request_layout(window, cx), child)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        child: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        child: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let clock = cx.default_global::<SpinClock>();
        clock.slots.insert(self.scope, Vec::new());
        let outer = clock.painting.replace(self.scope);
        child.paint(window, cx);
        cx.global_mut::<SpinClock>().painting = outer;
    }
}

/// How many spinners the layers turn: those visible when their scopes
/// last painted.
pub fn visible_spinners(cx: &mut App) -> usize {
    let clock = cx.default_global::<SpinClock>();
    clock.slots.values().map(Vec::len).sum()
}

/// Forgets the spinners `scope` painted, once its view is gone.
pub fn forget_spin_scope(scope: EntityId, cx: &mut App) {
    cx.default_global::<SpinClock>().slots.remove(&scope);
}

/// Draws the spinners of its scopes where they last painted, over them,
/// and keeps them turning. Draw it after the scopes and before what covers
/// them. A view of its own, a tick draws it without notifying the view
/// that holds it.
pub struct Spinners {
    scopes: Vec<EntityId>,
}

impl Spinners {
    pub fn new(scopes: Vec<EntityId>) -> Self {
        Self { scopes }
    }
}

impl Render for Spinners {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        SpinLayer(self.scopes.clone())
    }
}

struct SpinLayer(Vec<EntityId>);

impl IntoElement for SpinLayer {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for SpinLayer {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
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
            position: Position::Absolute,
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
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // Taken out while painting, which can't paint more of them.
        let slots: Vec<(EntityId, Vec<Slot>)> = {
            let clock = cx.default_global::<SpinClock>();
            (self.0.iter())
                .filter_map(|scope| Some((*scope, clock.slots.remove(scope)?)))
                .collect()
        };
        if slots.iter().all(|(_, slots)| slots.is_empty()) {
            cx.default_global::<SpinClock>().slots.extend(slots);
            return;
        }
        #[cfg(test)]
        tests::LAYER_PAINTS.with(|n| n.set(n.get() + 1));
        let still = cx.reduce_motion();
        let turn = if still { 0. } else { SpinClock::turn(cx) };
        let scale = window.scale_factor();
        for slot in slots.iter().flat_map(|(_, slots)| slots) {
            // As `Svg` turns its glyph: about its center.
            let center = slot.bounds.center();
            let matrix = TransformationMatrix::unit()
                .translate(center.scale(scale))
                .rotate(percentage(turn).into())
                .translate(center.scale(-scale));
            window.with_content_mask(Some(slot.mask), |window| {
                let path = SharedString::new_static(slot.glyph.path());
                let _ = window.paint_svg(slot.bounds, path, None, matrix, slot.color.into(), cx);
            });
        }
        cx.default_global::<SpinClock>().slots.extend(slots);
        if !still {
            SpinClock::book(window, cx);
        }
    }
}

impl IntoElement for Spinner {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Spinner {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let svg = self.svg.take().expect("a spinner is laid out once");
        let svg = if cx.reduce_motion() {
            svg
        } else {
            let turn = SpinClock::turn(cx);
            svg.with_transformation(Transformation::rotate(percentage(turn)))
        };
        let mut element = svg.into_any_element();
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        element: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // A spinner scrolled or clipped out of sight doesn't keep its
        // view redrawing.
        let mask = window.content_mask();
        let visible = mask.bounds.intersects(&bounds);
        let clock = cx.default_global::<SpinClock>();
        if let Some(scope) = clock.painting {
            if visible {
                let slot = Slot {
                    glyph: self.glyph,
                    color: self.color,
                    bounds,
                    mask,
                };
                clock.slots.entry(scope).or_default().push(slot);
            }
            return;
        }
        if !cx.reduce_motion() && visible {
            SpinClock::book(window, cx);
        }
        element.paint(window, cx);
    }
}

/// The app's icons, then `chasm-ui`'s.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match ICONS.iter().find(|(name, _)| *name == path) {
            Some((_, bytes)) => Ok(Some(Cow::Borrowed(*bytes))),
            None => chasm_ui::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut list = chasm_ui::assets::Assets.list(path)?;
        list.extend(
            ICONS
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::new_static(name)),
        );
        Ok(list)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;

    use gpui::{
        Context, Entity, Render, TestAppContext, VisualTestContext, WindowVisibility, div, relative,
    };

    use super::*;

    thread_local! {
        /// How many frames a spin layer drew spinners in, on this thread.
        pub static LAYER_PAINTS: Cell<usize> = const { Cell::new(0) };
        static ROW_RENDERS: Cell<usize> = const { Cell::new(0) };
    }

    pub fn layer_paints() -> usize {
        LAYER_PAINTS.with(Cell::get)
    }

    /// A cached view with a turning spinner, as the sidebar is.
    struct Rows {
        running: bool,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            ROW_RENDERS.with(|n| n.set(n.get() + 1));
            let glyph = if self.running {
                Icon::StatusRunning
            } else {
                Icon::StatusIdle
            };
            let rows = div()
                .size_full()
                .child(status_icon(glyph, 14., gpui::rgb(0x336699)));
            spin_scope(cx.entity_id(), rows)
        }
    }

    struct Root {
        rows: Entity<Rows>,
        spinners: Entity<Spinners>,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mut style = div().w(px(200.)).h(relative(1.));
            let style = style.style().clone();
            div()
                .size_full()
                .relative()
                .child(self.rows.clone().cached(style))
                .child(self.spinners.clone())
        }
    }

    fn mount(cx: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
        cx.add_window_view(|window, cx| {
            // As the shell draws again once shown.
            cx.observe_window_visibility(window, |_, _, _, cx| cx.notify())
                .detach();
            let rows = cx.new(|_| Rows { running: true });
            let spinners = cx.new(|_| Spinners::new(vec![rows.entity_id()]));
            Root { rows, spinners }
        })
    }

    fn tick(cx: &mut VisualTestContext, frames: u32) {
        for _ in 0..frames {
            cx.executor().advance_clock(SPIN_FRAME);
            cx.run_until_parked();
        }
    }

    fn renders() -> usize {
        ROW_RENDERS.with(Cell::get)
    }

    #[gpui::test]
    fn ticks_turn_spinners_without_drawing_their_view(cx: &mut TestAppContext) {
        let (root, cx) = mount(cx);
        cx.run_until_parked();
        let (rows, painted) = (renders(), layer_paints());
        assert!(painted > 0, "the layer drew no spinner");
        let notified = std::rc::Rc::new(Cell::new(0));
        let _observe = cx.update(|_, cx| {
            let notified = notified.clone();
            cx.observe(&root, move |_, _| notified.set(notified.get() + 1))
        });

        tick(cx, 5);
        assert!(layer_paints() >= painted + 5, "the spinner stopped turning");
        assert_eq!(renders(), rows, "a tick drew the spinner's view");
        assert_eq!(
            notified.get(),
            0,
            "a tick notified the view holding the layer"
        );

        // Notified, the view draws again and its spinner with it; gone,
        // the spinner stops turning.
        let rows = root.read_with(cx, |root, _| root.rows.clone());
        rows.update(cx, |rows, cx| {
            rows.running = false;
            cx.notify();
        });
        cx.run_until_parked();
        let painted = layer_paints();
        tick(cx, 5);
        assert_eq!(layer_paints(), painted, "a stopped spinner kept turning");
    }

    #[gpui::test]
    fn spinners_stop_while_the_window_is_hidden(cx: &mut TestAppContext) {
        let (_root, cx) = mount(cx);
        cx.run_until_parked();
        cx.simulate_visibility_change(WindowVisibility::Hidden);
        tick(cx, 2);
        let painted = layer_paints();
        tick(cx, 10);
        assert_eq!(
            layer_paints(),
            painted,
            "a hidden window's spinners kept ticking"
        );
        // Shown again, the window draws and its spinners book again.
        cx.simulate_visibility_change(WindowVisibility::Visible);
        cx.run_until_parked();
        let shown = layer_paints();
        assert!(shown > painted, "the shown window didn't draw");
        tick(cx, 3);
        assert!(layer_paints() >= shown + 3, "the spinners didn't resume");
    }
}
