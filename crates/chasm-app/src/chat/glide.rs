//! Growth at the transcript's end glides into view while the list follows
//! the end, instead of moving everything up a line at a time.
//!
//! The list keeps following its end exactly. For a moment after growth it
//! is laid out taller than the pane by what it grew, so its rows sit where
//! they were with the new lines past the pane's foot, and that extra height
//! eases back to nothing. A row's top is only known once the list has laid
//! it out, so a layout that finds growth is discarded and redone taller,
//! within the same frame.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, DispatchPhase, Element, ElementId,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, IntoElement, LayoutId, ListState,
    Pixels, ScrollEvent, Style, Window, list, prelude::*, px, relative, size,
};

/// How long growth takes to glide into view.
pub(super) const DURATION: Duration = Duration::from_millis(140);

/// Growth of more than this share of the pane's height shows at once.
const LARGE: f32 = 0.8;

/// The glide, and where rows sat in the last layout that stood.
pub(super) struct Glide<K> {
    /// How far the rows were drawn above where they follow to, when the
    /// glide started.
    from: f32,
    started: Option<Instant>,
    /// Rows' tops, above the foot of the list as laid out.
    tops: HashMap<K, Pixels>,
    /// The list's foot, while it is laid out.
    foot: Pixels,
    /// The width laid out last frame, and whether the list followed its end.
    width: Option<Pixels>,
    following: bool,
    /// Tests that place rows exactly turn the glide on themselves.
    pub(super) enabled: bool,
}

impl<K> Default for Glide<K> {
    fn default() -> Self {
        Self {
            from: 0.,
            started: None,
            tops: HashMap::new(),
            foot: px(0.),
            width: None,
            following: false,
            enabled: !cfg!(test),
        }
    }
}

impl<K: Hash + Eq> Glide<K> {
    /// How far below the pane's foot the list's foot is at `now`.
    pub(super) fn offset(&self, now: Instant) -> f32 {
        let Some(started) = self.started else {
            return 0.;
        };
        let t = now.saturating_duration_since(started).as_secs_f32() / DURATION.as_secs_f32();
        if t >= 1. {
            0.
        } else {
            // Ease-out cubic: quick at first, settling at the end.
            self.from * (1. - t).powi(3)
        }
    }

    /// Where the row `key` was last drawn, if it was.
    #[cfg(test)]
    pub(super) fn top(&self, key: &K) -> Option<Pixels> {
        Some(self.foot + *self.tops.get(key)?)
    }

    /// Glides from `offset` below the end, from `now`.
    fn retarget(&mut self, offset: f32, now: Instant) {
        if offset < 0.5 {
            self.stop();
        } else {
            self.from = offset;
            self.started = Some(now);
        }
    }

    /// Ends any glide at once.
    pub(super) fn stop(&mut self) {
        self.from = 0.;
        self.started = None;
    }

    /// How far the rows moved up against the list's foot since `before`,
    /// judged by the topmost row laid out in both.
    fn grown(&self, before: &HashMap<K, Pixels>) -> Option<f32> {
        self.tops
            .iter()
            .filter_map(|(key, &now)| Some((now, *before.get(key)?)))
            .min_by(|a, b| f32::from(a.0).total_cmp(&f32::from(b.0)))
            .map(|(now, before)| f32::from(before - now))
    }
}

/// Renders a row, with the key it is tracked by.
type Rows<K> = dyn Fn(usize, &mut Window, &mut App) -> (Option<K>, AnyElement);

/// A list following its end that glides its growth into view. Rows are
/// tracked by the key `rows` gives with each, which stays with the row as
/// rows come and go.
pub(super) struct GlideList<K> {
    state: Rc<RefCell<Glide<K>>>,
    list: ListState,
    rows: Rc<Rows<K>>,
    bottom_padding: Pixels,
    laid_out: Option<AnyElement>,
}

impl<K: Hash + Eq + Clone + 'static> GlideList<K> {
    pub(super) fn new(
        state: Rc<RefCell<Glide<K>>>,
        list: ListState,
        rows: impl Fn(usize, &mut Window, &mut App) -> (Option<K>, AnyElement) + 'static,
    ) -> Self {
        Self {
            state,
            list,
            rows: Rc::new(rows),
            bottom_padding: px(0.),
            laid_out: None,
        }
    }

    pub(super) fn bottom_padding(mut self, padding: Pixels) -> Self {
        self.bottom_padding = padding;
        self
    }

    /// Lays the list out `extra` taller than `bounds`, from their top.
    fn lay_out(
        &self,
        bounds: Bounds<Pixels>,
        extra: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let height = bounds.size.height + px(extra);
        self.state.borrow_mut().foot = bounds.top() + height;
        let rows = self.rows.clone();
        let state = self.state.clone();
        let mut element = list(self.list.clone(), move |ix, window, cx| {
            let (key, row) = rows(ix, window, cx);
            match key {
                Some(key) => Tracked {
                    key,
                    state: state.clone(),
                    child: row,
                }
                .into_any_element(),
                None => row,
            }
        })
        .w(bounds.size.width)
        .h(height)
        .pb(self.bottom_padding)
        .into_any_element();
        element.prepaint_as_root(
            bounds.origin,
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::Definite(height),
            ),
            window,
            cx,
        );
        element
    }
}

impl<K: Hash + Eq + Clone + 'static> IntoElement for GlideList<K> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<K: Hash + Eq + Clone + 'static> Element for GlideList<K> {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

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
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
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
    ) -> Hitbox {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let now = cx.background_executor().now();
        let following = self.list.is_following_tail();
        let (extra, before, followed) = {
            let mut state = self.state.borrow_mut();
            let same_width = state.width == Some(bounds.size.width);
            // Scrolling away, a jump elsewhere, a resize or Reduce Motion
            // shows the list where it is at once.
            let glides = state.enabled && following && same_width && !cx.reduce_motion();
            if !glides {
                state.stop();
            }
            let before = std::mem::take(&mut state.tops);
            (state.offset(now), before, glides && state.following)
        };
        let pane = f32::from(bounds.size.height);
        let element = window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if !followed {
                return self.lay_out(bounds, extra, window, cx);
            }
            let regrown = window.transact(|window| {
                let element = self.lay_out(bounds, extra, window, cx);
                let state = self.state.borrow();
                let Some(grown) = state.grown(&before) else {
                    return Ok(element);
                };
                // Growth too large to glide shows at once, as does the
                // list's end when it shrinks past where the glide is.
                let target = if grown > pane * LARGE {
                    0.
                } else {
                    (extra + grown).clamp(0., pane)
                };
                if (target - extra).abs() < 0.5 {
                    Ok(element)
                } else {
                    Err(target)
                }
            });
            match regrown {
                Ok(element) => element,
                Err(target) => {
                    {
                        let mut state = self.state.borrow_mut();
                        state.retarget(target, now);
                        state.tops.clear();
                    }
                    self.lay_out(bounds, target, window, cx)
                }
            }
        });
        self.laid_out = Some(element);
        let mut state = self.state.borrow_mut();
        state.width = Some(bounds.size.width);
        state.following = self.list.is_following_tail();
        if state.offset(now) > 0. {
            window.request_animation_frame();
        } else {
            state.stop();
        }
        hitbox
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(element) = self.laid_out.as_mut() {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                element.paint(window, cx);
            });
        }
        // Scroll input shows the list where it is: scrolling up leaves the
        // end where the rows sit, so they don't move.
        let state = self.state.clone();
        let hitbox = hitbox.id;
        window.on_mouse_event(move |_: &ScrollEvent, phase, window, _| {
            if phase == DispatchPhase::Capture && hitbox.should_handle_scroll(window) {
                state.borrow_mut().stop();
            }
        });
    }
}

/// A row that notes where it is laid out.
struct Tracked<K> {
    key: K,
    state: Rc<RefCell<Glide<K>>>,
    child: AnyElement,
}

impl<K: Hash + Eq + Clone + 'static> IntoElement for Tracked<K> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<K: Hash + Eq + Clone + 'static> Element for Tracked<K> {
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
        {
            let mut state = self.state.borrow_mut();
            let top = bounds.top() - state.foot;
            state.tops.insert(self.key.clone(), top);
        }
        self.child.prepaint(window, cx);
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
