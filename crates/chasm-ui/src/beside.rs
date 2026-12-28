//! Text beside text of another role in a row that centres its children,
//! on one baseline to the device pixel; see [`Typed::beside`].
//!
//! [`Typed::beside`]: crate::tokens::ty::Typed::beside

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, Window, point, px,
};

use crate::tokens::ty::Type;

/// An element of one line of text, moved to the baseline that text of
/// another role has beside it. It takes part in its row's layout as the
/// element itself does.
pub struct Beside {
    child: AnyElement,
    ty: Type,
    base: Type,
}

impl Beside {
    /// `child`, whose text is of role `ty` on lines as high as `base`'s.
    pub(crate) fn new(child: impl IntoElement, ty: Type, base: Type) -> Self {
        Self {
            child: child.into_any_element(),
            ty,
            base,
        }
    }
}

/// How far text moves down to the baseline of the text beside it, their
/// lines being `line` high and level, and their baselines `own` and `base`
/// below their lines' middles. GPUI draws a glyph with its baseline on the
/// device pixel nearest it, which `snap` finds, so the move is between
/// those: the difference of the baselines themselves, snapped, can be a
/// pixel off.
fn shift(line: Pixels, own: Pixels, base: Pixels, snap: impl Fn(Pixels) -> Pixels) -> Pixels {
    snap(line / 2. + base) - snap(line / 2. + own)
}

impl IntoElement for Beside {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Beside {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let rem = window.rem_size();
        let down = shift(
            bounds.size.height,
            self.ty.baseline(cx).to_pixels(rem),
            self.base.baseline(cx).to_pixels(rem),
            |y| window.pixel_snap(y),
        );
        window.with_element_offset(point(px(0.), down), |window| {
            self.child.prepaint(window, cx)
        });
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
        self.child.paint(window, cx);
    }
}
