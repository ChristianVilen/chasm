//! The app's icons, from the HTML prototype, served beside `chasm-ui`'s.
//! Each is drawn in one color: an `svg()` paints it in its text color.

use std::borrow::Cow;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use chasm_ui::tokens::motion;
use gpui::{
    AnyElement, App, AssetSource, Bounds, ElementId, EntityId, Global, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, Result, Rgba, SharedString, Svg, Transformation, Window,
    percentage, prelude::*, px, svg,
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
        Spinner(Some(svg)).into_any_element()
    } else {
        svg.into_any_element()
    }
}

/// `svg` turning once per [`motion::SPIN`] on the app's [`SpinClock`].
struct Spinner(Option<Svg>);

/// The phase every spinner shares, and the views it redraws: each view
/// that painted a visible spinner gets one redraw a frame later, however
/// many it painted, and none once it paints none.
struct SpinClock {
    epoch: Instant,
    pending: HashSet<EntityId>,
}

impl Global for SpinClock {}

impl Default for SpinClock {
    fn default() -> Self {
        Self {
            epoch: Instant::now(),
            pending: HashSet::new(),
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

    /// Books the drawing view's redraw a frame from now, unless it has one.
    /// The timer runs on the app, so a closed window can't strand the
    /// booking.
    fn book(window: &mut Window, cx: &mut App) {
        let view = window.current_view();
        let handle = window.window_handle();
        if !cx.default_global::<SpinClock>().pending.insert(view) {
            return;
        }
        cx.spawn(async move |cx| {
            cx.background_executor().timer(SPIN_FRAME).await;
            cx.update(|cx| {
                cx.global_mut::<SpinClock>().pending.remove(&view);
                let _ = handle.update(cx, |_, _, cx| cx.notify(view));
            });
        })
        .detach();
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
        let svg = self.0.take().expect("a spinner is laid out once");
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
        if !cx.reduce_motion() && window.content_mask().bounds.intersects(&bounds) {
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
