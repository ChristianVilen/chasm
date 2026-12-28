//! Resting the pointer on a worktree's heading shows its card of
//! processes beside the sidebar, after [`peek::DWELL`]. The shell draws
//! the card, over everything, so the sidebar draws nothing as its numbers
//! change; while it shows, chasmd samples the worktree often. The pointer
//! on the heading's buttons ([`controls`]) ends the card, and starts none,
//! so a button's tooltip is the only thing floating there. The heading's
//! diff stats keep the card, which says what they count. The badge of its
//! pull request has a [card](super::pr_card) of its own, and one of the two
//! shows at a time: each stays until the other takes its place.

use chasm_protocol::WorktreeRef;
use gpui::{
    Context, Div, MouseMoveEvent, Pixels, Point, Stateful, Task, WeakEntity, Window, prelude::*,
};

use super::peek::{DWELL, SLOP};
use super::pr_card;

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Idle,
    Dwelling {
        worktree: WorktreeRef,
        at: Point<Pixels>,
    },
    Open {
        worktree: WorktreeRef,
        at: Point<Pixels>,
    },
}

/// The hover over the sidebar's worktree headings: one per window.
pub struct WorktreeHover {
    phase: Phase,
    /// Opens the card once the pointer rested; dropping it cancels it.
    timer: Option<Task<()>>,
    /// A heading pressed under the pointer: no card until it leaves.
    suppressed: Option<WorktreeRef>,
    /// The card was on screen when last asked for.
    drawn: bool,
}

impl WorktreeHover {
    pub fn new() -> Self {
        Self {
            phase: Phase::Idle,
            timer: None,
            suppressed: None,
            drawn: false,
        }
    }

    /// The card to draw in `window`, as [`Self::shown`] has it: none while a
    /// pull request's shows, and no new one while that is about to.
    pub fn draws(&mut self, window: &Window) -> Option<(WorktreeRef, Point<Pixels>)> {
        let free = !pr_card::shows(window) && (self.drawn || !pr_card::rests(window));
        let card = (self.shown().filter(|_| free)).map(|(w, at)| (w.clone(), at));
        self.drawn = card.is_some();
        card
    }

    /// The worktree whose card shows, and where the pointer rested.
    pub fn shown(&self) -> Option<(&WorktreeRef, Point<Pixels>)> {
        match &self.phase {
            Phase::Open { worktree, at } => Some((worktree, *at)),
            _ => None,
        }
    }

    /// `worktree`'s heading was pressed, so it shows no card until the
    /// pointer leaves it.
    pub fn suppresses(&self, worktree: &WorktreeRef) -> bool {
        self.suppressed.as_ref() == Some(worktree)
    }

    /// Nothing rests on a heading, nor is one pressed.
    pub fn idle(&self) -> bool {
        self.phase == Phase::Idle && self.suppressed.is_none()
    }

    /// The pointer is at `at` on `worktree`'s heading, where its card opens
    /// once it rested, or at once, to be there when it can be drawn, while
    /// the card of a pull request shows (`covered`).
    fn moved(
        &mut self,
        worktree: &WorktreeRef,
        at: Point<Pixels>,
        covered: bool,
        cx: &mut Context<Self>,
    ) {
        if self.suppresses(worktree) {
            return;
        }
        match &mut self.phase {
            Phase::Open { worktree: w, .. } if w == worktree => return,
            _ if covered => {
                self.timer = None;
                self.phase = Phase::Open {
                    worktree: worktree.clone(),
                    at,
                };
                return cx.notify();
            }
            Phase::Dwelling {
                worktree: w,
                at: origin,
            } if w == worktree => {
                let drift = (at.x - origin.x).abs().max((at.y - origin.y).abs());
                if drift <= gpui::px(SLOP) {
                    return;
                }
                *origin = at;
            }
            _ => {
                if self.shown().is_some() {
                    cx.notify();
                }
                self.phase = Phase::Dwelling {
                    worktree: worktree.clone(),
                    at,
                };
            }
        }
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DWELL).await;
            let _ = this.update(cx, |this, cx| {
                this.timer = None;
                if let Phase::Dwelling { worktree, at } = &this.phase {
                    this.phase = Phase::Open {
                        worktree: worktree.clone(),
                        at: *at,
                    };
                    cx.notify();
                }
            });
        }));
    }

    fn left(&mut self, worktree: &WorktreeRef, cx: &mut Context<Self>) {
        if self.suppresses(worktree) {
            self.suppressed = None;
        }
        let target = match &self.phase {
            Phase::Idle => None,
            Phase::Dwelling { worktree, .. } | Phase::Open { worktree, .. } => Some(worktree),
        };
        if target == Some(worktree) {
            self.dismiss(false, cx);
        }
    }

    /// Ends the rest or card unless its worktree's heading is `listed`:
    /// a heading the sidebar stops drawing can't report the pointer
    /// leaving. Whether a card stopped showing.
    pub fn reconcile(&mut self, listed: impl Fn(&WorktreeRef) -> bool) -> bool {
        if self.suppressed.as_ref().is_some_and(|w| !listed(w)) {
            self.suppressed = None;
        }
        let target = match &self.phase {
            Phase::Idle => return false,
            Phase::Dwelling { worktree, .. } | Phase::Open { worktree, .. } => worktree,
        };
        if listed(target) {
            return false;
        }
        let shown = self.shown().is_some();
        self.timer = None;
        self.phase = Phase::Idle;
        shown
    }

    /// Ends the rest or card, as a scroll, click or overlay does. A
    /// `suppress`ed heading shows no card until the pointer leaves it.
    pub fn dismiss(&mut self, suppress: bool, cx: &mut Context<Self>) {
        self.timer = None;
        if suppress
            && let Phase::Dwelling { worktree, .. } | Phase::Open { worktree, .. } = &self.phase
        {
            self.suppressed = Some(worktree.clone());
        }
        let shown = self.shown().is_some();
        self.phase = Phase::Idle;
        if shown {
            cx.notify();
        }
    }
}

/// Wires a worktree's heading to the hover.
pub fn hook(
    header: Stateful<Div>,
    hover: &WeakEntity<WorktreeHover>,
    worktree: &WorktreeRef,
) -> Stateful<Div> {
    let (on_move, on_leave, on_press) = (hover.clone(), hover.clone(), hover.clone());
    let (moved, left) = (worktree.clone(), worktree.clone());
    header
        .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
            // A drag reports no hover, so its leave would go unseen.
            if event.pressed_button.is_some() || cx.has_active_drag() {
                return;
            }
            let covered = pr_card::shows(window);
            let _ = on_move.update(cx, |h, cx| h.moved(&moved, event.position, covered, cx));
        })
        .on_hover(move |hovered, _, cx| {
            if !hovered {
                let _ = on_leave.update(cx, |h, cx| h.left(&left, cx));
            }
        })
        .on_any_mouse_down(move |_, _, cx| {
            let _ = on_press.update(cx, |h, cx| h.dismiss(true, cx));
        })
}

/// Wires a worktree heading's buttons, inside its [`hook`]ed heading: the
/// pointer on them ends the card and doesn't rest on the heading.
pub fn controls(strip: Div, hover: &WeakEntity<WorktreeHover>) -> Div {
    let hover = hover.clone();
    strip.on_mouse_move(move |_: &MouseMoveEvent, _, cx| {
        cx.stop_propagation();
        let _ = hover.update(cx, |h, cx| h.dismiss(false, cx));
    })
}

/// Wires the badge of a pull request, inside its worktree's [`hook`]ed
/// heading: a press on it, which the heading doesn't hear of, ends the card.
pub fn badge(strip: Div, hover: &WeakEntity<WorktreeHover>) -> Div {
    let hover = hover.clone();
    strip
        .debug_selector(|| "worktree-pr".into())
        .capture_any_mouse_down(move |_, _, cx| {
            let _ = hover.update(cx, |h, cx| h.dismiss(true, cx));
        })
}
