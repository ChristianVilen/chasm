//! Wake-ups in the chat: the header's mark and its popover (`.hbm`,
//! `.hbpop`), the row where the agent set one that wakes it once
//! (`.wakeset`), and how a prompt a wake-up sent reads.

use chasm_model::{
    ChasmSource, ItemBody, LiveState, PromptSource, ScopeId, ToolKind, ToolOutcome, TurnState,
};
use chasm_protocol::{Action, WakeState, Wakeup, WakeupCadence, WakeupEnd, lower_first};
use chasm_ui::menu::anchored_menu;
use chasm_ui::tip::Beside as _;
use chrono::{Local, TimeZone};
use gpui::{AnyElement, App, Context, Div, ElementId, SharedString, WeakEntity, div, prelude::*};

use super::ChatView;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;
pub use crate::times::clock;

/// The longest a prompt shows in the popover and the row, in lines.
const PROMPT_LINES: usize = 2;

/// The ID of the wake-up a finished `chasm agent wakeup add` call set to
/// wake the agent once, as its output says: such a call shows as the
/// wake-up's row instead.
pub(crate) fn wake_up_set(body: &ItemBody) -> Option<&str> {
    let ItemBody::ToolCall {
        tool: ToolKind::Bash,
        input,
        result: Some(result),
        ..
    } = body
    else {
        return None;
    };
    let command = input.get("command").and_then(|c| c.as_str())?;
    if !command.contains("wakeup add") {
        return None;
    }
    // A command that failed, or that printed more than the one line an add
    // does, has more to show than the wake-up it set.
    if result.outcome != ToolOutcome::Success || result.preview.trim().lines().count() > 2 {
        return None;
    }
    result.preview.lines().find_map(|line| {
        // A repeating one says how often instead: "wake-up k3x9ab: every 10m".
        let (id, _) = line.strip_prefix("wake-up ")?.split_once(": at ")?;
        (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())).then_some(id)
    })
}

/// A prompt a wake-up sent, in the parts it is drawn in: the line that
/// says which wake it is, the agent's own prompt, and the closing line that
/// says how to remove the wake-up, if it has one.
pub(crate) fn wake_parts(text: &str) -> (&str, &str, Option<&str>) {
    let (head, rest) = text.split_once('\n').unwrap_or((text, ""));
    match rest.rsplit_once('\n') {
        Some((body, foot)) if foot.starts_with("(Remove it with ") => (head, body, Some(foot)),
        _ if rest.starts_with("(Remove it with ") => (head, "", Some(rest)),
        _ => (head, rest, None),
    }
}

/// How far off `ms` is, as the sidebar says it: "in 20m", "in 11h 24m",
/// "in 2d 3h".
pub fn until(ms: i64, now: i64) -> String {
    let minutes = (ms - now + 30_000).div_euclid(60_000);
    let (days, hours, mins) = (minutes / 1440, minutes % 1440 / 60, minutes % 60);
    match minutes {
        ..=0 => "now".into(),
        1..60 => format!("in {minutes}m"),
        60..1440 if mins == 0 => format!("in {hours}h"),
        60..1440 => format!("in {hours}h {mins}m"),
        _ if hours == 0 => format!("in {days}d"),
        _ => format!("in {days}d {hours}h"),
    }
}

/// `ms` as [`clock`] says it, in a sentence: "at 14:30", "Dec 27 00:21".
pub fn at(ms: i64, now: i64) -> String {
    let time = clock(ms, now);
    match time.contains(' ') {
        true => time,
        false => format!("at {time}"),
    }
}

/// `ms` as a day, or the time of day when it is today: "Jan 5", "18:00".
fn day(ms: i64, now: i64) -> String {
    let at = |ms| Local.timestamp_millis_opt(ms).single();
    match (at(ms), at(now)) {
        (Some(t), Some(n)) if t.date_naive() == n.date_naive() => t.format("%H:%M").to_string(),
        (Some(t), _) => t.format("%b %-d").to_string(),
        _ => String::new(),
    }
}

/// How many times a wake-up has run, of how many it may.
fn runs(runs: u32, max: Option<u32>) -> String {
    match (runs, max) {
        (n, Some(max)) => format!("{n} of {max} runs"),
        (1, None) => "1 run".into(),
        (n, None) => format!("{n} runs"),
    }
}

/// Whether `id` is one of the live ones of `beats`.
fn lists(beats: &[Wakeup], id: &str) -> bool {
    beats.iter().any(|b| b.id == id && b.ended.is_none())
}

/// Where a wake that has fallen due waits: what it is waiting for.
fn waits_for(live: &LiveState, now: i64) -> &'static str {
    if (live.rate_limit_rejection.as_ref())
        .and_then(|e| e.resets_at_ms)
        .is_some_and(|reset| reset > now)
    {
        "waits for the usage limit to reset"
    } else if !live.open_requests.is_empty() {
        "waits for the open request"
    } else if matches!(live.turn, TurnState::Running { .. }) {
        "waits for the running turn to end"
    } else {
        "about to be sent"
    }
}

/// When the wake-up next wakes the agent: now if a wake is due.
fn next(beat: &Wakeup) -> i64 {
    beat.pending_ms.or(beat.next_ms).unwrap_or(i64::MAX)
}

/// The live wake-ups, by when they wake the agent next.
fn live(beats: &[Wakeup]) -> Vec<&Wakeup> {
    let mut live: Vec<_> = beats.iter().filter(|b| b.ended.is_none()).collect();
    live.sort_by_key(|b| next(b));
    live
}

/// When `beat` wakes the agent, as the command palette lists it: "14:30
/// (in 20m)", "Every 10 minutes, next at 14:30".
pub fn palette_state(beat: &Wakeup, now: i64) -> String {
    let next = next(beat);
    match beat.cadence.repeat() {
        _ if next <= now => "Due".to_owned(),
        Some(repeat) => format!("{}, next {}", repeat.words(), at(next, now)),
        None => format!("{} ({})", clock(next, now), until(next, now)),
    }
}

pub(super) fn button(id: impl Into<ElementId>, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .h(style::height::H22)
        .px(style::r(9.))
        .rounded(style::radius::R5)
        .border_1()
        .border_color(style::edge())
        .ty(style::ty::CAPTION)
        .text_color(style::text2())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .active(|s| s.bg(style::press()).text_color(style::text()))
        .child(label)
}

/// A prompt in the popover: its words on at most [`PROMPT_LINES`] lines,
/// or all of it as written while `open`.
fn prompt(text: &str, open: bool) -> Div {
    let text = if open {
        text.trim().to_owned()
    } else {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    div()
        .w_full()
        .min_w_0()
        .ty(style::ty::CAPTION)
        .text_color(style::muted())
        .when(!open, |d| d.line_clamp(PROMPT_LINES).text_ellipsis())
        .child(SharedString::from(text))
}

/// Whether a prompt may not fit [`PROMPT_LINES`] lines of the popover.
fn long(text: &str) -> bool {
    text.trim().lines().count() > PROMPT_LINES || text.chars().count() > 100
}

fn note(text: String, tone: gpui::Rgba, glyph: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .ty(style::ty::CAPTION)
        .text_color(tone)
        .children(glyph.then(|| icon(Icon::Clock, style::icon::I11).text_color(tone)))
        .child(SharedString::from(text))
}

impl ChatView {
    /// The session's wake-ups the live snapshot lists, newest ended last.
    fn wakeups<'a>(&self, cx: &'a App) -> &'a [Wakeup] {
        self.live_ref(cx).map_or(&[], |l| l.wakeups.as_slice())
    }

    /// The header's mark: the time of the next wake-up. It opens the popover
    /// that lists them all.
    pub fn wakeup_mark(&self, me: WeakEntity<Self>, cx: &App) -> Option<AnyElement> {
        let now = crate::times::now_ms();
        let live = live(self.wakeups(cx));
        let first = *live.first()?;
        let when = at(next(first), now);
        let tip = match (live.len(), first.cadence.repeat()) {
            _ if first.pending_ms.is_some() => "Wake-up due".to_owned(),
            (1, None) => format!("Wakes the agent {when}"),
            (1, Some(repeat)) => format!(
                "Wakes the agent {}, next {when}",
                lower_first(&repeat.words())
            ),
            (n, _) => format!("{n} wake-ups, next {when}"),
        };
        let id = format!("header-wake-ups-{}", self.session);
        let target = id.clone();
        let hovered = me.clone();
        Some(
            div()
                .id(SharedString::from(id))
                .relative()
                .children(crate::control::maybe_target(move || target.clone()))
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S4)
                .h(style::height::H18)
                .px(style::space::S6)
                .mx(-style::space::S4)
                .rounded(style::radius::R4)
                .ty(style::ty::LABEL)
                .text_color(style::accent())
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .on_hover(move |hovered_now, _, cx| {
                    hovered
                        .update(cx, |this, _| this.wakeup_mark_hovered = *hovered_now)
                        .ok();
                })
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                .on_click(move |_, _, cx| {
                    me.update(cx, |this, cx| this.set_wakeup_menu(!this.wakeup_menu, cx))
                        .ok();
                })
                .child(icon(Icon::Clock, style::icon::I12).text_color(style::accent()))
                .child(SharedString::from(clock(next(first), now)))
                .into_any_element(),
        )
    }

    /// Opens the popover now if the chat lists the wake-up `id` as live,
    /// else once its live state is in, if it is among them then.
    pub fn open_wakeup_menu(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.live_ref(cx).is_none() {
            self.wakeup_menu_wanted = Some(id.to_owned());
        } else if lists(self.wakeups(cx), id) {
            self.set_wakeup_menu(true, cx);
        }
    }

    fn set_wakeup_menu(&mut self, open: bool, cx: &mut Context<Self>) {
        self.wakeup_menu = open;
        self.wakeup_prompts_open.clear();
        if open {
            self.watches.menu = false;
        }
        cx.notify();
    }

    /// Follows the wake-ups `beats` now lists: opens the popover for the one
    /// wanted, and closes it with none left, so that it doesn't open by
    /// itself on the next one.
    pub(super) fn wakeups_changed(&mut self, beats: &[Wakeup]) {
        if let Some(wanted) = self.wakeup_menu_wanted.take()
            && lists(beats, &wanted)
        {
            self.wakeup_menu = true;
            self.watches.menu = false;
        }
        self.wakeup_menu &= beats.iter().any(|b| b.ended.is_none());
    }

    /// The popover under the header's mark, while it is open: the wake-ups
    /// by when they come next, each with its prompt and Cancel.
    pub fn wakeup_popover(&self, me: WeakEntity<Self>, cx: &App) -> Option<AnyElement> {
        if !self.wakeup_menu {
            return None;
        }
        let now = crate::times::now_ms();
        let live_state = &self.live_ref(cx)?.state;
        let live = live(self.wakeups(cx));
        if live.is_empty() {
            return None;
        }
        // As a menu's section headings are.
        let heading = |text: &'static str| {
            div()
                .px(style::r(8.))
                .pt(style::r(5.))
                .pb(style::r(2.))
                .ty(style::ty::CAPTION)
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(style::muted())
                .child(text)
        };
        let cancel = |id: String| {
            let me = me.clone();
            let key = format!("wake-up-cancel-{id}");
            let target = key.clone();
            button(ElementId::Name(key.into()), "Cancel")
                .relative()
                .children(crate::control::maybe_target(move || target.clone()))
                .tooltip_beside(move |_, cx| {
                    crate::tooltip::text("The agent won't be woken for it", cx)
                })
                .on_click(move |_, _, cx| {
                    me.update(cx, |this, cx| this.end_wakeup(&id, cx)).ok();
                })
        };
        // A long prompt opens in full on a click, and closes on another.
        let text = |beat: &Wakeup| {
            let open = self.wakeup_prompts_open.contains(&beat.id);
            let body = prompt(&beat.prompt, open);
            if !long(&beat.prompt) {
                return body.into_any_element();
            }
            let me = me.clone();
            let id = beat.id.clone();
            body.id(SharedString::from(format!("wake-up-prompt-{id}")))
                .cursor_pointer()
                .hover(|s| s.text_color(style::text2()))
                .on_click(move |_, _, cx| {
                    me.update(cx, |this, cx| {
                        if !this.wakeup_prompts_open.remove(&id) {
                            this.wakeup_prompts_open.insert(id.clone());
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .into_any_element()
        };
        let line = |text: String, tone: gpui::Rgba| {
            div()
                .min_w_0()
                .ty(style::ty::CAPTION)
                .text_color(tone)
                .truncate()
                .child(SharedString::from(text))
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let rule = || {
            div()
                .h(style::border::HAIRLINE)
                .mx(style::r(8.))
                .my(style::r(4.))
                .bg(style::border())
        };
        // Each row is as wide as the popover, whatever its text: what
        // doesn't fit wraps, clamps or ends in an ellipsis.
        let row = |top: Div, rest: Vec<AnyElement>| {
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(style::r(2.))
                .px(style::r(8.))
                .py(style::r(5.))
                .child(top)
                .children(rest)
        };
        let top = |lead: Div, button: gpui::Stateful<Div>| {
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(lead.flex_1().min_w_0())
                .child(button)
        };
        rows.push(heading("Wake-ups").into_any_element());
        for (n, beat) in live.iter().enumerate() {
            if n > 0 {
                rows.push(rule().into_any_element());
            }
            let at = next(beat);
            let due = beat.pending_ms.is_some();
            let lead = div()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .child(
                    div()
                        .flex_none()
                        .ty(style::ty::LABEL)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(style::strong())
                        .child(clock(at, now)),
                )
                .children((!due).then(|| {
                    div()
                        .flex_none()
                        .ty_beside(style::ty::CAPTION, style::ty::LABEL, cx)
                        .text_color(style::text2())
                        .child(until(at, now))
                }))
                .children(beat.name.clone().map(|name| {
                    div()
                        .min_w_0()
                        .truncate()
                        .ty_beside(style::ty::CAPTION.mono(), style::ty::LABEL, cx)
                        .text_color(style::muted())
                        .child(SharedString::from(name))
                }));
            let mut rest = Vec::new();
            if let Some(repeat) = beat.cadence.repeat() {
                rest.push(line(repeat.words(), style::text2()).into_any_element());
                let mut facts = runs(beat.runs, beat.max_runs);
                if let Some(at) = beat.expires_ms {
                    facts.push_str(&format!(" · ends {}", day(at, now)));
                }
                rest.push(line(facts, style::faint()).into_any_element());
            }
            rest.push(text(beat));
            if due {
                let why = waits_for(live_state, now);
                rest.push(note(format!("Due: {why}"), style::wait(), true).into_any_element());
            } else if let Some(at) = beat.last_coalesced_ms {
                rest.push(
                    note(
                        format!(
                            "Last coalesced at {}: a wake was already waiting",
                            clock(at, now)
                        ),
                        style::muted(),
                        false,
                    )
                    .into_any_element(),
                );
            }
            rows.push(row(top(lead, cancel(beat.id.clone())), rest).into_any_element());
        }
        let dismiss = me.clone();
        let panel = chasm_ui::menu::panel()
            .id(SharedString::from(format!(
                "wake-up-popover-{}",
                self.session
            )))
            .w(style::r(360.))
            // The header it opens from keeps its text on one line; the
            // popover's wraps.
            .whitespace_normal()
            // A long list scrolls, its last Cancel within reach, and the
            // popover stays in the window.
            .max_h(
                style::r(480.)
                    .to_pixels(chasm_ui::theme::rem(cx))
                    .min(self.room),
            )
            .p_0()
            // A press on a mark toggles the popover instead.
            .on_mouse_down_out(move |_, _, cx| {
                dismiss
                    .update(cx, |this, cx| {
                        if !this.wakeup_mark_hovered {
                            this.wakeup_menu = false;
                            this.wakeup_prompts_open.clear();
                            cx.notify();
                        }
                    })
                    .ok();
            })
            // The rows scroll inside the frame, which an absolute menu mark
            // fills: GPUI would count that as content of a scrolling frame
            // and leave rows that fit scrollable by the padding.
            .child(
                chasm_ui::scroll_edges::shaded(
                    div()
                        .id("wake-up-rows")
                        .w_full()
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .p(style::r(4.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .rounded(style::radius::R8),
            );
        Some(
            anchored_menu(panel)
                .offset_y(style::r(4.))
                .into_any_element(),
        )
    }

    /// Ends the wake-up `id`.
    fn end_wakeup(&mut self, id: &str, cx: &mut Context<Self>) {
        let action = Action::RemoveWakeup {
            session: self.session,
            wakeup: id.to_owned(),
        };
        self.hub.update(cx, |hub, _| hub.act(action));
        // Emptied, the popover has nothing to show; the snapshot that says
        // so closes it.
        cx.notify();
    }

    /// Whether the transcript shows the turn that wake-up `id`'s wake
    /// prompt started.
    fn wake_started(&self, id: &str, cx: &App) -> bool {
        let Some(view) = self.view(self.hub.read(cx), &ScopeId::Main {}) else {
            return false;
        };
        view.rows.values().rev().any(|row| {
            matches!(
                &row.item.body,
                ItemBody::UserMessage {
                    source: Some(PromptSource::Chasm {
                        reason: ChasmSource::Wakeup { id: beat, .. },
                    }),
                    ..
                } if beat == id
            )
        })
    }

    /// The row where the agent set the wake-up `id`: when it comes, and
    /// Cancel while it hasn't; once over, that it woke the agent or was
    /// cancelled. `None` while the snapshot doesn't list it.
    pub(super) fn wake_up_row(&self, id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = crate::times::now_ms();
        let beat = self.wakeups(cx).iter().find(|b| b.id == id)?.clone();
        let WakeupCadence::At { at_ms } = beat.cadence.clone() else {
            return None;
        };
        let over = beat.ended.is_some();
        // The wake prompt was queued when the wake-up fired: only the turn
        // it starts is the agent waking.
        let started = self.wake_started(&beat.id, cx);
        let state = match beat.ended {
            Some((WakeupEnd::Fired {}, at)) if started => {
                format!("Woke the agent at {}", clock(at, now))
            }
            Some((WakeupEnd::Fired {}, _)) => match beat.wake {
                Some(WakeState::Queued {}) => format!(
                    "Due at {} · waiting for the current turn",
                    clock(at_ms, now)
                ),
                Some(WakeState::Sent {}) => {
                    format!("Due at {} · waking the agent", clock(at_ms, now))
                }
                None => format!(
                    "The wake due at {} never reached the agent",
                    clock(at_ms, now)
                ),
            },
            Some((WakeupEnd::Removed {}, at)) => format!("Cancelled at {}", clock(at, now)),
            Some((WakeupEnd::Archived {}, at)) => {
                format!(
                    "Never woke the agent: it was archived at {}",
                    clock(at, now)
                )
            }
            Some((WakeupEnd::FolderGone {}, _)) => {
                "Never woke the agent: the chat's folder is gone".to_owned()
            }
            Some((_, at)) => format!("Ended at {}", clock(at, now)),
            None => {
                let at = beat.next_ms.unwrap_or(at_ms);
                match beat.pending_ms {
                    // Due, and held back until the session can take it.
                    Some(due) => {
                        format!("Due at {} · waiting for the current turn", clock(due, now))
                    }
                    None => format!("Wakes the agent at {} · {}", clock(at, now), until(at, now)),
                }
            }
        };
        let tone = if over {
            style::faint()
        } else {
            style::accent()
        };
        let key = SharedString::from(format!("wake-cancel-{id}"));
        let cancel = {
            let me = cx.entity().downgrade();
            let id = id.to_owned();
            div()
                .id(ElementId::Name(key))
                .flex_none()
                .ty(style::ty::LABEL)
                .text_color(style::accent())
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    me.update(cx, |this, cx| this.end_wakeup(&id, cx)).ok();
                })
                .child("Cancel")
        };
        Some(
            div()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .pl(style::space::S2)
                .min_w_0()
                .ty(style::ty::LABEL)
                .text_color(style::muted())
                .child(icon(Icon::Clock, style::icon::I13).text_color(tone))
                .child(
                    div()
                        .flex_none()
                        .text_color(if over { style::faint() } else { style::text2() })
                        .child(SharedString::from(state)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_color(style::faint())
                        .child(SharedString::from(
                            beat.prompt.lines().next().unwrap_or("").to_owned(),
                        )),
                )
                .children((!over).then_some(cancel))
                .into_any_element(),
        )
    }
}
