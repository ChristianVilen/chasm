//! Drawing a view that is sometimes cached and sometimes not.
//!
//! GPUI's cached view keeps the range of the frame it was last drawn in,
//! and replays that range from the frame before. A cached parent's replay
//! carries its cached children's ranges along unchanged, so they still
//! point into an older frame. While the parent stays cached that is
//! harmless: one that renders again renders them again. Drawn uncached,
//! though, it lets each child replay its stale range, which reads the wrong
//! text layouts and panics in `LineLayoutCache::reuse_layouts` once the
//! range is out of bounds.

use gpui::{AnyElement, Entity, IntoElement, Render, StyleRefinement, Styled};

/// Whether the cached views inside a view that is drawn cached in some
/// frames and uncached in others may replay their caches.
#[derive(Default)]
pub(super) struct ReplayGuard {
    /// Whether the last frame drew the view as a cached view.
    cached: bool,
    /// Whether the view rendered since the last frame began.
    rendered: bool,
    /// Whether this frame draws the views cached inside it afresh.
    fresh: bool,
}

impl ReplayGuard {
    /// Begins a frame that draws the view `cached` or not.
    pub fn frame(&mut self, cached: bool) {
        let rendered = std::mem::take(&mut self.rendered);
        let replayed = self.cached && !rendered;
        self.fresh = !cached && replayed;
        self.cached = cached;
    }

    /// Notes that the view rendered, from its `render`.
    pub fn rendered(&mut self) {
        self.rendered = true;
    }

    /// `view`, cached inside the guarded view and filling its parent: drawn
    /// from its cache, unless that holds what an older frame drew.
    pub fn child<V: Render>(&self, view: Entity<V>) -> AnyElement {
        if self.fresh {
            view.into_any_element()
        } else {
            view.cached(StyleRefinement::default().size_full())
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{
        AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString,
        StyleRefinement, Styled, TestAppContext, TextRun, Window, canvas, div, px,
    };

    use super::ReplayGuard;

    /// Shapes `n` lines, as the sidebar measures its text, ahead of the
    /// guarded view in the frame.
    fn shape(n: usize, window: &mut Window) {
        for i in 0..n {
            let text = SharedString::from(format!("line {i}"));
            let run = TextRun {
                len: text.len(),
                font: gpui::font("Helvetica"),
                color: gpui::black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window.text_system().shape_line(text, px(12.), &[run], None);
        }
    }

    /// A terminal's screen, cached inside the pane.
    struct Leaf;

    impl Render for Leaf {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    /// The shell's pane.
    struct Pane {
        leaf: Entity<Leaf>,
        guard: Rc<RefCell<ReplayGuard>>,
        guarded: bool,
    }

    impl Render for Pane {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let mut guard = self.guard.borrow_mut();
            guard.rendered();
            let leaf = if self.guarded {
                guard.child(self.leaf.clone())
            } else {
                (self.leaf.clone())
                    .cached(StyleRefinement::default().size_full())
                    .into_any_element()
            };
            div().size_full().child(leaf)
        }
    }

    /// The window's root, which draws the pane cached or not.
    struct Root {
        pane: Entity<Pane>,
        guard: Rc<RefCell<ReplayGuard>>,
        lines: usize,
        cached: bool,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.guard.borrow_mut().frame(self.cached);
            let lines = self.lines;
            let pane = if self.cached {
                (self.pane.clone())
                    .cached(StyleRefinement::default().size_full())
                    .into_any_element()
            } else {
                self.pane.clone().into_any_element()
            };
            div()
                .size_full()
                .child(
                    canvas(move |_, window, _| shape(lines, window), |_, _, _, _| {}).size_full(),
                )
                .child(pane)
        }
    }

    /// Twice: draws the pane cached, replays it in a frame with fewer
    /// lines ahead of it, then draws it uncached. The second time starts
    /// from the caches the first uncached frame left.
    fn replay_then_uncache(cx: &mut TestAppContext, guarded: bool) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let guard = Rc::new(RefCell::new(ReplayGuard::default()));
            let leaf = cx.new(|_| Leaf);
            let pane = cx.new(|_| Pane {
                leaf,
                guard: guard.clone(),
                guarded,
            });
            Root {
                pane,
                guard,
                lines: 18,
                cached: true,
            }
        });
        let mut draw = |lines, cached| {
            root.update(cx, |root, cx| {
                root.lines = lines;
                root.cached = cached;
                cx.notify();
            });
            cx.run_until_parked();
        };
        for lines in [18, 7] {
            draw(lines, true);
            draw(lines, true);
            draw(0, true);
            draw(0, false);
        }
    }

    #[gpui::test]
    fn an_uncached_frame_after_a_replay_draws_the_cached_children_afresh(cx: &mut TestAppContext) {
        replay_then_uncache(cx, true);
    }

    /// What the guard prevents, which a GPUI that replays only ranges of
    /// the frame before would no longer do.
    #[gpui::test]
    #[should_panic(expected = "out of range for slice of length 0")]
    fn unguarded_children_replay_an_older_frame(cx: &mut TestAppContext) {
        replay_then_uncache(cx, false);
    }
}
