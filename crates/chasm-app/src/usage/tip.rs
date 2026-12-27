//! The usage page's tooltips.

use chasm_ui::float::Floats as _;
use gpui::{AnyView, App, Context, FontWeight, Rgba, SharedString, Window, div, prelude::*};

use crate::style;
use crate::style::Typed as _;

/// A figure and what it is of, with its colour in the chart if it has one.
#[derive(Clone)]
pub(super) struct Figure {
    pub color: Option<Rgba>,
    pub label: SharedString,
    pub value: SharedString,
}

pub(super) fn figure(label: impl Into<SharedString>, value: impl Into<SharedString>) -> Figure {
    Figure {
        color: None,
        label: label.into(),
        value: value.into(),
    }
}

/// Figures that belong together, under a line that says what they are.
#[derive(Clone, Default)]
pub(super) struct Section {
    pub heading: Option<SharedString>,
    pub figures: Vec<Figure>,
}

#[derive(Clone, Default)]
pub(super) struct UsageTip {
    pub title: SharedString,
    pub place: Option<SharedString>,
    pub sections: Vec<Section>,
    pub foot: Option<SharedString>,
}

impl UsageTip {
    pub fn view(&self, cx: &mut App) -> AnyView {
        let tip = self.clone();
        cx.new(|_| tip).into()
    }
}

impl Render for UsageTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let line = |f: &Figure| {
            div()
                .flex()
                .items_center()
                .gap(style::space::S7)
                .children(f.color.map(|color| {
                    div()
                        .flex_none()
                        .w(style::r(10.))
                        .h(style::r(3.))
                        .rounded(style::radius::R1_5)
                        .bg(color)
                }))
                .child(div().flex_1().min_w_0().truncate().child(f.label.clone()))
                .child(
                    div()
                        .flex_none()
                        .text_color(style::text())
                        .font_weight(FontWeight::MEDIUM)
                        .child(f.value.clone()),
                )
        };
        div()
            .w(style::r(250.))
            .flex()
            .flex_col()
            .gap(style::space::S7)
            .px(style::space::S12)
            .py(style::space::S10)
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::edge())
            .bg(style::panel2())
            .shadow(vec![chasm_ui::shadow(style::shadow().into(), 12., 32., 0.)])
            .floats()
            .ty(style::ty::LABEL)
            .text_color(style::muted())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_color(style::strong())
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_clamp(2)
                            .child(self.title.clone()),
                    )
                    .children(self.place.clone().map(|place| {
                        div()
                            .truncate()
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(place)
                    })),
            )
            .children(self.sections.iter().enumerate().map(|(at, section)| {
                div()
                    .flex()
                    .flex_col()
                    .when(at > 0 || section.heading.is_some(), |d| {
                        d.pt(style::space::S7)
                            .border_t_1()
                            .border_color(style::border())
                    })
                    .children(section.heading.clone())
                    .children(section.figures.iter().map(line))
            }))
            .children(self.foot.clone().map(|foot| {
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(foot)
            }))
    }
}
