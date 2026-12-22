//! Hover peek: resting the pointer on an agent's line that isn't selected
//! shows a card of its last prompt, last reply and what holds it up.
//!
//! The excerpts come from a one-shot `Peek` fetch, sent once the pointer
//! has rested [`DWELL`]: no subscription, so peeking marks nothing seen.
//! [`Dwell`] holds the rules without GPUI; [`HoverPeek`] runs its timer
//! and fetch, and [`hook`] wires a line to it.

use std::rc::Rc;
use std::time::Duration;

use chasm_model::SessionId;
use chasm_protocol::{
    AttentionReason, FetchBody, FetchError, FetchId, FetchReq, PeekPreview, WorktreeRef,
};
use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, MouseMoveEvent, Pixels, Point, SharedString,
    Stateful, Task, WeakEntity, anchored, deferred, div, point, prelude::*, px,
};

use super::focus::{AgentLine, FocusModel, LineKind};
use super::merge::Merge;
use super::model::AgentRow;
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Fetched, SyncHub};
use crate::workspace::Selection;

/// How long the pointer rests on a line before its card shows.
pub const DWELL: Duration = Duration::from_millis(450);

/// How far, in pixels along either axis, the pointer may drift from where
/// it came to rest and still be resting.
pub const SLOP: f32 = 3.;

const WIDTH: f32 = 330.;

/// A shown card's excerpts.
#[derive(Clone, Debug, PartialEq)]
pub enum Preview {
    /// The fetch is on its way.
    Loading,
    Loaded(PeekPreview),
    /// The fetch failed: the card shows what the `Index` tells.
    Unavailable,
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Idle,
    /// The pointer rests on `session`'s line, since it came to `origin`.
    Dwelling {
        session: SessionId,
        origin: (f32, f32),
    },
    /// `session`'s card shows; `req` fetches its excerpts.
    Open {
        session: SessionId,
        generation: u64,
        req: Option<FetchId>,
        preview: Preview,
    },
}

/// The hover's state, without GPUI or a clock: the caller runs the timer
/// [`Self::moved`] asks for and reports it with [`Self::elapsed`].
#[derive(Debug)]
pub struct Dwell {
    phase: Phase,
    /// Changes with every rest and dismissal, so a timer or fetch of an
    /// earlier one finds it gone.
    generation: u64,
    /// A line dismissed under the pointer, as by a click: it shows no card
    /// until the pointer leaves it.
    suppressed: Option<SessionId>,
}

impl Default for Dwell {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            generation: 0,
            suppressed: None,
        }
    }
}

impl Dwell {
    /// The line the pointer rests on or shows the card of.
    pub fn target(&self) -> Option<SessionId> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Dwelling { session, .. } | Phase::Open { session, .. } => Some(*session),
        }
    }

    /// The session whose card shows, and its excerpts.
    pub fn shown(&self) -> Option<(SessionId, &Preview)> {
        match &self.phase {
            Phase::Open {
                session, preview, ..
            } => Some((*session, preview)),
            _ => None,
        }
    }

    /// The pointer moved to `at` over `session`'s line. Returns the
    /// generation to report to [`Self::elapsed`] after [`DWELL`] when the
    /// rest starts over; a drift within [`SLOP`] keeps the rest going.
    pub fn moved(&mut self, session: SessionId, at: (f32, f32)) -> Option<u64> {
        if self.suppressed == Some(session) {
            return None;
        }
        match &mut self.phase {
            Phase::Open { session: s, .. } if *s == session => return None,
            Phase::Dwelling { session: s, origin } if *s == session => {
                let drift = ((at.0 - origin.0).abs(), (at.1 - origin.1).abs());
                if drift.0 <= SLOP && drift.1 <= SLOP {
                    return None;
                }
                *origin = at;
            }
            _ => {
                self.suppressed = None;
                self.phase = Phase::Dwelling {
                    session,
                    origin: at,
                };
            }
        }
        self.generation += 1;
        Some(self.generation)
    }

    /// The pointer left `session`'s line. Returns whether a card went.
    pub fn left(&mut self, session: SessionId) -> bool {
        if self.suppressed == Some(session) {
            self.suppressed = None;
        }
        // A late leave of a line the pointer already left for another.
        if self.target() != Some(session) {
            return false;
        }
        self.dismiss(false)
    }

    /// The rest of `generation` lasted [`DWELL`]: opens its card, and
    /// returns its session to fetch for, unless the rest is over.
    pub fn elapsed(&mut self, generation: u64) -> Option<SessionId> {
        match self.phase {
            Phase::Dwelling { session, .. } if generation == self.generation => {
                self.phase = Phase::Open {
                    session,
                    generation,
                    req: None,
                    preview: Preview::Loading,
                };
                Some(session)
            }
            _ => None,
        }
    }

    /// The card of `generation` fetches with `req`.
    pub fn sent(&mut self, generation: u64, req: FetchId) {
        if let Phase::Open {
            generation: g,
            req: r,
            ..
        } = &mut self.phase
            && *g == generation
        {
            *r = Some(req);
        }
    }

    /// A fetch's result. Returns whether it was the shown card's.
    pub fn fetched(&mut self, req: FetchId, body: &Result<FetchBody, FetchError>) -> bool {
        let Phase::Open {
            req: Some(r),
            preview,
            ..
        } = &mut self.phase
        else {
            return false;
        };
        if *r != req {
            return false;
        }
        *preview = match body {
            Ok(FetchBody::Peek {
                preview: Some(p), ..
            }) => Preview::Loaded(p.clone()),
            _ => Preview::Unavailable,
        };
        true
    }

    /// Ends the rest or card. A `suppress`ed line shows no card until the
    /// pointer leaves it. Returns whether a card went.
    pub fn dismiss(&mut self, suppress: bool) -> bool {
        let shown = self.shown().is_some();
        if suppress && let Some(target) = self.target() {
            self.suppressed = Some(target);
        }
        if self.phase != Phase::Idle {
            self.phase = Phase::Idle;
            self.generation += 1;
        }
        shown
    }
}

/// Sends a fetch and returns its ID.
type FetchFn = Box<dyn Fn(FetchReq, &mut Context<HoverPeek>) -> FetchId>;

/// The hover over the sidebar's agent lines: one per window.
pub struct HoverPeek {
    fetch: FetchFn,
    dwell: Dwell,
    /// Ends the rest once [`DWELL`] passes; dropping it cancels it.
    timer: Option<Task<()>>,
    /// As of the last render.
    surroundings: Surroundings,
}

impl HoverPeek {
    /// Fetches through `hub`.
    pub fn new(hub: Entity<SyncHub>) -> Self {
        Self::with_fetch(move |what, cx| {
            let me = cx.weak_entity();
            hub.update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched))
        })
    }

    /// Fetches with `fetch`; results come to [`Self::fetched`].
    fn with_fetch(fetch: impl Fn(FetchReq, &mut Context<Self>) -> FetchId + 'static) -> Self {
        Self {
            fetch: Box::new(fetch),
            dwell: Dwell::default(),
            timer: None,
            surroundings: Surroundings::default(),
        }
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        if self.dwell.fetched(fetched.req, &fetched.body) {
            cx.notify();
        }
    }

    pub fn shown(&self) -> Option<(SessionId, &Preview)> {
        self.dwell.shown()
    }

    /// The lines [`Self::reconcile`] asks the eligibility of: the one
    /// rested on or shown, and the suppressed one.
    pub fn hovered(&self) -> (Option<SessionId>, Option<SessionId>) {
        (self.dwell.target(), self.dwell.suppressed)
    }

    fn moved(&mut self, session: SessionId, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.blocked() {
            return;
        }
        let was_shown = self.dwell.shown().is_some();
        let Some(generation) = self.dwell.moved(session, (at.x.into(), at.y.into())) else {
            return;
        };
        if was_shown {
            cx.notify();
        }
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DWELL).await;
            let _ = this.update(cx, |this, cx| this.elapsed(generation, cx));
        }));
    }

    fn elapsed(&mut self, generation: u64, cx: &mut Context<Self>) {
        self.timer = None;
        let Some(session) = self.dwell.elapsed(generation) else {
            return;
        };
        let what = FetchReq::Peek {
            session,
            tail: 0,
            preview: true,
            before: None,
        };
        let req = (self.fetch)(what, cx);
        self.dwell.sent(generation, req);
        cx.notify();
    }

    fn left(&mut self, session: SessionId, cx: &mut Context<Self>) {
        if self.dwell.left(session) {
            cx.notify();
        }
        if self.dwell.target().is_none() {
            self.timer = None;
        }
    }

    /// Ends the rest or card, as a scroll, click or menu does. A
    /// `suppress`ed line shows no card until the pointer leaves it.
    pub fn dismiss(&mut self, suppress: bool, cx: &mut Context<Self>) {
        self.timer = None;
        if self.dwell.dismiss(suppress) {
            cx.notify();
        }
    }

    /// Brings the hover up to date with the window before it renders,
    /// without notifying. Any change in `now` ends the rest or card;
    /// `eligible` tells whether a session's line may still show one.
    pub fn reconcile(&mut self, now: Surroundings, eligible: impl Fn(SessionId) -> bool) {
        let changed = now != self.surroundings;
        self.surroundings = now;
        // An ineligible line has no hooks to report the pointer leaving.
        if self.dwell.suppressed.is_some_and(|s| !eligible(s)) {
            self.dwell.suppressed = None;
        }
        let gone = self.dwell.target().is_some_and(|s| !eligible(s));
        if changed || gone || self.blocked() {
            self.timer = None;
            self.dwell.dismiss(false);
        }
    }

    fn blocked(&self) -> bool {
        self.surroundings.covered || self.surroundings.connection.is_none()
    }
}

/// What the hover depends on in its window, as of a render.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Surroundings {
    pub selected: Option<Selection>,
    /// [`crate::sync::state::SyncState::connection`] while connected.
    pub connection: Option<u64>,
    /// Something covers the sidebar, as a sheet, popup or menu does.
    pub covered: bool,
    /// The window is the key window.
    pub active: bool,
}

/// Tells whether a worktree's heading has a hover card to show.
pub type WorktreeCarded = Rc<dyn Fn(&WorktreeRef, &App) -> bool>;

/// What the sidebar's lines need of the hover.
pub struct Hooks {
    pub peek: WeakEntity<HoverPeek>,
    pub shown: Option<Shown>,
    /// The hover over worktree headings.
    pub worktree: WeakEntity<super::worktree_hover::WorktreeHover>,
    /// Whether resting on a worktree's heading shows its card now.
    pub carded: WorktreeCarded,
}

/// `el`, whose own tooltips the card would cover: the pointer on it
/// closes the card and starts no rest.
pub fn quiets<E: InteractiveElement>(el: E, hooks: &Hooks) -> E {
    let peek = hooks.peek.clone();
    el.on_mouse_move(move |_: &MouseMoveEvent, _, cx| {
        cx.stop_propagation();
        let _ = peek.update(cx, |peek, cx| peek.dismiss(false, cx));
    })
}

/// The card that shows.
pub struct Shown {
    pub session: SessionId,
    pub preview: Preview,
    /// Its line's worktree branch.
    pub branch: Option<String>,
    /// What its agent's process uses, while it runs.
    pub memory: Option<String>,
}

/// Whether `line` may show a card: an agent the `Index` names, not
/// selected and with a conversation.
pub fn eligible(row: Option<&AgentRow>, selected: bool) -> bool {
    row.is_some_and(|r| !selected && r.status != chasm_protocol::SessionStatus::New {})
}

/// The sessions the sidebar lists a line for, with their `Index` rows.
pub fn listed<'a>(focus: &FocusModel<'a>) -> impl Iterator<Item = (SessionId, &'a AgentRow)> {
    focus.shown().filter_map(|l| match &l.kind {
        LineKind::Agent(a) => a.row.map(|row| (a.id, row)),
        _ => None,
    })
}

/// The branch of the card listing `session`'s line, a worker's own,
/// unless detached.
pub fn branch(focus: &FocusModel, session: SessionId) -> Option<String> {
    focus
        .projects
        .iter()
        .flat_map(|p| &p.cards)
        .flat_map(|c| {
            let rows = (c.workers.iter()).flat_map(|w| &w.rows);
            (c.lines.iter().map(move |l| (l, c.group))).chain(rows.map(|r| (&r.line, r.group)))
        })
        .find(|(l, _)| matches!(&l.kind, LineKind::Agent(a) if a.id == session))
        .map(|(_, group)| group)
        .filter(|g| !g.detached)
        .map(|g| g.label.clone())
}

/// Wires an agent's line to the hover, and shows its card beside it,
/// headed by the session's title when `titled`, for a line that doesn't
/// show it.
pub fn hook(
    frame: Stateful<Div>,
    line: &AgentLine,
    selected: bool,
    props: &super::Props,
    detail: fn(&AgentRow) -> Option<String>,
    now_ms: i64,
    titled: bool,
) -> Stateful<Div> {
    wire(frame, line, selected, props, detail, now_ms, titled, None)
}

/// [`hook`] for a worker's row, whose card tells of its worktree's `merge`
/// too. While there is one, the selected row has a card of it alone: the
/// chat in view says the rest.
pub fn hook_worker(
    frame: Stateful<Div>,
    line: &AgentLine,
    selected: bool,
    props: &super::Props,
    detail: fn(&AgentRow) -> Option<String>,
    now_ms: i64,
    merge: Option<&Merge>,
) -> Stateful<Div> {
    wire(frame, line, selected, props, detail, now_ms, true, merge)
}

#[allow(clippy::too_many_arguments)]
fn wire(
    frame: Stateful<Div>,
    line: &AgentLine,
    selected: bool,
    props: &super::Props,
    detail: fn(&AgentRow) -> Option<String>,
    now_ms: i64,
    titled: bool,
    merge: Option<&Merge>,
) -> Stateful<Div> {
    let hooks = props.peek;
    let Some(row) = (line.row).filter(|r| eligible(Some(r), selected && merge.is_none())) else {
        return frame;
    };
    let session = line.id;
    let (on_move, on_leave, on_press) =
        (hooks.peek.clone(), hooks.peek.clone(), hooks.peek.clone());
    let card = hooks
        .shown
        .as_ref()
        .filter(|s| s.session == session)
        .map(|s| {
            let merge = merge.map(|m| m.section(now_ms));
            match merge {
                Some(merge) if selected => surface().child(merge),
                merge => card(s, row, detail(row), now_ms, props.idle_stop, titled, merge),
            }
        });
    frame
        // The rest starts with a move, not with the line sliding under a
        // still pointer as the list scrolls or changes.
        .on_mouse_move(move |event: &MouseMoveEvent, _, cx| {
            // A drag reports no hover, so its leave would go unseen.
            if event.pressed_button.is_some() || cx.has_active_drag() {
                return;
            }
            let _ = on_move.update(cx, |peek, cx| peek.moved(session, event.position, cx));
        })
        .on_hover(move |hovered, _, cx| {
            if !hovered {
                let _ = on_leave.update(cx, |peek, cx| peek.left(session, cx));
            }
        })
        .on_any_mouse_down(move |_, _, cx| {
            let _ = on_press.update(cx, |peek, cx| peek.dismiss(true, cx));
        })
        .when_some(card, |frame, card| {
            frame.relative().child(
                // Beside the sidebar, level with the line, over everything.
                div().absolute().top_0().right_0().size_0().child(
                    deferred(
                        anchored()
                            .offset(point(px(18.), px(-4.)))
                            .snap_to_window_with_margin(px(8.))
                            .child(card),
                    )
                    .with_priority(1),
                ),
            )
        })
}

fn label(text: &'static str) -> Div {
    div()
        .mb(px(1.))
        .ty(style::ty::MICRO)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::faint())
        .child(text)
}

/// What holds `row` up, in its color: a command to approve in mono.
fn call(row: &AgentRow, detail: Option<String>) -> Option<AnyElement> {
    let reason = row
        .effective
        .as_ref()
        .filter(|_| row.needs_attention())
        .map(|c| &c.reason);
    let (text, color, mono) = match (detail, reason) {
        (Some(text), Some(AttentionReason::Approval { .. })) => (text, style::wait(), true),
        (
            Some(text),
            Some(
                AttentionReason::Secret {}
                | AttentionReason::Question {}
                | AttentionReason::UnsupportedRequest { .. },
            ),
        ) => (text, style::ask(), false),
        (Some(text), Some(AttentionReason::RateLimited { .. })) => (text, style::wait(), false),
        (
            Some(text),
            Some(
                AttentionReason::TurnFailed { .. }
                | AttentionReason::SignedOut {}
                | AttentionReason::SpawnFailed { .. }
                | AttentionReason::RunLost { .. }
                | AttentionReason::SetupStopped { .. },
            ),
        ) => (text, style::fail(), false),
        (Some(text), _) => (text, style::muted(), false),
        // A failure already seen or snoozed still holds the session up.
        (None, _) => match &row.status {
            chasm_protocol::SessionStatus::Failed { message } => (
                message
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("Failed")
                    .to_owned(),
                style::fail(),
                false,
            ),
            _ => return None,
        },
    };
    Some(callout(text, color, mono, 3))
}

/// A note on the agent's process: why it has none, or the subagents and
/// background command that keep it running.
fn process_call(row: &AgentRow, off: Option<String>) -> Option<AnyElement> {
    let text = off.or_else(|| {
        let command = super::background(row).map(|cmd| format!("{cmd} is still running"));
        match (super::subagents_busy(row), command) {
            (Some(agents), Some(command)) => Some(format!("{agents}; {command}")),
            (agents, command) => agents.or(command),
        }
    })?;
    Some(callout(text, style::muted(), false, 5))
}

fn callout(text: String, color: gpui::Rgba, mono: bool, lines: usize) -> AnyElement {
    let tinted = color != style::muted();
    div()
        .px(style::r(8.))
        .py(style::r(5.))
        .rounded(style::radius::R6)
        .bg(if tinted {
            style::alpha(color, 0.1)
        } else {
            style::panel()
        })
        .text_color(color)
        .ty(if mono {
            style::ty::CAPTION.mono()
        } else {
            style::ty::LABEL
        })
        .line_clamp(lines)
        .child(SharedString::from(text))
        .into_any_element()
}

fn excerpt(text: &str, truncated: bool) -> SharedString {
    let text = text.trim_end();
    SharedString::from(if truncated {
        format!("{text}…")
    } else {
        text.to_owned()
    })
}

/// A hover card's frame.
fn surface() -> Div {
    crate::resources::view::frame(WIDTH).gap(style::r(9.))
}

fn card(
    shown: &Shown,
    row: &AgentRow,
    detail: Option<String>,
    now_ms: i64,
    idle_stop: super::IdleStop,
    titled: bool,
    merge: Option<Div>,
) -> Div {
    let loaded = match &shown.preview {
        Preview::Loaded(p) => Some(p),
        _ => None,
    };
    let prompt = loaded.and_then(|p| p.prompt.as_ref()).map(|e| {
        div().child(label("YOU")).child(
            div()
                .text_color(style::text())
                .line_clamp(2)
                .child(excerpt(&e.text, e.truncated)),
        )
    });
    let reply = loaded.and_then(|p| p.assistant.as_ref()).map(|e| {
        div().child(label("CLAUDE")).child(
            div()
                .text_color(style::text2())
                .line_clamp(3)
                .child(excerpt(&e.text, e.truncated)),
        )
    });
    let loading = (shown.preview == Preview::Loading)
        .then(|| div().text_color(style::faint()).child("Loading…"));
    let activity = match super::clock::words(row, now_ms) {
        Some(words) => Some(words),
        None if row.last_activity_ms <= 0 => None,
        _ => {
            let ago = match super::ago(row.last_activity_ms, now_ms) {
                now if now == "now" => "just now".to_owned(),
                ago => format!("{ago} ago"),
            };
            Some(match row.clock {
                Some(chasm_protocol::TurnClock::Ended { worked_ms }) => format!(
                    "{ago} · last turn worked {}",
                    crate::fmt::duration(worked_ms / 1000)
                ),
                _ => ago,
            })
        }
    };
    let activity_shown = activity.is_some();
    // Whether its agent has a process; nothing before it ever ran.
    let running = match &row.status {
        chasm_protocol::SessionStatus::New {} => None,
        _ if super::has_process(row) => Some(match &shown.memory {
            Some(m) => format!("running · {m}"),
            None => "running".to_owned(),
        }),
        _ => Some("not running".to_owned()),
    };
    let running_shown = running.is_some();
    let off = (!super::has_process(row))
        .then(|| super::process_tip(row, now_ms, idle_stop, None))
        .flatten();
    let meta = div()
        .flex()
        .gap(style::r(12.))
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .children(shown.branch.clone().map(|b| {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .ty(style::ty::CAPTION.mono())
                .child(SharedString::from(b))
        }))
        .children(activity.map(|a| div().flex_none().child(SharedString::from(a))))
        .children(running.map(|r| div().flex_none().child(SharedString::from(r))));
    surface()
        .when(titled, |card| {
            card.child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(style::strong())
                    .line_clamp(2)
                    .child(SharedString::from(row.title.clone())),
            )
        })
        .children(merge.map(|merge| {
            merge
                .py(style::r(8.))
                .border_y_1()
                .border_color(style::border())
        }))
        .children(prompt)
        .children(reply)
        .children(loading)
        .children(call(row, detail))
        .children(process_call(row, off))
        .when(
            shown.branch.is_some() || activity_shown || running_shown,
            |card| card.child(meta),
        )
}

#[cfg(test)]
mod tests {
    use chasm_protocol::Excerpt;

    use super::*;

    fn ids() -> (SessionId, SessionId) {
        (
            "01JEB6Q8Z3M4N5P6Q7R8S9T0A1".parse().unwrap(),
            "01JEB6Q8Z3M4N5P6Q7R8S9T0A2".parse().unwrap(),
        )
    }

    fn peek_body(text: &str) -> Result<FetchBody, FetchError> {
        Ok(FetchBody::Peek {
            rows: Vec::new(),
            preview: Some(PeekPreview {
                prompt: Some(Excerpt {
                    text: text.into(),
                    truncated: false,
                    at_ms: 1,
                }),
                ..PeekPreview::default()
            }),
        })
    }

    /// Rests on `session` until its card opens and fetches with `req`.
    fn open(dwell: &mut Dwell, session: SessionId, req: u32) -> u64 {
        let generation = dwell.moved(session, (10., 10.)).unwrap();
        assert_eq!(dwell.elapsed(generation), Some(session));
        dwell.sent(generation, FetchId(req));
        generation
    }

    #[test]
    fn a_rest_opens_the_card_and_its_fetch_fills_it() {
        let (a, _) = ids();
        let mut dwell = Dwell::default();
        let generation = dwell.moved(a, (10., 10.)).unwrap();
        assert_eq!(dwell.shown(), None);
        assert_eq!(dwell.elapsed(generation), Some(a));
        assert_eq!(dwell.shown(), Some((a, &Preview::Loading)));
        dwell.sent(generation, FetchId(1));
        assert!(dwell.fetched(FetchId(1), &peek_body("fix it")));
        assert!(
            matches!(dwell.shown(), Some((s, Preview::Loaded(p))) if s == a
            && p.prompt.as_ref().unwrap().text == "fix it")
        );
        // The timer fires once.
        assert_eq!(dwell.elapsed(generation), None);
    }

    #[test]
    fn jitter_keeps_the_rest_and_a_move_restarts_it() {
        let (a, _) = ids();
        let mut dwell = Dwell::default();
        let first = dwell.moved(a, (10., 10.)).unwrap();
        assert_eq!(dwell.moved(a, (10. + SLOP, 10. - SLOP)), None);
        assert_eq!(dwell.moved(a, (12., 8.)), None);
        assert_eq!(dwell.elapsed(first), Some(a));

        let mut dwell = Dwell::default();
        let first = dwell.moved(a, (10., 10.)).unwrap();
        // Drift counts from where the rest started, not from the last move.
        assert_eq!(dwell.moved(a, (12., 10.)), None);
        let second = dwell.moved(a, (14., 10.)).unwrap();
        assert_eq!(dwell.elapsed(first), None);
        assert_eq!(dwell.elapsed(second), Some(a));
        // Moving within the shown card's line keeps it, fetching nothing.
        assert_eq!(dwell.moved(a, (200., 12.)), None);
        assert!(dwell.shown().is_some());
    }

    #[test]
    fn crossing_lines_quickly_fetches_only_the_settled_one() {
        let (a, b) = ids();
        let mut dwell = Dwell::default();
        let ga = dwell.moved(a, (10., 10.)).unwrap();
        let gb = dwell.moved(b, (10., 30.)).unwrap();
        // A's leave arrives after B's first move.
        assert!(!dwell.left(a));
        assert_eq!(dwell.target(), Some(b));
        assert_eq!(dwell.elapsed(ga), None);
        assert_eq!(dwell.elapsed(gb), Some(b));
    }

    #[test]
    fn a_late_reply_never_fills_another_card() {
        let (a, b) = ids();
        let mut dwell = Dwell::default();
        open(&mut dwell, a, 1);
        // On to B, whose card opens before A's reply arrives.
        assert!(dwell.moved(b, (10., 30.)).is_some());
        assert_eq!(dwell.shown(), None);
        open(&mut dwell, b, 2);
        assert!(!dwell.fetched(FetchId(1), &peek_body("from a")));
        assert_eq!(dwell.shown(), Some((b, &Preview::Loading)));
        // Back to A: its old reply still doesn't count.
        dwell.left(b);
        open(&mut dwell, a, 3);
        assert!(!dwell.fetched(FetchId(1), &peek_body("old")));
        assert!(!dwell.fetched(FetchId(2), &peek_body("from b")));
        assert!(dwell.fetched(FetchId(3), &peek_body("new")));
    }

    #[test]
    fn a_failed_fetch_leaves_the_index_part() {
        let (a, _) = ids();
        let mut dwell = Dwell::default();
        open(&mut dwell, a, 1);
        let lost = Err(FetchError::Internal {
            message: "disconnected".into(),
        });
        assert!(dwell.fetched(FetchId(1), &lost));
        assert_eq!(dwell.shown(), Some((a, &Preview::Unavailable)));
    }

    #[test]
    fn leaving_or_dismissing_ends_a_rest_or_card() {
        let (a, _) = ids();
        for suppress in [false, true] {
            // While resting: the timer finds the rest gone.
            let mut dwell = Dwell::default();
            let generation = dwell.moved(a, (10., 10.)).unwrap();
            assert!(!dwell.dismiss(suppress));
            assert_eq!(dwell.elapsed(generation), None);
            // While shown: its reply finds the card gone.
            let mut dwell = Dwell::default();
            open(&mut dwell, a, 1);
            assert!(dwell.dismiss(suppress));
            assert_eq!(dwell.shown(), None);
            assert!(!dwell.fetched(FetchId(1), &peek_body("late")));
        }
        let mut dwell = Dwell::default();
        open(&mut dwell, a, 1);
        assert!(dwell.left(a));
        assert_eq!(dwell.target(), None);
    }

    #[test]
    fn a_suppressed_line_waits_for_the_pointer_to_leave() {
        let (a, b) = ids();
        let mut dwell = Dwell::default();
        open(&mut dwell, a, 1);
        // A click on the line.
        dwell.dismiss(true);
        assert_eq!(dwell.moved(a, (40., 10.)), None);
        dwell.left(a);
        assert!(dwell.moved(a, (40., 10.)).is_some());

        // Moving on to another line lifts it too.
        dwell.dismiss(true);
        assert!(dwell.moved(b, (40., 30.)).is_some());
        assert!(dwell.moved(a, (40., 10.)).is_some());
    }

    #[gpui::test]
    fn the_window_dismisses_what_its_rows_cannot(cx: &mut gpui::TestAppContext) {
        let (a, b) = ids();
        let sent = std::rc::Rc::new(std::cell::Cell::new(0));
        let peek = cx.new(|_| {
            let sent = sent.clone();
            HoverPeek::with_fetch(move |what, _| {
                assert!(matches!(
                    what,
                    FetchReq::Peek {
                        tail: 0,
                        preview: true,
                        ..
                    }
                ));
                sent.set(sent.get() + 1);
                FetchId(sent.get())
            })
        });
        let shown =
            |cx: &mut gpui::TestAppContext| peek.read_with(cx, |p, _| p.shown().map(|(s, _)| s));
        let reconcile = |cx: &mut gpui::TestAppContext,
                         selected: Option<SessionId>,
                         connection: Option<u64>,
                         covered: bool,
                         gone: Option<SessionId>| {
            let now = Surroundings {
                selected: selected.map(Selection::Agent),
                connection,
                covered,
                active: true,
            };
            peek.update(cx, |p, _| p.reconcile(now, |s| Some(s) != gone))
        };
        let rest = |cx: &mut gpui::TestAppContext| {
            peek.update(cx, |p, cx| p.left(a, cx));
            peek.update(cx, |p, cx| p.moved(a, point(px(10.), px(10.)), cx));
            cx.executor().advance_clock(DWELL);
            cx.run_until_parked();
        };
        reconcile(cx, None, Some(1), false, None);

        peek.update(cx, |p, cx| p.moved(a, point(px(10.), px(10.)), cx));
        cx.executor()
            .advance_clock(DWELL - Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(shown(cx), None);
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(shown(cx), Some(a));
        assert_eq!(sent.get(), 1);
        let fetched = Fetched {
            req: FetchId(1),
            body: peek_body("fix it"),
        };
        peek.update(cx, |p, cx| p.fetched(&fetched, cx));
        assert!(peek.read_with(cx, |p, _| matches!(
            p.shown(),
            Some((_, Preview::Loaded(_)))
        )));

        // A selection elsewhere.
        reconcile(cx, Some(b), Some(1), false, None);
        assert_eq!(shown(cx), None);
        rest(cx);
        assert_eq!(shown(cx), Some(a));
        // Its row going away.
        reconcile(cx, Some(b), Some(1), false, Some(a));
        assert_eq!(shown(cx), None);
        rest(cx);
        // A reconnect, even one the status doesn't show.
        reconcile(cx, Some(b), Some(2), false, None);
        assert_eq!(shown(cx), None);
        rest(cx);
        // A menu or sheet over the sidebar: no card under it either.
        reconcile(cx, Some(b), Some(2), true, None);
        assert_eq!(shown(cx), None);
        rest(cx);
        assert_eq!(shown(cx), None);
        // Nor while chasmd is away.
        reconcile(cx, Some(b), None, false, None);
        rest(cx);
        assert_eq!(shown(cx), None);
        reconcile(cx, Some(b), Some(3), false, None);
        rest(cx);
        assert_eq!(shown(cx), Some(a));
        // The window going to the background.
        let inactive = Surroundings {
            selected: Some(Selection::Agent(b)),
            connection: Some(3),
            covered: false,
            active: false,
        };
        peek.update(cx, |p, _| p.reconcile(inactive, |_| true));
        assert_eq!(shown(cx), None);
        // Only the rests that lasted fetched.
        assert_eq!(sent.get(), 5);

        // A row going away mid-rest takes its timer along.
        reconcile(cx, Some(b), Some(3), false, None);
        peek.update(cx, |p, cx| p.moved(a, point(px(30.), px(30.)), cx));
        reconcile(cx, Some(b), Some(3), false, Some(a));
        cx.executor().advance_clock(DWELL);
        cx.run_until_parked();
        assert_eq!(shown(cx), None);
        assert_eq!(sent.get(), 5);

        // A click selects its line, which then can't report the pointer
        // leaving: once selected elsewhere, a return rests again.
        peek.update(cx, |p, cx| p.moved(a, point(px(10.), px(10.)), cx));
        peek.update(cx, |p, cx| p.dismiss(true, cx));
        reconcile(cx, Some(a), Some(3), false, Some(a));
        reconcile(cx, Some(b), Some(3), false, None);
        peek.update(cx, |p, cx| p.moved(a, point(px(20.), px(20.)), cx));
        cx.executor().advance_clock(DWELL);
        cx.run_until_parked();
        assert_eq!(shown(cx), Some(a));
        assert_eq!(sent.get(), 6);
    }
}
