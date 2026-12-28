//! The device's log around the moment looked at.

use chasm_device_protocol::journal::LogLevel;
use chasm_ui::tip::Beside as _;
use gpui::{AnyElement, ClickEvent, Context, Div, IntoElement as _, div, prelude::*, uniform_list};

use super::super::DevicePane;
use super::super::follow::shorter_links;
use super::super::view::fitted_words;
use super::pane::time_of_day;
use crate::style::{self, Typed as _};

/// The panel's height, in design pixels.
const HEIGHT: f32 = 168.;

impl DevicePane {
    pub(in crate::shell::device) fn log_panel(&self, cx: &Context<Self>) -> Option<Div> {
        let timeline = &self.timeline;
        if !timeline.logs_open || !timeline.is_open() {
            return None;
        }
        let count = timeline.logs.lines.len();
        let list = match count {
            0 => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(style::muted())
                .child("Nothing was logged around this time")
                .into_any_element(),
            _ => uniform_list(
                "device-log-lines",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|n| this.log_line(n, cx)).collect()
                }),
            )
            .track_scroll(&timeline.logs_scroll)
            .flex_1()
            .min_h_0()
            .into_any_element(),
        };
        Some(
            div()
                .debug_selector(|| "device-log-panel".into())
                .flex_none()
                .h(style::r(HEIGHT))
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(style::border())
                .bg(style::panel())
                .ty(style::ty::LABEL)
                .child(list)
                .child(
                    div()
                        .flex_none()
                        .px(style::space::S10)
                        .py(style::space::S4)
                        .border_t_1()
                        .border_color(style::border())
                        .ty(style::ty::CAPTION)
                        .text_color(style::muted())
                        .child(
                            "Passwords typed on the device are left out, but an app that logs \
                             one itself puts it here.",
                        ),
                ),
        )
    }

    fn log_line(&self, n: usize, cx: &Context<Self>) -> AnyElement {
        let timeline = &self.timeline;
        let Some(line) = timeline.logs.lines.get(n) else {
            return div().into_any_element();
        };
        let current = self.looking_back() && n == timeline.logs.current();
        let color = match (line.crash, line.level) {
            (true, _) | (_, LogLevel::Fault | LogLevel::Error) => style::fail(),
            (_, LogLevel::Debug) => style::faint(),
            _ => style::text2(),
        };
        let message = match line.crash {
            true => format!("{} crashed: {}", line.process, line.message),
            false => line
                .message
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        };
        let t = line.t;
        let shorter = shorter_links(&message);
        let full = message.clone();
        div()
            .id(("device-log-line", line.seq))
            .w_full()
            .px(style::space::S10)
            .flex()
            .gap(style::space::S8)
            .ty(style::ty::CAPTION.mono())
            .cursor_pointer()
            .hover(|row| row.bg(style::hover()))
            .when(current, |row| row.bg(style::sel()))
            .child(
                div()
                    .flex_none()
                    .text_color(style::faint())
                    .child(time_of_day(timeline.story.wall_ms(t), false)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(style::ty::CAPTION.line)
                    .child(fitted_words(
                        message.into(),
                        shorter,
                        style::ty::CAPTION.mono(),
                        color,
                    )),
            )
            .tooltip_beside(move |_, cx| crate::tooltip::text(full.clone(), cx))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.look_at(t, cx)))
            .into_any_element()
    }
}
