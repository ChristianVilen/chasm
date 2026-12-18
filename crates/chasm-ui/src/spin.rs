//! Shared animation clock and composited ink layer for spinners, shimmers,
//! and pulsing carets.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Background, Bounds, ContentMask, Corners, Div, ElementId, EntityId, Font,
    Global, GlobalElementId, Hsla, InspectorElementId, LayoutId, Pixels, Position, Rgba,
    SharedString, Size, Style, Svg, TextAlign, TextRun, Transformation, TransformationMatrix,
    Window, div, fill, percentage, prelude::*, size,
};

use crate::tokens::motion;

/// Predicate that overrides `window.is_visible()` when deciding whether to
/// schedule animation frames (e.g. for offscreen controlled demos).
pub struct WindowShown(pub fn(&Window) -> bool);

impl Global for WindowShown {}

fn window_shown(window: &Window, cx: &App) -> bool {
    cx.try_global::<WindowShown>()
        .map_or_else(|| window.is_visible(), |shown| (shown.0)(window))
}

/// Wraps `svg` (with static asset `path` and `color`) so it turns on the
/// shared [`SpinClock`], or leaves its place to a [`Spinners`] layer inside a
/// [`spin_scope`].
pub fn spinner(path: &'static str, color: Rgba, svg: Svg) -> AnyElement {
    Spinner {
        path,
        color,
        svg: Some(svg),
    }
    .into_any_element()
}

/// `svg` turning once per [`motion::SPIN`] on the app's [`SpinClock`].
///
/// Inside a [`spin_scope`], it leaves its place empty and a [`Spinners`]
/// draws it instead, so turning it doesn't draw the scope's view again.
struct Spinner {
    path: &'static str,
    color: Rgba,
    svg: Option<Svg>,
}

/// The phase every spinner shares, the views it redraws, and where the
/// spinners of each scope are: each view that painted a visible spinner
/// gets one redraw a frame later, however many it painted, and none once
/// it paints none. Shimmering text and blinking carets go the same way.
struct SpinClock {
    epoch: Instant,
    /// The views booked to redraw, and when.
    pending: HashMap<EntityId, Instant>,
    /// The scope being painted.
    painting: Option<EntityId>,
    /// The [`ink_frame`] around what is being painted.
    frame: Frame,
    /// The visible spinners each scope last painted, kept while its view
    /// reuses that paint.
    slots: HashMap<EntityId, Vec<Slot>>,
}

/// A spinner, shimmer or caret a [`Spinners`] draws for its scope.
#[derive(Clone, Debug, PartialEq)]
struct Slot {
    ink: Ink,
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    frame: Frame,
}

/// What an [`ink_frame`] does to the ink in it: draws it at `opacity`,
/// and under `fade`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    opacity: f32,
    fade: Option<(Bounds<Pixels>, Background)>,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            opacity: 1.,
            fade: None,
        }
    }
}

/// What a [`Slot`] draws.
#[derive(Clone, Debug, PartialEq)]
enum Ink {
    /// `glyph` turning.
    Glyph { path: &'static str, color: Rgba },
    /// See [`shimmer`].
    Shimmer(ShimmerText),
    /// See [`caret`].
    Caret { color: Hsla, radius: Pixels },
    /// See [`pulse`].
    Pulse {
        color: Hsla,
        radius: Pixels,
        low: f32,
        period: Duration,
    },
}

impl Ink {
    /// How long one frame of the ink lasts.
    fn frame(&self) -> Duration {
        match self {
            Ink::Glyph { .. } | Ink::Shimmer(_) | Ink::Pulse { .. } => SPIN_FRAME,
            Ink::Caret { .. } => CARET_FRAME,
        }
    }

    /// Draws the ink in `bounds` at `opacity`, as far into its loop as
    /// the clock is, or at its start when `still`.
    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        opacity: f32,
        still: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        match self {
            Ink::Glyph { path, color } => {
                let turn = if still {
                    0.
                } else {
                    SpinClock::phase(motion::SPIN, cx)
                };
                // As `Svg` turns its glyph: about its center.
                let scale = window.scale_factor();
                let center = bounds.center();
                let matrix = TransformationMatrix::unit()
                    .translate(center.scale(scale))
                    .rotate(percentage(turn).into())
                    .translate(center.scale(-scale));
                let path = SharedString::new_static(path);
                let color = Hsla::from(*color).opacity(opacity);
                let _ = window.paint_svg(bounds, path, None, matrix, color, cx);
            }
            Ink::Shimmer(text) => {
                let delta = if still {
                    0.
                } else {
                    SpinClock::phase(motion::SHIMMER, cx)
                };
                text.paint(bounds.origin, delta, opacity, window, cx);
            }
            Ink::Caret { color, radius } => {
                // Breathes from its full color down to CARET_DIM of it
                // and back; held at full when still.
                let delta = if still {
                    0.
                } else {
                    SpinClock::phase(motion::CARET_PULSE, cx)
                };
                let alpha = breath(CARET_DIM, delta);
                let color = color.opacity(color.a * alpha * opacity);
                window.paint_quad(fill(bounds, color).corner_radii(Corners::all(*radius)));
            }
            Ink::Pulse {
                color,
                radius,
                low,
                period,
            } => {
                let delta = if still {
                    0.
                } else {
                    SpinClock::phase(*period, cx)
                };
                let color = color.opacity(breath(*low, delta) * opacity);
                window.paint_quad(fill(bounds, color).corner_radii(Corners::all(*radius)));
            }
        }
    }
}

impl Global for SpinClock {}

impl Default for SpinClock {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            pending: HashMap::new(),
            painting: None,
            frame: Frame::default(),
            slots: HashMap::new(),
        }
    }
}

/// An opacity breathing from 1 down to `low` and back, `delta` of the
/// way through one breath.
fn breath(low: f32, delta: f32) -> f32 {
    let wave = 0.5 + 0.5 * (delta * std::f32::consts::TAU).cos();
    low + (1. - low) * wave
}

/// How faint the streaming caret gets at the low of its breath, as a
/// share of its color's opacity (`caret-pulse`'s `opacity: .35`).
const CARET_DIM: f32 = 0.35;

/// The caret's slow breath looks smooth at 15 frames a second.
const CARET_FRAME: Duration = Duration::from_micros(1_000_000 / 15);

/// A 14 px ring looks smooth at 30 frames a second, and redraws the
/// window half as often as at the display's rate.
pub const SPIN_FRAME: Duration = Duration::from_micros(1_000_000 / 30);

impl SpinClock {
    /// How far into a loop of `period` the clock is, from 0 to 1. The
    /// elapsed time is reduced to one loop before it becomes a float, so
    /// the phase keeps its precision however long the app runs.
    fn phase(period: Duration, cx: &mut App) -> f32 {
        let elapsed = cx.default_global::<SpinClock>().epoch.elapsed().as_nanos();
        let period = period.as_nanos().max(1);
        (elapsed % period) as f32 / period as f32
    }

    /// Books the drawing view's redraw `delay` from now, unless it has one
    /// as soon or the window isn't on screen: once it is again, the window
    /// draws and the spinners book again. The timer runs on the app, so a
    /// closed window can't strand the booking.
    fn book(delay: Duration, window: &mut Window, cx: &mut App) {
        if !window_shown(window, cx) {
            return;
        }
        let view = window.current_view();
        let handle = window.window_handle();
        let due = Instant::now() + delay;
        let pending = &mut cx.default_global::<SpinClock>().pending;
        if pending.get(&view).is_some_and(|booked| *booked <= due) {
            return;
        }
        pending.insert(view, due);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(delay).await;
            cx.update(|cx| {
                // A sooner booking replaced this one.
                let pending = &mut cx.global_mut::<SpinClock>().pending;
                if pending.get(&view) != Some(&due) {
                    return;
                }
                pending.remove(&view);
                let _ = handle.update(cx, |_, window, cx| {
                    if window_shown(window, cx) {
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

/// `child` drawn at `opacity`, with its spinners, shimmers and carets,
/// which a [`Spinners`] draws, drawn so too. It fills what holds it, and
/// `child` should fill it.
pub fn ink_frame(opacity: f32, child: impl IntoElement) -> InkFrame {
    InkFrame {
        opacity,
        fade: None,
        child: Some(child.into_any_element()),
    }
}

/// See [`ink_frame`].
pub struct InkFrame {
    opacity: f32,
    fade: Option<(Pixels, Background)>,
    child: Option<AnyElement>,
}

impl InkFrame {
    /// Covers the spinners, shimmers and carets in the frame's bottom
    /// `height` with `background`, as what the frame's holder draws over
    /// its child there covers the rest.
    pub fn fade_bottom(mut self, height: Pixels, background: Background) -> Self {
        self.fade = Some((height, background));
        self
    }
}

impl IntoElement for InkFrame {
    type Element = Div;

    fn into_element(self) -> Div {
        div()
            .size_full()
            .opacity(self.opacity)
            .child(FrameInk(self))
    }
}

/// The part of an [`InkFrame`] inside its opacity.
struct FrameInk(InkFrame);

impl IntoElement for FrameInk {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for FrameInk {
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
        let mut child = self.0.child.take().expect("an ink frame is laid out once");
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
        bounds: Bounds<Pixels>,
        child: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let clock = cx.default_global::<SpinClock>();
        let outer = clock.frame;
        let fade = self.0.fade.map(|(height, background)| {
            let mut band = bounds;
            band.origin.y = bounds.bottom() - height;
            band.size.height = height;
            (band, background)
        });
        clock.frame = Frame {
            opacity: outer.opacity * self.0.opacity,
            fade: fade.or(outer.fade),
        };
        child.paint(window, cx);
        cx.global_mut::<SpinClock>().frame = outer;
    }
}

/// How many spinners the layers turn: those visible when their scopes
/// last painted.
pub fn visible_spinners(cx: &mut App) -> usize {
    let clock = cx.default_global::<SpinClock>();
    (clock.slots.values().flatten())
        .filter(|slot| matches!(slot.ink, Ink::Glyph { .. }))
        .count()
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

    /// Draws these scopes' ink from the next frame on, in this order.
    pub fn set_scopes(&mut self, scopes: Vec<EntityId>) {
        self.scopes = scopes;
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
        LAYER_PAINTS.with(|n| n.set(n.get() + 1));
        let still = cx.reduce_motion();
        let mut next = None::<Duration>;
        for slot in slots.iter().flat_map(|(_, slots)| slots) {
            window.with_content_mask(Some(slot.mask), |window| {
                slot.ink
                    .paint(slot.bounds, slot.frame.opacity, still, window, cx);
                // Where the frame's holder fades what it holds, over the
                // ink's own place, which has nothing else in it.
                if let Some((band, background)) = slot.frame.fade {
                    let over = band.intersect(&slot.bounds);
                    if !over.is_empty() {
                        window.with_content_mask(Some(ContentMask { bounds: over }), |window| {
                            window.paint_quad(fill(band, background));
                        });
                    }
                }
            });
            let frame = slot.ink.frame();
            next = Some(next.map_or(frame, |next| next.min(frame)));
        }
        cx.default_global::<SpinClock>().slots.extend(slots);
        if let Some(next) = next
            && !still
        {
            SpinClock::book(next, window, cx);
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
            let turn = SpinClock::phase(motion::SPIN, cx);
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
        let ink = Ink::Glyph {
            path: self.path,
            color: self.color,
        };
        if !hand_over(ink, bounds, window, cx) {
            element.paint(window, cx);
        }
    }
}

/// Inside a [`spin_scope`], leaves `ink` for the scope's [`Spinners`] to
/// draw and returns `true`. Outside one, books the drawing view's redraw
/// and returns `false`, for the caller to draw it. Ink scrolled or
/// clipped out of sight does neither, so it doesn't keep a view
/// redrawing.
fn hand_over(ink: Ink, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> bool {
    let mask = window.content_mask();
    let visible = mask.bounds.intersects(&bounds);
    let clock = cx.default_global::<SpinClock>();
    if let Some(scope) = clock.painting {
        if visible {
            let frame = clock.frame;
            let slot = Slot {
                ink,
                bounds,
                mask,
                frame,
            };
            clock.slots.entry(scope).or_default().push(slot);
        }
        return true;
    }
    if !cx.reduce_motion() && visible {
        SpinClock::book(ink.frame(), window, cx);
    }
    false
}

/// `text` with a highlight sweeping across it (`.shimmer`): a repeating
/// `low` to `high` to `low` gradient twice the text's width, whose peak
/// moves from the text's left edge to twice its width once per
/// [`motion::SHIMMER`], sampled per character. In the surrounding font,
/// one line tall.
pub fn shimmer(text: impl Into<SharedString>, low: Rgba, high: Rgba) -> AnyElement {
    Live::Shimmer {
        text: text.into(),
        low,
        high,
    }
    .into_any_element()
}

/// A box `size` large at the design's text size, scaled with the
/// window's rem, with corners of `radius`, breathing once per
/// [`motion::CARET_PULSE`].
pub fn caret(size: Size<Pixels>, radius: Pixels, color: Hsla) -> AnyElement {
    Live::Caret {
        size,
        radius,
        color,
    }
    .into_any_element()
}

/// A box `size` large at the design's text size, scaled with the
/// window's rem as are its corners of `radius`, in `color` breathing from
/// full opacity down to `low` of it and back once per `period`. It draws
/// on the [`SpinClock`] at a spinner's frame rate, so beside a spinner it
/// adds no frames.
pub fn pulse(
    size: Size<Pixels>,
    radius: Pixels,
    color: Hsla,
    low: f32,
    period: Duration,
) -> AnyElement {
    Live::Pulse {
        size,
        radius,
        color,
        low,
        period,
    }
    .into_any_element()
}

/// Paints a [`caret`] at `bounds`, for a drawing that places it itself,
/// such as text with the caret after its last word.
pub fn paint_caret(
    bounds: Bounds<Pixels>,
    radius: Pixels,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let ink = Ink::Caret { color, radius };
    if !hand_over(ink.clone(), bounds, window, cx) {
        ink.paint(bounds, 1., cx.reduce_motion(), window, cx);
    }
}

/// Text a [`shimmer`] shaped, and its colors.
#[derive(Clone, Debug, PartialEq)]
struct ShimmerText {
    text: SharedString,
    font: Font,
    font_size: Pixels,
    line_height: Pixels,
    low: Rgba,
    high: Rgba,
}

impl ShimmerText {
    /// Paints the text with the gradient's peak `delta` of the way
    /// through its loop.
    fn paint(
        &self,
        origin: gpui::Point<Pixels>,
        delta: f32,
        opacity: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let n = self.text.chars().count().max(1) as f32;
        // The gradient tiles every two widths, so the distance to the
        // nearest peak wraps and the loop has no seam.
        let peak = 2. * delta;
        let runs: Vec<TextRun> = (self.text.chars().enumerate())
            .map(|(i, c)| {
                let x = (i as f32 + 0.5) / n;
                let d = (x - peak).rem_euclid(2.);
                let t = (1. - d.min(2. - d)).clamp(0., 1.);
                TextRun {
                    len: c.len_utf8(),
                    font: self.font.clone(),
                    color: Hsla::from(crate::tokens::color::mix(self.high, t, self.low))
                        .opacity(opacity),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }
            })
            .collect();
        let line = window
            .text_system()
            .shape_line(self.text.clone(), self.font_size, &runs, None);
        let _ = line.paint(origin, self.line_height, TextAlign::Left, None, window, cx);
    }
}

/// A [`shimmer`], [`caret`] or [`pulse`].
enum Live {
    Shimmer {
        text: SharedString,
        low: Rgba,
        high: Rgba,
    },
    Caret {
        size: Size<Pixels>,
        radius: Pixels,
        color: Hsla,
    },
    Pulse {
        size: Size<Pixels>,
        radius: Pixels,
        color: Hsla,
        low: f32,
        period: Duration,
    },
}

impl IntoElement for Live {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Live {
    type RequestLayoutState = Ink;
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
    ) -> (LayoutId, Ink) {
        let (extent, ink) = match self {
            Live::Shimmer { text, low, high } => {
                // As `StyledText` lays out text.
                let style = window.text_style();
                let rem = window.rem_size();
                let font_size = style.font_size.to_pixels(rem);
                let line_height =
                    window.pixel_snap(style.line_height.to_pixels(font_size.into(), rem));
                let text = ShimmerText {
                    text: text.clone(),
                    font: style.font(),
                    font_size,
                    line_height,
                    low: *low,
                    high: *high,
                };
                let run = TextRun {
                    len: text.text.len(),
                    font: text.font.clone(),
                    color: Hsla::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let width = window
                    .text_system()
                    .shape_line(text.text.clone(), font_size, &[run], None)
                    .width;
                (size(width.ceil(), line_height), Ink::Shimmer(text))
            }
            Live::Caret {
                size,
                radius,
                color,
            } => (
                size.map(|d| d * (window.rem_size() / crate::tokens::REM)),
                Ink::Caret {
                    color: *color,
                    radius: *radius,
                },
            ),
            Live::Pulse {
                size,
                radius,
                color,
                low,
                period,
            } => {
                let scale = window.rem_size() / crate::tokens::REM;
                (
                    size.map(|d| d * scale),
                    Ink::Pulse {
                        color: *color,
                        radius: *radius * scale,
                        low: *low,
                        period: *period,
                    },
                )
            }
        };
        let style = Style {
            flex_shrink: 0.,
            size: extent.map(Into::into),
            ..Style::default()
        };
        (window.request_layout(style, None, cx), ink)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Ink,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        ink: &mut Ink,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if !hand_over(ink.clone(), bounds, window, cx) {
            // The window's opacity for the element applies to it here.
            ink.paint(bounds, 1., cx.reduce_motion(), window, cx);
        }
    }
}

thread_local! {
    static LAYER_PAINTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many frames a spin layer drew spinners in, on this thread (for tests).
pub fn layer_paints() -> usize {
    LAYER_PAINTS.with(std::cell::Cell::get)
}

/// The `(opacity, has_fade)` of every active slot across all scopes (for tests).
pub fn slot_frames(cx: &mut App) -> Vec<(f32, bool)> {
    let clock = cx.default_global::<SpinClock>();
    clock
        .slots
        .values()
        .flatten()
        .map(|slot| (slot.frame.opacity, slot.frame.fade.is_some()))
        .collect()
}

/// The shimmers the layers draw for `scopes`, as of their last paint (for tests).
pub fn shimmers(scopes: &[EntityId], cx: &mut App) -> usize {
    let clock = cx.default_global::<SpinClock>();
    (scopes.iter().filter_map(|scope| clock.slots.get(scope)))
        .flatten()
        .filter(|slot| matches!(slot.ink, Ink::Shimmer(_)))
        .count()
}
