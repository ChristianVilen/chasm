//! Heartbeats in the chat: the header's marks and their popover (`.hbm`,
//! `.hbpop`), the row where the agent set a wake-up (`.wakeset`), and how
//! a prompt a heartbeat sent reads.

use chasm_model::{
    ChasmSource, ItemBody, LiveState, PromptSource, ScopeId, ToolKind, ToolOutcome, TurnState,
};
use chasm_protocol::{Action, Heartbeat, HeartbeatCadence, HeartbeatEnd, WakeState};
use chasm_ui::menu::anchored_menu;
use chasm_ui::tip::Beside as _;
use chrono::{Local, TimeZone};
use gpui::{AnyElement, App, Context, Div, ElementId, SharedString, WeakEntity, div, prelude::*};

use super::ChatView;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// The longest a prompt shows in the popover and the row, in lines.
const PROMPT_LINES: usize = 2;

/// The ID of the wake-up a finished `chasm agent heartbeat add` call set,
/// as its output says: such a call shows as the wake-up's row instead.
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
    if !(command.contains("heartbeat add") || command.contains("heartbeat create")) {
        return None;
    }
    // A command that failed, or that printed more than the one line an add
    // does, has more to show than the wake-up it set.
    if result.outcome != ToolOutcome::Success || result.preview.trim().lines().count() > 2 {
        return None;
    }
    result.preview.lines().find_map(|line| {
        let (id, _) = line.strip_prefix("wake-up ")?.split_once(':')?;
        (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())).then_some(id)
    })
}

/// A prompt a heartbeat sent, in the parts it is drawn in: the line that
/// says which wake it is, the agent's own prompt, and the closing line that
/// says how to remove the heartbeat, if it has one.
pub(crate) fn wake_parts(text: &str) -> (&str, &str, Option<&str>) {
    let (head, rest) = text.split_once('\n').unwrap_or((text, ""));
    match rest.rsplit_once('\n') {
        Some((body, foot)) if foot.starts_with("(Remove it with ") => (head, body, Some(foot)),
        _ if rest.starts_with("(Remove it with ") => (head, "", Some(rest)),
        _ => (head, rest, None),
    }
}

/// `ms` as the local time of day, with the date when it isn't today.
pub(crate) fn clock(ms: i64, now: i64) -> String {
    let at = |ms| Local.timestamp_millis_opt(ms).single();
    match (at(ms), at(now)) {
        (Some(t), Some(n)) if t.date_naive() == n.date_naive() => t.format("%H:%M").to_string(),
        (Some(t), _) => t.format("%b %-d %H:%M").to_string(),
        _ => String::new(),
    }
}

/// How far off `ms` is, as the sidebar says it: "in 20m", "in 11h 24m",
/// "in 2d 3h".
pub(crate) fn until(ms: i64, now: i64) -> String {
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

/// When `ms` is, briefly: the time of day while it is within a day, with
/// how far off it is, else the date and time.
fn when(ms: i64, now: i64) -> String {
    if ms - now <= 86_400_000 {
        let at = Local.timestamp_millis_opt(ms).single();
        let time = at.map_or_else(String::new, |t| t.format("%H:%M").to_string());
        format!("{time} ({})", until(ms, now))
    } else {
        clock(ms, now)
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

/// How often a heartbeat repeats: "Every day", "Every 2 hours",
/// "Every 10 min".
fn cadence(every_ms: u64) -> String {
    let secs = every_ms / 1000;
    let (n, one, many) = match secs {
        s if s % 86_400 == 0 => (s / 86_400, "day", "days"),
        s if s % 3600 == 0 => (s / 3600, "hour", "hours"),
        s if s % 60 == 0 => (s / 60, "minute", "min"),
        s => (s, "second", "s"),
    };
    match n {
        1 => format!("Every {one}"),
        n => format!("Every {n} {many}"),
    }
}

/// How many times a heartbeat has run, of how many it may.
fn runs(runs: u32, max: Option<u32>) -> String {
    match (runs, max) {
        (n, Some(max)) => format!("{n} of {max} runs"),
        (1, None) => "1 run".into(),
        (n, None) => format!("{n} runs"),
    }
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

/// When the heartbeat next wakes the agent: now if a wake is due.
fn next(beat: &Heartbeat) -> i64 {
    beat.pending_ms.or(beat.next_ms).unwrap_or(i64::MAX)
}

/// The live wake-ups, then the live repeating heartbeats, each by when
/// they wake next.
pub(crate) fn live(beats: &[Heartbeat]) -> (Vec<&Heartbeat>, Vec<&Heartbeat>) {
    let (mut wakes, mut repeats): (Vec<_>, Vec<_>) = (beats.iter())
        .filter(|b| b.ended.is_none())
        .partition(|b| b.cadence.once());
    wakes.sort_by_key(|b| next(b));
    repeats.sort_by_key(|b| next(b));
    (wakes, repeats)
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
    /// The session's heartbeats the live snapshot lists, newest ended last.
    fn heartbeats<'a>(&self, cx: &'a App) -> &'a [Heartbeat] {
        self.live_ref(cx).map_or(&[], |l| l.heartbeats.as_slice())
    }

    /// The header's marks: the time of the next wake-up, and how many
    /// heartbeats repeat. Either opens the popover that lists them all.
    pub(crate) fn heartbeat_marks(&self, me: WeakEntity<Self>, cx: &App) -> Vec<AnyElement> {
        let now = crate::sidebar::now_ms();
        let (wakes, repeats) = live(self.heartbeats(cx));
        let mark = |id: String, glyph: Icon, label: String, tip: String| {
            let me = me.clone();
            div()
                .id(SharedString::from(id))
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
                .on_hover({
                    let me = me.clone();
                    move |hovered, _, cx| {
                        me.update(cx, |this, _| this.heartbeat_mark_hovered = *hovered)
                            .ok();
                    }
                })
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
                .on_click(move |_, _, cx| {
                    me.update(cx, |this, cx| {
                        this.heartbeat_menu = !this.heartbeat_menu;
                        this.heartbeat_prompts_open.clear();
                        this.watches.menu = false;
                        cx.notify();
                    })
                    .ok();
                })
                .child(icon(glyph, style::icon::I12).text_color(style::accent()))
                .child(SharedString::from(label))
        };
        let mut marks = Vec::new();
        if let Some(wake) = wakes.first() {
            let at = clock(next(wake), now);
            let more = match wakes.len() {
                1 => String::new(),
                n => format!(" (and {} more)", n - 1),
            };
            marks.push(
                mark(
                    format!("header-wake-up-{}", self.session),
                    Icon::Clock,
                    at.clone(),
                    format!("The agent asked to be woken at {at}{more}"),
                )
                .into_any_element(),
            );
        }
        if !repeats.is_empty() {
            let tip = match repeats.as_slice() {
                [beat] => {
                    let words = beat
                        .cadence
                        .repeat()
                        .map_or_else(String::new, |r| r.words());
                    match beat.next_ms {
                        Some(at) => format!(
                            "A heartbeat wakes this agent: {words}, next {}",
                            clock(at, now)
                        ),
                        None => format!("A heartbeat wakes this agent: {words}"),
                    }
                }
                _ => "Heartbeats wake this agent on a schedule".into(),
            };
            marks.push(
                mark(
                    format!("header-heartbeats-{}", self.session),
                    Icon::Loop,
                    repeats.len().to_string(),
                    tip,
                )
                .into_any_element(),
            );
        }
        marks
    }

    /// The popover under the header's marks, while it is open: wake-ups
    /// above heartbeats, each with its prompt and a button that ends it.
    pub(crate) fn heartbeat_popover(&self, me: WeakEntity<Self>, cx: &App) -> Option<AnyElement> {
        if !self.heartbeat_menu {
            return None;
        }
        let now = crate::sidebar::now_ms();
        let live_state = &self.live_ref(cx)?.state;
        let (wakes, repeats) = live(self.heartbeats(cx));
        if wakes.is_empty() && repeats.is_empty() {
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
        let end = |id: String, label: &'static str, tip: &'static str| {
            let me = me.clone();
            let key = SharedString::from(format!("hb-end-{id}"));
            button(ElementId::Name(key), label)
                .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
                .on_click(move |_, _, cx| {
                    me.update(cx, |this, cx| this.end_heartbeat(&id, cx)).ok();
                })
        };
        // A long prompt opens in full on a click, and closes on another.
        let text = |beat: &Heartbeat| {
            let open = self.heartbeat_prompts_open.contains(&beat.id);
            let body = prompt(&beat.prompt, open);
            if !long(&beat.prompt) {
                return body.into_any_element();
            }
            let me = me.clone();
            let id = beat.id.clone();
            body.id(SharedString::from(format!("hb-prompt-{id}")))
                .cursor_pointer()
                .hover(|s| s.text_color(style::text2()))
                .on_click(move |_, _, cx| {
                    me.update(cx, |this, cx| {
                        if !this.heartbeat_prompts_open.remove(&id) {
                            this.heartbeat_prompts_open.insert(id.clone());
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
        if !wakes.is_empty() {
            rows.push(heading("Wake-ups").into_any_element());
            for (n, beat) in wakes.iter().enumerate() {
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
                            .min_w_0()
                            .truncate()
                            .ty_beside(style::ty::CAPTION, style::ty::LABEL, cx)
                            .text_color(style::text2())
                            .child(until(at, now))
                    }));
                let mut rest = vec![text(beat)];
                if due {
                    let why = waits_for(live_state, now);
                    rest.push(note(format!("Due: {why}"), style::wait(), true).into_any_element());
                }
                rows.push(
                    row(
                        top(
                            lead,
                            end(beat.id.clone(), "Cancel", "The agent won't be woken for it"),
                        ),
                        rest,
                    )
                    .into_any_element(),
                );
            }
        }
        if !wakes.is_empty() && !repeats.is_empty() {
            rows.push(rule().into_any_element());
        }
        if !repeats.is_empty() {
            rows.push(heading("Heartbeats").into_any_element());
            for (n, beat) in repeats.iter().enumerate() {
                if n > 0 {
                    rows.push(rule().into_any_element());
                }
                let mut schedule = match &beat.cadence {
                    HeartbeatCadence::Every { every_ms } => cadence(*every_ms),
                    HeartbeatCadence::At { at_ms } => clock(*at_ms, now),
                    HeartbeatCadence::Cron { cron } => {
                        chasm_protocol::Repeat::Cron { cron: cron.clone() }.words()
                    }
                };
                if let Some(at) = beat.next_ms {
                    schedule.push_str(&format!(" · next {}", when(at, now)));
                }
                let mut facts = runs(beat.runs, beat.max_runs);
                if let Some(at) = beat.expires_ms {
                    facts.push_str(&format!(" · ends {}", day(at, now)));
                }
                let name = beat.name.clone().unwrap_or_else(|| beat.id.clone());
                let lead = div()
                    .ty(style::ty::LABEL.mono())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .truncate()
                    .child(SharedString::from(name));
                let mut rest = vec![
                    line(schedule, style::text2()).into_any_element(),
                    line(facts, style::faint()).into_any_element(),
                    div().h(style::r(2.)).into_any_element(),
                    text(beat),
                ];
                if beat.pending_ms.is_some() {
                    let why = waits_for(live_state, now);
                    rest.push(
                        note(format!("Pending: {why}"), style::wait(), true).into_any_element(),
                    );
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
                rows.push(
                    row(
                        top(
                            lead,
                            end(
                                beat.id.clone(),
                                "Stop",
                                "Removes it; a wake that is waiting is dropped too",
                            ),
                        ),
                        rest,
                    )
                    .into_any_element(),
                );
            }
        }
        let dismiss = me.clone();
        let panel = chasm_ui::menu::panel()
            .id(SharedString::from(format!(
                "heartbeat-popover-{}",
                self.session
            )))
            .w(style::r(360.))
            // The header it opens from keeps its text on one line; the
            // popover's wraps.
            .whitespace_normal()
            // A long list scrolls, its last Stop within reach, and the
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
                        if !this.heartbeat_mark_hovered {
                            this.heartbeat_menu = false;
                            this.heartbeat_prompts_open.clear();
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
                        .id("heartbeat-rows")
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

    /// Ends the heartbeat `id`: cancels a wake-up, stops a heartbeat.
    fn end_heartbeat(&mut self, id: &str, cx: &mut Context<Self>) {
        let action = Action::RemoveHeartbeat {
            session: self.session,
            heartbeat: id.to_owned(),
        };
        self.hub.update(cx, |hub, _| hub.act(action));
        // Emptied, the popover has nothing to show; the snapshot that says
        // so closes it.
        cx.notify();
    }

    /// Whether the transcript shows the turn that heartbeat `id`'s wake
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
                        reason: ChasmSource::Heartbeat { id: beat, .. },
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
        let now = crate::sidebar::now_ms();
        let beat = self.heartbeats(cx).iter().find(|b| b.id == id)?.clone();
        let HeartbeatCadence::At { at_ms } = beat.cadence.clone() else {
            return None;
        };
        let over = beat.ended.is_some();
        // The wake prompt was queued when the wake-up fired: only the turn
        // it starts is the agent waking.
        let started = self.wake_started(&beat.id, cx);
        let state = match beat.ended {
            Some((HeartbeatEnd::Fired {}, at)) if started => {
                format!("Woke the agent at {}", clock(at, now))
            }
            Some((HeartbeatEnd::Fired {}, _)) => match beat.wake {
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
            Some((HeartbeatEnd::Removed {}, at)) => format!("Cancelled at {}", clock(at, now)),
            Some((HeartbeatEnd::Archived {}, at)) => {
                format!(
                    "Never woke the agent: it was archived at {}",
                    clock(at, now)
                )
            }
            Some((HeartbeatEnd::FolderGone {}, _)) => {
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
                    me.update(cx, |this, cx| this.end_heartbeat(&id, cx)).ok();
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

#[cfg(test)]
mod tests {
    use super::*;
    use chasm_model::{ToolOutcome, ToolResult};

    fn call(command: &str, out: &str) -> ItemBody {
        ItemBody::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".into(),
            input: serde_json::json!({ "command": command }),
            result: Some(ToolResult {
                outcome: ToolOutcome::Success,
                preview: out.into(),
                full: None,
                patch: Vec::new(),
                exit_code: None,
                images: Vec::new(),
            }),
            ended_ms: None,
            live_tail: None,
        }
    }

    #[test]
    fn the_output_of_an_add_names_the_wake_up_it_set() {
        let add = "chasm agent heartbeat add \"Check CI\" --in 20m";
        assert_eq!(
            wake_up_set(&call(add, "wake-up 3k9x2a: at 14:20\n")),
            Some("3k9x2a")
        );
        // A repeating heartbeat stays a tool call, as does any other
        // command, and one that failed.
        assert_eq!(
            wake_up_set(&call(add, "heartbeat 3k9x2a: every 10m, first at 14:30")),
            None
        );
        assert_eq!(
            wake_up_set(&call(
                "chasm agent heartbeat ls",
                "wake-up 3k9x2a: at 14:20"
            )),
            None
        );
        assert_eq!(wake_up_set(&call(add, "error: that time has passed")), None);
    }

    #[test]
    fn schedules_read_briefly() {
        let min = 60_000;
        assert_eq!(until(0, 0), "now");
        assert_eq!(until(20 * min, 0), "in 20m");
        assert_eq!(until(120 * min, 0), "in 2h");
        assert_eq!(until(684 * min, 0), "in 11h 24m");
        assert_eq!(until(1440 * min, 0), "in 1d");
        assert_eq!(until(1800 * min, 0), "in 1d 6h");
        assert_eq!(cadence(86_400_000), "Every day");
        assert_eq!(cadence(2 * 3_600_000), "Every 2 hours");
        assert_eq!(cadence(60_000), "Every minute");
        assert_eq!(cadence(10 * 60_000), "Every 10 min");
        assert_eq!(cadence(90_000), "Every 90 s");
        assert_eq!(runs(0, None), "0 runs");
        assert_eq!(runs(1, None), "1 run");
        assert_eq!(runs(3, Some(12)), "3 of 12 runs");
    }

    #[test]
    fn a_prompt_is_long_when_it_may_not_fit_two_lines() {
        assert!(!long("Check CI."));
        assert!(long("one\ntwo\nthree"));
        assert!(long(&"word ".repeat(30)));
    }

    #[test]
    fn a_wake_prompt_splits_into_its_head_body_and_foot() {
        assert_eq!(
            wake_parts("Wake-up you set at 14:00:\nLook at the deploy.\nThen report."),
            (
                "Wake-up you set at 14:00:",
                "Look at the deploy.\nThen report.",
                None
            )
        );
        let foot = "(Remove it with `chasm agent heartbeat rm ci` when it has served its purpose.)";
        let text =
            format!("Heartbeat \"ci\" (run 3, every 10m):\nCheck CI.\nIf green, stop.\n{foot}");
        assert_eq!(
            wake_parts(&text),
            (
                "Heartbeat \"ci\" (run 3, every 10m):",
                "Check CI.\nIf green, stop.",
                Some(foot)
            )
        );
    }
}
