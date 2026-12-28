//! The sidebar's search field and, beside it, how many agents need the user
//! and how many are done.
//!
//! The counts take their room from the field's width, so the list under the
//! row stays in place as they come, change and go. They ease: one that comes
//! springs open as its glyph pops, one that rises glows in its colour, a
//! number rolls into the next, and one that goes folds away. A count first
//! drawn, or drawn for another profile, is at rest.

use std::time::{Duration, Instant};

use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Element, ElementId, FontWeight, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Rgba, SharedString, Stateful,
    Transformation, Window, div, prelude::*, size,
};

use super::{AttentionRank, OnEvent, Rest, SidebarEvent, focus};
use crate::icons::{Icon, icon};
use crate::prefix::Cmd;
use crate::style::{self, Typed as _, motion};
use crate::window::text_width;

const MARGIN: f32 = 8.;
const GAP: f32 = 6.;
/// The height of the search field and of the counts beside it.
const HEIGHT: f32 = 30.;

pub(super) struct SearchRow {
    id: ElementId,
    counts: [usize; 2],
    width: f32,
    /// The counts aren't known yet, so what comes next is no change.
    unknown: bool,
    on_event: OnEvent,
}

impl SearchRow {
    pub fn new(
        attention: &focus::Summary,
        width: f32,
        profile: Option<&crate::switcher::IndicatorState>,
        rest: Rest,
        on_event: &OnEvent,
    ) -> Self {
        let profile = profile
            .and_then(|p| p.entries.get(p.active))
            .map_or("", |e| e.label.as_str());
        Self {
            id: ElementId::Name(format!("sidebar-search-row-{profile}").into()),
            counts: [attention.needs_you, attention.unread],
            width,
            unknown: rest.holds,
            on_event: on_event.clone(),
        }
    }

    fn draw(&self, faces: [Option<Face>; 2], window: &Window, cx: &App) -> AnyElement {
        let ranks = [AttentionRank::NeedsYou, AttentionRank::FinishedUnread];
        // The key goes to the first that shows, as next-attention does.
        let first = self.counts.iter().position(|n| *n > 0);
        let mut room = self.width - 2. * MARGIN;
        let mut counts = Vec::new();
        for (i, face) in faces.into_iter().enumerate() {
            let Some(face) = face else { continue };
            let wide = |n| count_width(n, window);
            let full = wide(face.was) + (wide(face.n) - wide(face.was)) * face.roll;
            let width = full * face.open;
            // The gap opens with it, but not past its size.
            let gap = GAP * face.open.min(1.);
            room -= width + gap;
            counts.push(
                count(ranks[i], face, first == Some(i), &self.on_event)
                    .ml(style::r(gap))
                    .w(style::r(width)),
            );
        }
        div()
            .flex_none()
            .mt(style::r(10.))
            .mx(style::r(MARGIN))
            .mb(style::r(8.))
            .h(style::r(HEIGHT))
            .flex()
            .items_center()
            .child(search_field(room, &self.on_event, cx))
            .children(counts)
            .into_any_element()
    }
}

/// One count between what it said and what it says.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Count {
    was: usize,
    n: usize,
    /// How far open it was when `n` last changed.
    from: f32,
    /// When `n` last changed, until that has played out.
    at: Option<Instant>,
}

/// How a count draws in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Face {
    /// The number that leaves and the one that comes, never 0.
    was: usize,
    n: usize,
    /// How far the first has rolled into the second.
    roll: f32,
    /// The share of its width it has, past 1 as it springs open.
    open: f32,
    opacity: f32,
    /// Its glyph's size.
    pop: f32,
    /// How strongly it glows.
    glow: f32,
    leaves: bool,
}

impl Count {
    fn rest(n: usize) -> Self {
        Self {
            was: n,
            n,
            from: f32::from(u8::from(n > 0)),
            at: None,
        }
    }

    /// The same count, saying `n` as of `now`: one that changes halfway goes
    /// on from there.
    fn to(self, n: usize, now: Instant) -> Self {
        if n == self.n {
            return self;
        }
        Self {
            was: self.n,
            n,
            from: self.open(now),
            at: Some(now),
        }
    }

    /// How far a change over `span` is at `now`, from 0 to 1.
    fn part(self, now: Instant, span: Duration) -> f32 {
        self.at.map_or(1., |at| {
            (now.saturating_duration_since(at).as_secs_f32() / span.as_secs_f32()).min(1.)
        })
    }

    fn open(self, now: Instant) -> f32 {
        if self.n == 0 {
            return self.from * (1. - ease_out(self.part(now, motion::COUNT_LEAVE)));
        }
        self.from + (1. - self.from) * spring(self.part(now, motion::COUNT))
    }

    fn moves(self, now: Instant) -> bool {
        self.part(now, motion::COUNT_GLOW) < 1.
    }

    /// `None` when it doesn't show.
    fn face(self, now: Instant) -> Option<Face> {
        let open = self.open(now);
        if self.n == 0 && (open <= 0.01 || self.was == 0) {
            return None;
        }
        // Coming and going, it says one number throughout.
        let n = if self.n == 0 { self.was } else { self.n };
        let was = if self.was == 0 { n } else { self.was };
        let spring = spring(self.part(now, motion::COUNT));
        let comes = self.was == 0 && self.n > 0;
        let rises = self.n > self.was;
        Some(Face {
            was,
            n,
            roll: ease_out(self.part(now, motion::COUNT_ROLL)),
            open,
            opacity: match self.n {
                0 => open * open,
                _ => (open * 1.6).min(1.),
            },
            pop: match (comes, rises) {
                (true, _) => pop(spring),
                // A single beat.
                (_, true) => {
                    let t = self.part(now, motion::COUNT);
                    1. + 0.2 * (std::f32::consts::PI * t).sin() * (1. - t)
                }
                _ => 1.,
            },
            glow: match rises {
                true => {
                    let t = self.part(now, motion::COUNT_GLOW);
                    // In quickly, so it has no hard start, then out.
                    (t / 0.12).min(1.) * (1. - t) * (1. - t)
                }
                false => 0.,
            },
            leaves: self.n == 0,
        })
    }
}

pub(super) fn ease_out(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

/// The size of a glyph that pops in as a `spring` opens: from half its size,
/// past it by twice what the spring goes past its end.
pub(super) fn pop(spring: f32) -> f32 {
    match spring > 1. {
        true => 1. + 2. * (spring - 1.),
        false => 0.5 + 0.5 * spring,
    }
}

/// From 0 to 1 as `t` does, going about 6% past it on the way.
pub(super) fn spring(t: f32) -> f32 {
    /// The spring's damping, and its undamped turn over the whole of `t`.
    const DAMPING: f32 = 0.67;
    const TURN: f32 = 9.;
    if t >= 1. {
        return 1.;
    }
    let turn = TURN * (1. - DAMPING * DAMPING).sqrt();
    let decay = (-DAMPING * TURN * t).exp();
    1. - decay * ((turn * t).cos() + DAMPING * TURN / turn * (turn * t).sin())
}

impl Element for SearchRow {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let now = Instant::now();
        let still = self.unknown || cx.reduce_motion();
        let rest = self.counts.map(Count::rest);
        let counts = id.map_or(rest, |id| {
            window.with_element_state(id, |was: Option<Option<[Count; 2]>>, _| {
                let counts = match was.flatten() {
                    Some(was) if !still => [0, 1].map(|i| was[i].to(self.counts[i], now)),
                    _ => rest,
                };
                (counts, (!self.unknown).then_some(counts))
            })
        });
        if counts.iter().any(|count| count.moves(now)) {
            window.request_animation_frame();
        }
        let mut row = self.draw(counts.map(|count| count.face(now)), window, cx);
        (row.request_layout(window, cx), row)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        row: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        row.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        row: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        row.paint(window, cx);
    }
}

/// What looks like a search field: it opens the search of past sessions,
/// as ⌘K does, which is where the typing goes. In `room` design px too
/// narrow for all of it, it leaves out the key, then shortens its words.
fn search_field(room: f32, on_event: &OnEvent, cx: &App) -> Stateful<gpui::Div> {
    // About what its borders, sides, glyph, gap and words take.
    const WORDS: f32 = 140.;
    // The gap before the key, its cap and about what its characters take.
    let key = crate::keymap::shortcut(Cmd::Search, cx)
        .filter(|key| room >= WORDS + 8. + 15. + 5. * key.chars().count() as f32);
    let on_search = on_event.clone();
    div()
        .id("sidebar-search")
        .group("sidebar-search")
        .flex_1()
        .min_w_0()
        .h_full()
        .pl(style::r(9.))
        .pr(style::r(6.))
        .flex()
        .items_center()
        .gap(style::r(8.))
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::border())
        .bg(style::bg())
        .ty(style::ty::UI)
        .text_color(style::faint())
        .cursor_text()
        .hover(|s| s.border_color(style::edge()))
        .on_click(move |_: &ClickEvent, window, cx| on_search(SidebarEvent::Search, window, cx))
        .child(icon(Icon::Search, style::icon::I13).text_color(style::faint()))
        .child(div().flex_1().min_w_0().truncate().child(if room >= WORDS {
            "Search sessions"
        } else {
            "Search"
        }))
        .children(key.map(|key| crate::chat::ui::kbd(key, crate::chat::ui::Cap::Outline)))
}

const GLYPH_GAP: f32 = 5.;

fn number_width(n: usize, window: &Window) -> f32 {
    text_width(
        window,
        &n.to_string(),
        style::ty::LABEL,
        FontWeight::SEMIBOLD,
    )
    .ceil()
}

/// How wide a [`count`] of `n` is at rest, in design px.
fn count_width(n: usize, window: &Window) -> f32 {
    // Its borders, sides and glyph.
    2. + 14. + 12. + GLYPH_GAP + number_width(n, window)
}

/// How many of the profile's agents need the user, or finished a turn the
/// user hasn't read: a button to the next such agent, until it leaves. With
/// `key`, its tooltip shows next-attention's.
fn count(rank: AttentionRank, face: Face, key: bool, on_event: &OnEvent) -> Stateful<gpui::Div> {
    let needs = rank == AttentionRank::NeedsYou;
    let n = face.n;
    let (id, glyph, tone, tip) = if needs {
        let agents = if n == 1 { "agent is" } else { "agents are" };
        (
            "attention-needs-you",
            Icon::StatusApproval,
            style::wait(),
            format!("{n} {agents} waiting on an approval, an answer or a failure"),
        )
    } else {
        let agents = if n == 1 { "agent" } else { "agents" };
        (
            "attention-done",
            Icon::StatusDone,
            style::done(),
            format!("{n} {agents} finished a turn you haven't read"),
        )
    };
    let tip = format!("{tip}. Click for the next one");
    let on_click = on_event.clone();
    let (border, fill, ink) = match needs {
        true => (0.3, 0.14, style::wait()),
        false => (0., 0., style::text()),
    };
    let border: Rgba = match needs {
        true => style::alpha(tone, border + 0.4 * face.glow),
        false => style::mix(tone, 0.6 * face.glow, style::border()),
    };
    div()
        .id(id)
        .relative()
        .flex_none()
        .h_full()
        .rounded(style::radius::R7)
        .border_1()
        .border_color(border)
        .bg(style::alpha(tone, fill + 0.07 * face.glow))
        .opacity(face.opacity)
        .when(face.glow > 0., |d| {
            d.shadow(vec![chasm_ui::shadow(
                style::alpha(tone, 0.26 * face.glow).into(),
                0.,
                10.,
                1.,
            )])
        })
        .ty(style::ty::LABEL)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .when(!face.leaves, |d| {
            d.children(crate::dev_control::maybe_target(|| id))
                .cursor_pointer()
                .map(|d| match needs {
                    true => d
                        .hover(|s| s.bg(style::alpha(style::wait(), 0.24)))
                        .active(|s| s.bg(style::alpha(style::wait(), 0.3))),
                    false => d
                        .hover(|s| s.bg(style::hover()))
                        .active(|s| s.bg(style::press())),
                })
                .tooltip_beside(move |_, cx| match key {
                    true => crate::tooltip::command(tip.clone(), Cmd::NextAttention, cx),
                    false => crate::tooltip::text(tip.clone(), cx),
                })
                .on_click(move |_: &ClickEvent, window, cx| {
                    on_click(SidebarEvent::NextAttention(rank), window, cx)
                })
        })
        // Clipped apart from the glow, which is outside.
        .child(
            div()
                .size_full()
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .gap(style::r(GLYPH_GAP))
                .child(icon(glyph, style::icon::I12).text_color(tone).when(
                    face.pop != 1.,
                    |glyph| {
                        glyph.with_transformation(Transformation::scale(size(face.pop, face.pop)))
                    },
                ))
                .child(number(face)),
        )
}

/// The count's number, rolling up into a higher one and down into a lower.
fn number(face: Face) -> AnyElement {
    let said = |n: usize| SharedString::from(n.to_string());
    if face.was == face.n || face.roll >= 1. {
        return div().flex_none().child(said(face.n)).into_any_element();
    }
    /// How far the numbers travel.
    const TRAVEL: f32 = 12.;
    let way = if face.n > face.was { 1. } else { -1. };
    let (gone, left) = (face.roll, 1. - face.roll);
    div()
        .flex_none()
        .relative()
        .child(
            div()
                .relative()
                .top(style::r(way * TRAVEL * left))
                .opacity(gone)
                .child(said(face.n)),
        )
        .child(
            div()
                .absolute()
                .right_0()
                .top(style::r(-way * TRAVEL * gone))
                .opacity(left * left)
                .child(said(face.was)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_that_changes_halfway_goes_on_from_there_and_comes_to_rest() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let comes = Count::rest(0).to(1, start);
        let halfway = after(60);
        let goes = comes.to(0, halfway);
        assert!((goes.open(halfway) - comes.open(halfway)).abs() < 0.001);
        assert!(goes.moves(halfway));
        assert_eq!(goes.face(after(2000)), None);
        assert!(!goes.moves(after(2000)));

        let back = goes.to(3, after(100)).face(after(3000)).unwrap();
        let rest = Count::rest(3).face(start).unwrap();
        assert_eq!((back.n, back.open, back.pop, back.glow), (3, 1., 1., 0.));
        assert_eq!((rest.n, rest.open, rest.pop, rest.glow), (3, 1., 1., 0.));
    }
}
