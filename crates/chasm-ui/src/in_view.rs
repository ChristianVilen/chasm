//! Rows of a scroll area that are built only while they are in view.

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Display, Element, ElementId, FlexDirection,
    GlobalElementId, InspectorElementId, IntoElement, LayoutId, Overflow, Pixels, Rems, Style,
    Window, div, prelude::*, px, relative,
};

/// Takes the width it is given and `height`, and draws what `build` makes
/// there, which it calls only if that is in view.
pub fn in_view<E: IntoElement>(
    height: Rems,
    build: impl FnOnce(&mut Window, &mut App) -> E + 'static,
) -> InView {
    InView {
        height,
        build: Some(Box::new(|window, cx| build(window, cx).into_any_element())),
    }
}

type Build = Box<dyn FnOnce(&mut Window, &mut App) -> AnyElement>;

pub struct InView {
    height: Rems,
    build: Option<Build>,
}

impl IntoElement for InView {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for InView {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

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
        let mut style = Style {
            flex_shrink: 0.,
            ..Style::default()
        };
        style.size.width = relative(1.).into();
        style.size.height = self.height.into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if !bounds.intersects(&window.content_mask().bounds) {
            return None;
        }
        let built = self.build.take()?(window, cx);
        // Laid out by itself, it would be only as wide as it needs.
        let mut child = div()
            .flex()
            .flex_col()
            .w(bounds.size.width)
            .h(bounds.size.height)
            .child(built)
            .into_any_element();
        let space = bounds.size.map(AvailableSpace::Definite);
        child.layout_as_root(space, window, cx);
        child.prepaint_at(bounds.origin, window, cx);
        Some(child)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        child: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = child {
            child.paint(window, cx);
        }
    }
}

/// Takes no height and draws nothing, but is as wide as the widest of
/// `children`.
pub fn width_of(children: impl IntoIterator<Item = AnyElement>) -> WidthOf {
    WidthOf(children.into_iter().collect())
}

pub struct WidthOf(Vec<AnyElement>);

impl IntoElement for WidthOf {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for WidthOf {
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
        let mut style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.,
            ..Style::default()
        };
        style.size.height = px(0.).into();
        // Its children don't count as content to scroll to.
        style.overflow.y = Overflow::Hidden;
        let children: Vec<_> = (self.0.iter_mut())
            .map(|child| child.request_layout(window, cx))
            .collect();
        (window.request_layout(style, children, cx), ())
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
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Context, Render, ScrollHandle, TestAppContext, point, rems};

    use super::*;

    /// A hundred 20 px rows in a 200 px window.
    struct Rows {
        scroll: ScrollHandle,
        built: Rc<RefCell<Vec<usize>>>,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let rows = (0..100).map(|ix| {
                let built = self.built.clone();
                in_view(rems(1.25), move |_, _| {
                    built.borrow_mut().push(ix);
                    div()
                })
            });
            div()
                .id("rows")
                .h(px(200.))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .children(rows)
        }
    }

    #[gpui::test]
    fn only_rows_in_view_are_built(cx: &mut TestAppContext) {
        let built = Rc::new(RefCell::new(Vec::new()));
        let scroll = ScrollHandle::new();
        let (_, cx) = cx.add_window_view(|_, _| Rows {
            scroll: scroll.clone(),
            built: built.clone(),
        });
        cx.run_until_parked();
        built.borrow_mut().clear();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(*built.borrow(), (0..10).collect::<Vec<_>>());
        // The others still take their room.
        assert_eq!(scroll.max_offset().y, px(1800.));
        built.borrow_mut().clear();
        scroll.set_offset(point(px(0.), px(-1000.)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(*built.borrow(), (50..60).collect::<Vec<_>>());
    }
}
