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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::ty::{CAPTION, LABEL, Typed};
    use gpui::{AvailableSpace, InteractiveElement, ParentElement, Styled, div, size};

    /// As GPUI rounds to device pixels, midpoints toward zero.
    fn snap(y: Pixels, scale: f32) -> Pixels {
        let y = f32::from(y) * scale;
        px((y.abs() - 0.5).ceil().copysign(y) / scale)
    }

    /// Whatever the fonts, the text size and the display, the two draw
    /// their baselines on one row of device pixels.
    #[test]
    fn baselines_meet_on_one_device_pixel() {
        // Ascents and descents in ems: SF, JetBrains Mono, Berkeley Mono,
        // Iosevka Term and Anonymous Pro.
        let ui = (0.967, 0.211);
        let monos = [
            ui,
            (1.02, 0.3),
            (0.956, 0.244),
            (0.965, 0.285),
            (0.818, 0.182),
        ];
        for scale in [1., 1.25, 1.5, 2., 3.] {
            for text_size in 10..=24 {
                let rem = px(16. * text_size as f32 / 14.);
                let below = |ty: Type, (ascent, descent): (f32, f32)| {
                    ty.size.to_pixels(rem) * ((ascent - descent) / 2.)
                };
                let line = snap(LABEL.line.to_pixels(rem), scale);
                let base = below(LABEL, ui);
                for mono in monos {
                    let own = below(CAPTION.mono(), mono);
                    let down = shift(line, own, base, |y| snap(y, scale));
                    let drawn = |y: Pixels| (f32::from(snap(y, scale)) * scale).round();
                    assert_eq!(
                        drawn(down + line / 2. + own),
                        drawn(line / 2. + base),
                        "{mono:?} at {text_size} on {scale}x"
                    );
                }
            }
        }
    }

    /// The text moves within its row, which stays as high as its base
    /// text's line and lays the text out as wide as without the move.
    #[gpui::test]
    fn moving_text_leaves_its_row_as_it_was(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        for text_size in [14., 15., 20.] {
            cx.update(|window, _| window.set_rem_size(px(16. * text_size / 14.)));
            let mut draw = |moved: bool| {
                let space = size(
                    AvailableSpace::Definite(px(300.)),
                    AvailableSpace::MinContent,
                );
                cx.draw(point(px(0.), px(0.)), space, |_, _| {
                    let code = div()
                        .debug_selector(|| "code".to_owned())
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child("a command too long for the row ".repeat(9));
                    let row = div()
                        .debug_selector(|| "row".to_owned())
                        .flex()
                        .items_center()
                        .ty(LABEL)
                        .child(div().flex_none().child("Ran"));
                    match moved {
                        true => row.child(code.beside(CAPTION.mono(), LABEL)),
                        false => row.child(code.ty(CAPTION.mono())),
                    }
                });
                (
                    cx.debug_bounds("row").unwrap(),
                    cx.debug_bounds("code").unwrap(),
                )
            };
            let (row, code) = draw(false);
            let (moved_row, moved_code) = draw(true);
            assert_eq!(moved_row, row);
            assert_eq!(moved_code.left(), code.left());
            assert_eq!(moved_code.right(), code.right());
            assert_eq!(moved_code.size.height, row.size.height);
            assert!(moved_code.top() > row.top());
        }
    }
}
