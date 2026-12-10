//! Heartbeats in the chat: the header's marks and their popover (`.hbm`,
//! `.hbpop`), the row where the agent set a wake-up (`.wakeset`), and how
//! a prompt a heartbeat sent reads.

use chrono::{Local, TimeZone};
use chasm_model::{
    ChasmSource, ItemBody, LiveState, PromptSource, ScopeId, ToolKind, ToolOutcome, TurnState,
};
use chasm_protocol::{Action, Heartbeat, HeartbeatCadence, HeartbeatEnd, WakeState};
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, Context, Div, ElementId, SharedString, WeakEntity, anchored, deferred, div,
    prelude::*, px,
};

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

/// How far off `ms` is, when it is within a day: "in 20 min", "in 2 h 5 min".
pub(crate) fn until(ms: i64, now: i64) -> Option<String> {
    let minutes = (ms - now + 30_000).div_euclid(60_000);
    match minutes {
        ..=0 => Some("now".into()),
        1..60 => Some(format!("in {minutes} min")),
        60..1440 => Some(match minutes % 60 {
            0 => format!("in {} h", minutes / 60),
            rest => format!("in {} h {rest} min", minutes / 60),
        }),
        _ => None,
    }
}

/// Where a wake that has fallen due waits: what it is waiting for.
fn waits_for(live: &LiveState, now: i64) -> &'static str {
    if (live.rate_limit_rejection.as_ref())
        .and_then(|e| e.resets_at_ms)
        .is_some_and(|reset| reset > now)
    {
        "waits for the rate limit to end"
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

fn button(id: impl Into<ElementId>, label: &'static str) -> gpui::Stateful<Div> {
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
        .child(label)
}

fn prompt(text: &str) -> Div {
    let shown: Vec<&str> = text.lines().take(PROMPT_LINES + 1).collect();
    let cut = shown.len() > PROMPT_LINES;
    let mut text = shown[..shown.len().min(PROMPT_LINES)].join("\n");
    if cut {
        text.push('…');
    }
    div()
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .overflow_hidden()
        .max_h(style::r(34.))
        .child(SharedString::from(text))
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
            marks.push(
                mark(
                    format!("header-heartbeats-{}", self.session),
                    Icon::Loop,
                    repeats.len().to_string(),
                    "Heartbeats wake this agent on a schedule".into(),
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
        let heading = |text: &'static str| {
            div()
                .px(style::r(8.))
                .pt(style::r(6.))
                .pb(style::r(2.))
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(text.to_uppercase())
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
        let mut rows: Vec<AnyElement> = Vec::new();
        let rule = || {
            div()
                .h(style::border::HAIRLINE)
                .my(style::r(4.))
                .bg(style::border())
        };
        let row = |top: Div, rest: Vec<Div>| {
            div()
                .flex()
                .flex_col()
                .gap(style::r(3.))
                .px(style::r(8.))
                .py(style::r(4.))
                .child(top)
                .children(rest)
        };
        let top = |lead: Div, button: gpui::Stateful<Div>| {
            div()
                .flex()
                .items_center()
                .gap(style::space::S8)
                .child(lead)
                .child(div().flex_1())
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
                    .items_baseline()
                    .gap(style::space::S8)
                    .child(
                        div()
                            .ty(style::ty::UI)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(style::strong())
                            .child(clock(at, now)),
                    )
                    .children((!due).then(|| until(at, now)).flatten().map(|left| {
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::text2())
                            .child(left)
                    }));
                let mut rest = vec![prompt(&beat.prompt)];
                if due {
                    let why = waits_for(live_state, now);
                    rest.push(note(format!("Due: {why}"), style::wait(), true));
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
                let every = match beat.cadence {
                    HeartbeatCadence::Every { every_ms } => {
                        format!("Every {}", chasm_protocol::every_text(every_ms))
                    }
                    HeartbeatCadence::At { .. } => String::new(),
                };
                let mut facts = vec![format!(
                    "{every} · next {}",
                    beat.next_ms.map_or_else(String::new, |at| {
                        match until(at, now) {
                            Some(left) => format!("{} ({left})", clock(at, now)),
                            None => clock(at, now),
                        }
                    })
                )];
                facts.push(match (beat.runs, beat.max_runs) {
                    (1, None) => "1 run".into(),
                    (n, None) => format!("{n} runs"),
                    (1, Some(max)) => format!("1 run of at most {max}"),
                    (n, Some(max)) => format!("{n} runs of at most {max}"),
                });
                if let Some(at) = beat.expires_ms {
                    facts.push(format!("until {}", clock(at, now)));
                }
                let name = beat.name.clone().unwrap_or_else(|| beat.id.clone());
                let lead = div()
                    .ty(style::ty::LABEL.mono())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(style::strong())
                    .child(SharedString::from(name));
                let mut rest = vec![
                    div()
                        .ty(style::ty::CAPTION)
                        .text_color(style::text2())
                        .child(SharedString::from(facts.join(" · "))),
                    prompt(&beat.prompt),
                ];
                if beat.pending_ms.is_some() {
                    let why = waits_for(live_state, now);
                    rest.push(note(format!("Pending: {why}"), style::wait(), true));
                } else if let Some(at) = beat.last_coalesced_ms {
                    rest.push(note(
                        format!(
                            "Last coalesced at {}: a wake was already waiting",
                            clock(at, now)
                        ),
                        style::muted(),
                        false,
                    ));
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
        let panel = chasm_ui::menu::panel(&chasm_ui::theme::Palette::dark())
            .id(SharedString::from(format!(
                "heartbeat-popover-{}",
                self.session
            )))
            .w(style::r(352.))
            // A long list scrolls, its last Stop within reach, and the
            // popover stays in the window.
            .max_h(
                style::r(360.)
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
            deferred(
                anchored()
                    // Offset rather than spaced, so the box kept in the
                    // window is the popover alone.
                    .offset(gpui::point(
                        px(0.),
                        style::r(4.).to_pixels(chasm_ui::theme::rem(cx)),
                    ))
                    .snap_to_window_with_margin(chasm_ui::menu::WINDOW_MARGIN)
                    .child(panel),
            )
            .with_priority(1)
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
        let HeartbeatCadence::At { at_ms } = beat.cadence else {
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
            Some((HeartbeatEnd::Settled {}, at)) => {
                format!(
                    "Never woke the agent: it was archived at {}",
                    clock(at, now)
                )
            }
            Some((_, at)) => format!("Ended at {}", clock(at, now)),
            None => {
                let at = beat.next_ms.unwrap_or(at_ms);
                match until(at, now) {
                    // Due, and held back until the session can take it.
                    _ if beat.pending_ms.is_some() => format!(
                        "Due at {} · waiting for the current turn",
                        clock(beat.pending_ms.unwrap_or(at), now)
                    ),
                    Some(left) if beat.pending_ms.is_none() => {
                        format!("Wakes the agent at {} · {left}", clock(at, now))
                    }
                    _ => format!("Wakes the agent at {}", clock(at, now)),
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
            wake_up_set(&call("chasm agent heartbeat ls", "wake-up 3k9x2a: at 14:20")),
            None
        );
        assert_eq!(wake_up_set(&call(add, "error: that time has passed")), None);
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

    #[test]
    fn a_time_off_is_said_in_minutes_then_hours() {
        let now = 1_000_000_000;
        let at = |m: i64| now + m * 60_000;
        assert_eq!(until(at(0), now).as_deref(), Some("now"));
        assert_eq!(until(at(20), now).as_deref(), Some("in 20 min"));
        assert_eq!(until(at(120), now).as_deref(), Some("in 2 h"));
        assert_eq!(until(at(125), now).as_deref(), Some("in 2 h 5 min"));
        assert_eq!(until(at(3000), now), None);
    }
}
