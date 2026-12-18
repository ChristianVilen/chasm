//! Toasts: a brief word that something was done, which goes by itself.
//! Each shows for [`SHOWN`], or [`SHOWN_WITH_ACTION`] when it offers an
//! action, and the pointer on the stack holds them all. At most
//! [`AT_ONCE`] show. A toast replaces one with the same text and action,
//! or sends the oldest away if the stack is full.
//!
//! [`Toasts`] keeps the clock as plain instants so its lifetimes are
//! testable; the shell wakes for [`Toasts::wake`] and draws [`card`]s.

use std::time::{Duration, Instant};

use chasm_ui::tokens::motion;
use gpui::{ElementId, SharedString, Stateful, div, prelude::*};

use crate::{
    icons::{Icon, icon},
    style::{self, Typed as _},
};

/// How long a toast shows, counting only while the pointer is off it.
pub const SHOWN: Duration = Duration::from_secs(5);
/// How long a toast with an action shows, to leave time to take it.
pub const SHOWN_WITH_ACTION: Duration = Duration::from_secs(8);
/// How many show at once.
pub const AT_ONCE: usize = 3;

pub struct Toast<A> {
    pub id: u64,
    pub text: SharedString,
    /// Its button's label, and what the button does.
    pub action: Option<(SharedString, A)>,
    /// When it appeared, which its fade in counts from.
    pub shown: Instant,
    /// What is left of its time, as of `since`.
    left: Duration,
    /// Since when its time runs; `None` while held.
    since: Option<Instant>,
    /// When it started to go, which its fade out counts from.
    pub leaving: Option<Instant>,
}

impl<A> Toast<A> {
    fn deadline(&self) -> Option<Instant> {
        match self.leaving {
            Some(at) => Some(at + motion::FADE),
            None => self.since.map(|since| since + self.left),
        }
    }
}

pub struct Toasts<A> {
    list: Vec<Toast<A>>,
    next: u64,
    /// The pointer is on the stack.
    held: bool,
}

impl<A> Default for Toasts<A> {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            next: 0,
            held: false,
        }
    }
}

impl<A> Toasts<A> {
    /// Shows `text`, with its action, and returns its id.
    pub fn push(
        &mut self,
        text: impl Into<SharedString>,
        action: Option<(SharedString, A)>,
        now: Instant,
    ) -> u64
    where
        A: PartialEq,
    {
        let text = text.into();
        let target = action.as_ref().map(|(_, a)| a);
        for t in self.live_mut() {
            if t.text == text && t.action.as_ref().map(|(_, a)| a) == target {
                t.leaving = Some(now);
            }
        }
        while self.live().count() >= AT_ONCE {
            if let Some(oldest) = self.live_mut().next() {
                oldest.leaving = Some(now);
            }
        }
        let id = self.next;
        self.next += 1;
        let left = match action {
            Some(_) => SHOWN_WITH_ACTION,
            None => SHOWN,
        };
        self.list.push(Toast {
            id,
            text,
            action,
            shown: now,
            left,
            since: (!self.held).then_some(now),
            leaving: None,
        });
        id
    }

    /// Puts `text` on the toast `id` and gives it its time anew, if it
    /// still shows; else shows `text` as [`Self::push`] does. Returns the
    /// toast's id.
    pub fn replace(&mut self, id: Option<u64>, text: impl Into<SharedString>, now: Instant) -> u64
    where
        A: PartialEq,
    {
        let text = text.into();
        let held = self.held;
        let live = self
            .live_mut()
            .find(|t| Some(t.id) == id && t.action.is_none());
        match live {
            Some(t) => {
                t.text = text;
                t.left = SHOWN;
                t.since = (!held).then_some(now);
                t.id
            }
            None => self.push(text, None, now),
        }
    }

    /// Notes the pointer coming onto the stack, which stops every toast's
    /// time, or leaving it, which starts it again.
    pub fn hold(&mut self, held: bool, now: Instant) {
        if held == self.held {
            return;
        }
        self.held = held;
        for t in self.live_mut() {
            if held {
                if let Some(since) = t.since.take() {
                    t.left = t.left.saturating_sub(now.saturating_duration_since(since));
                }
            } else {
                t.since = Some(now);
            }
        }
    }

    /// Sends the toast away, as its × does.
    pub fn dismiss(&mut self, id: u64, now: Instant) {
        if let Some(t) = self.live_mut().find(|t| t.id == id) {
            t.leaving = Some(now);
        }
    }

    /// Sends the toast away and gives its action, if it is still shown.
    pub fn act(&mut self, id: u64, now: Instant) -> Option<A>
    where
        A: Clone,
    {
        let t = self.live_mut().find(|t| t.id == id)?;
        t.leaving = Some(now);
        t.action.as_ref().map(|(_, a)| a.clone())
    }

    /// Sends away the toasts whose time is up and drops those done fading
    /// out. Says whether anything changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let before = self.list.len();
        self.list
            .retain(|t| t.leaving.is_none_or(|at| at + motion::FADE > now));
        let mut changed = self.list.len() != before;
        for t in self.live_mut() {
            if t.deadline().is_some_and(|at| at <= now) {
                t.leaving = Some(now);
                changed = true;
            }
        }
        // Gone from under the pointer, the stack has no hover to end.
        if self.list.is_empty() {
            self.held = false;
        }
        changed
    }

    /// When [`Toasts::tick`] next has something to do.
    pub fn wake(&self) -> Option<Instant> {
        self.list.iter().filter_map(Toast::deadline).min()
    }

    /// The toasts, oldest first, with those going.
    pub fn iter(&self) -> impl Iterator<Item = &Toast<A>> {
        self.list.iter()
    }

    fn live(&self) -> impl Iterator<Item = &Toast<A>> {
        self.list.iter().filter(|t| t.leaving.is_none())
    }

    fn live_mut(&mut self) -> impl Iterator<Item = &mut Toast<A>> {
        self.list.iter_mut().filter(|t| t.leaving.is_none())
    }
}

/// The soft drop shadow under a toast card.
fn toast_shadow() -> Vec<gpui::BoxShadow> {
    let shadow = style::shadows::float_shadow();
    vec![chasm_ui::shadow(
        style::alpha(shadow, shadow.a * 0.7).into(),
        6.,
        18.,
        0.,
    )]
}

/// A toast's card, saying `text` on one line: add its buttons after it.
pub fn card(id: impl Into<ElementId>, text: SharedString) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(8.))
        .h(style::r(30.))
        .pl(style::r(10.))
        .pr(style::r(4.))
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::edge())
        .bg(style::panel2())
        .shadow(toast_shadow())
        .ty(style::ty::LABEL)
        .text_color(style::text2())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(text),
        )
}

/// A card's action button: `label` in the accent, after its `lead` icon.
pub fn action(
    id: impl Into<ElementId>,
    lead: Option<Icon>,
    label: SharedString,
    enabled: bool,
) -> Stateful<gpui::Div> {
    let color = if enabled {
        style::accent()
    } else {
        style::faint()
    };
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(6.))
        .h(style::r(22.))
        .px(style::r(6.))
        .rounded(style::radius::R5)
        .text_color(color)
        .children(lead.map(|lead| icon(lead, style::icon::I12).text_color(color)))
        .child(label)
        .when(enabled, |b| {
            b.cursor_pointer().hover(|s| s.bg(style::hover()))
        })
}

/// A card's × button.
pub fn close(id: impl Into<ElementId>) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .size(style::r(22.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .child(icon(Icon::X, style::icon::I11).text_color(style::faint()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    fn shown(toasts: &Toasts<u8>) -> Vec<&str> {
        (toasts.iter())
            .filter(|t| t.leaving.is_none())
            .map(|t| t.text.as_ref())
            .collect()
    }

    /// A toast goes after its time, fades out, and is then dropped.
    #[test]
    fn goes_by_itself_after_its_time() {
        let t0 = Instant::now();
        let mut toasts = Toasts::<u8>::default();
        toasts.push("Removed a", None, t0);
        assert_eq!(toasts.wake(), Some(t0 + SHOWN));
        assert!(!toasts.tick(at(t0, 4_999)));
        assert_eq!(shown(&toasts), ["Removed a"]);
        assert!(toasts.tick(t0 + SHOWN));
        assert!(shown(&toasts).is_empty());
        // Still drawn while it fades.
        assert_eq!(toasts.iter().count(), 1);
        assert_eq!(toasts.wake(), Some(t0 + SHOWN + motion::FADE));
        assert!(toasts.tick(t0 + SHOWN + motion::FADE));
        assert_eq!(toasts.iter().count(), 0);
        assert_eq!(toasts.wake(), None);
    }

    /// One with an action stays longer.
    #[test]
    fn an_action_gives_it_longer() {
        let t0 = Instant::now();
        let mut toasts = Toasts::default();
        toasts.push("Removed a", Some(("Restore".into(), 1u8)), t0);
        toasts.tick(t0 + SHOWN);
        assert_eq!(shown(&toasts), ["Removed a"]);
        toasts.tick(t0 + SHOWN_WITH_ACTION);
        assert!(shown(&toasts).is_empty());
    }

    /// The pointer on the stack stops the clock; off it, the time left
    /// runs on from where it stopped.
    #[test]
    fn the_pointer_holds_it() {
        let t0 = Instant::now();
        let mut toasts = Toasts::<u8>::default();
        toasts.push("Removed a", None, t0);
        toasts.hold(true, at(t0, 4_000));
        assert_eq!(toasts.wake(), None);
        assert!(!toasts.tick(at(t0, 60_000)));
        assert_eq!(shown(&toasts), ["Removed a"]);
        toasts.hold(false, at(t0, 60_000));
        assert_eq!(toasts.wake(), Some(at(t0, 61_000)));
        toasts.tick(at(t0, 61_000));
        assert!(shown(&toasts).is_empty());
    }

    /// One arriving while the pointer is on the stack waits too.
    #[test]
    fn one_arriving_under_the_pointer_waits() {
        let t0 = Instant::now();
        let mut toasts = Toasts::<u8>::default();
        toasts.push("a", None, t0);
        toasts.hold(true, at(t0, 1_000));
        toasts.push("b", None, at(t0, 2_000));
        toasts.tick(at(t0, 30_000));
        assert_eq!(shown(&toasts), ["a", "b"]);
        toasts.hold(false, at(t0, 30_000));
        toasts.tick(at(t0, 30_000) + SHOWN);
        assert!(shown(&toasts).is_empty());
    }

    /// Its action is given once, and the toast goes with it.
    #[test]
    fn its_action_is_taken_once() {
        let t0 = Instant::now();
        let mut toasts = Toasts::default();
        let id = toasts.push("Removed a", Some(("Restore".into(), 7u8)), t0);
        assert_eq!(toasts.act(id, at(t0, 100)), Some(7));
        assert!(shown(&toasts).is_empty());
        assert_eq!(toasts.act(id, at(t0, 110)), None);
        let plain = toasts.push("Copied", None, t0);
        assert_eq!(toasts.act(plain, t0), None);
        assert!(!shown(&toasts).contains(&"Copied"));
    }

    #[test]
    fn a_repeat_needs_both_the_text_and_the_action() {
        let t0 = Instant::now();
        let mut toasts = Toasts::default();
        let restore = Some(("Restore".into(), 1u8));
        toasts.push("Removed a", None, t0);
        let first = toasts.push("Removed a", Some(("Undo".into(), 1u8)), t0);
        toasts.push("Merged. Removed a", restore.clone(), t0);
        let again = toasts.push("Removed a", restore, at(t0, 3_000));
        assert_eq!(
            shown(&toasts),
            ["Removed a", "Merged. Removed a", "Removed a"]
        );
        assert_eq!(toasts.act(first, at(t0, 3_000)), None);
        toasts.tick(t0 + SHOWN_WITH_ACTION);
        assert_eq!(shown(&toasts), ["Removed a"]);
        assert_eq!(toasts.act(again, t0 + SHOWN_WITH_ACTION), Some(1));
    }

    /// The same word again replaces the shown one, with fresh time; past
    /// [`AT_ONCE`], the oldest goes.
    #[test]
    fn stacks_and_replaces() {
        let t0 = Instant::now();
        let mut toasts = Toasts::<u8>::default();
        toasts.push("a", None, t0);
        toasts.push("b", None, t0);
        toasts.push("a", None, at(t0, 3_000));
        assert_eq!(shown(&toasts), ["b", "a"]);
        toasts.tick(t0 + SHOWN);
        assert_eq!(shown(&toasts), ["a"]);
        toasts.push("c", None, at(t0, 5_000));
        toasts.push("d", None, at(t0, 5_000));
        toasts.push("e", None, at(t0, 5_000));
        assert_eq!(shown(&toasts), ["c", "d", "e"]);
    }

    #[test]
    fn toast_shadow_preserves_default_and_adapts_to_latte() {
        use chasm_config::ThemeId;
        use chasm_ui::scheme;

        let dark = style::with_scheme(ThemeId::Default, toast_shadow);
        assert_eq!(dark.len(), 1);
        assert_eq!(dark[0].color, gpui::black().opacity(0.35));

        let latte = style::with_scheme(ThemeId::CatppuccinLatte, toast_shadow);
        let expected = style::alpha(
            scheme::LATTE.float_shadow,
            scheme::LATTE.float_shadow.a * 0.7,
        );
        assert_eq!(latte[0].color, gpui::Hsla::from(expected));
        assert_ne!(dark[0].color, latte[0].color);
    }
}
