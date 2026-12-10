//! The cards of comments under the lines they cite, and the one being
//! written.

use super::*;

impl ChangesView {
    /// A saved comment under its last line: where it is, then its text,
    /// which a click edits. Side by side, it opens under its column.
    pub(super) fn card(&self, id: u64, cx: &mut Context<Self>) -> AnyElement {
        let Some(comment) = self.pending().iter().find(|c| c.id == id) else {
            return div().into_any_element();
        };
        let right = self.split_on && comment.anchor.side == Some(Side::New);
        let card = bubble()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S6)
                    .mb(style::space::S4)
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::accent())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis_start()
                            .child(comment.place()),
                    )
                    .child(
                        div()
                            .id(("changes-drop", id as usize))
                            .text_color(style::faint())
                            .cursor_pointer()
                            .hover(|d| d.text_color(style::text()))
                            .tooltip_beside(|_, cx| crate::tooltip::text("Remove", cx))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.remove_comment(id, cx)),
                            )
                            .child(
                                crate::icons::icon(crate::icons::Icon::X, style::icon::I11)
                                    .text_color(style::faint()),
                            ),
                    ),
            )
            .child(
                div()
                    .id(("changes-edit", id as usize))
                    .mx(-style::space::S4)
                    .px(style::space::S4)
                    .rounded(style::radius::R4)
                    .cursor_text()
                    .hover(|d| d.bg(style::hover()))
                    .text_color(style::text2())
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.edit_comment(id, window, cx)),
                    )
                    .child(SharedString::from(comment.text.clone())),
            );
        beside(right, card)
    }

    /// The comment being written, under its last line.
    pub(super) fn draft_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(drafting) = &self.drafting else {
            return div().into_any_element();
        };
        let editing = drafting.edit.is_some();
        let right = self.split_on && drafting.anchor.side == Some(Side::New);
        let card = bubble()
            .key_context(COMMENT_CONTEXT)
            .on_action(cx.listener(|this, _: &AddComment, window, cx| this.add_comment(window, cx)))
            .on_action(
                cx.listener(|this, _: &CancelComment, window, cx| this.cancel_comment(window, cx)),
            )
            .child(
                div()
                    .mb(style::space::S4)
                    .ty(style::ty::CAPTION.mono())
                    .text_color(style::accent())
                    .overflow_hidden()
                    .text_ellipsis_start()
                    .child(format!("{}:{}", drafting.path, drafting.anchor.range)),
            )
            .child(
                div()
                    .rounded(style::radius::R5)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::bg())
                    .child(self.editor.clone()),
            )
            .child(
                div()
                    .mt(style::space::S6)
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .ty(style::ty::MICRO)
                    .text_color(style::faint())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(if editing {
                                "↵ save · ⇧↵ new line · esc cancel"
                            } else {
                                "↵ add · ⇧↵ new line · esc drop"
                            }),
                    )
                    .child(
                        crate::chat::ui::button(
                            "changes-cancel",
                            "Cancel",
                            crate::chat::ui::Tone::Secondary,
                            true,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.cancel_comment(window, cx)),
                        ),
                    )
                    .child(
                        crate::chat::ui::button(
                            "changes-add",
                            if editing { "Save" } else { "Add comment" },
                            crate::chat::ui::Tone::Primary,
                            true,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.add_comment(window, cx))),
                    ),
            );
        if self.nudged == 0 {
            return beside(right, card);
        }
        let card = gpui::AnimationExt::with_animation(
            card,
            ("changes-nudge", self.nudged),
            gpui::Animation::new(std::time::Duration::from_millis(450)),
            |card, t| {
                let shake = (t * std::f32::consts::PI * 6.).sin() * 5. * (1. - t);
                card.relative().left(px(shake))
            },
        );
        beside(right, card)
    }
}
