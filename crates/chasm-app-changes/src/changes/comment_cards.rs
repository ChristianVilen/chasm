//! The cards of comments under the lines they cite, and the one being
//! written.

use super::*;
use crate::chat::ui::{Tone, button};

impl ChangesView {
    /// A saved comment under its last line: where it is, then its text,
    /// which a click edits. Side by side, it opens under its column.
    pub(super) fn card(&self, id: u64, cx: &mut Context<Self>) -> AnyElement {
        let Some(comment) = self.pending().iter().find(|c| c.id == id) else {
            return div().into_any_element();
        };
        let column = self.split_on.then(|| comment.anchor.column());
        let marked = self.marked == Some(Marked::Own(id));
        let card = bubble_part(true, true, marked)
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
                        self.keep_keys(div())
                            .id(("changes-drop", id as usize))
                            .text_color(style::faint())
                            .cursor_pointer()
                            .hover(|d| d.text_color(style::text()))
                            .tooltip_beside(|_, cx| crate::tooltip::text("Remove", cx))
                            // What goes isn't made the one the keys act on.
                            .on_mouse_down(gpui::MouseButton::Left, cx.listener(Self::press_apart))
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
        let card = self.with_own_menu(edged(card, style::accent(), true, true), comment, cx);
        beside(column, card, cx)
    }

    /// The comment being written, in `column` if side by side: under its last
    /// line, or over the list.
    pub(super) fn draft_card(&self, column: Option<Side>, cx: &mut Context<Self>) -> AnyElement {
        let Some(drafting) = &self.drafting else {
            return div().into_any_element();
        };
        let editing = drafting.edit.is_some();
        let send = chasm_editor::by_platform!("⌘↵", "Ctrl+↵");
        let hint = if editing {
            format!("↵ save · {send} send · ⇧↵ new line · esc cancel")
        } else {
            format!("↵ add · {send} send · ⇧↵ new line · esc drop")
        };
        let card = bubble()
            .key_context(COMMENT_CONTEXT)
            .on_action(cx.listener(|this, _: &AddComment, window, cx| this.add_comment(window, cx)))
            .on_action(
                cx.listener(|this, _: &SendComment, window, cx| this.send_comment(window, cx)),
            )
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
                // Too narrow for both, the buttons go under the hint.
                div()
                    .mt(style::space::S6)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(style::space::S8)
                    .ty(style::ty::MICRO)
                    .text_color(style::faint())
                    .child(
                        div()
                            .flex_grow(1.)
                            .max_w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(hint),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .ml_auto()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(style::space::S8)
                            .child(
                                button("changes-cancel", "Cancel", Tone::Secondary, true).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.cancel_comment(window, cx)
                                    }),
                                ),
                            )
                            .child(self.send_comment_button(cx))
                            .child(
                                button(
                                    "changes-add",
                                    if editing { "Save" } else { "Add comment" },
                                    Tone::Primary,
                                    true,
                                )
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.add_comment(window, cx)),
                                ),
                            ),
                    ),
            );
        let card = edged(card, style::accent(), true, true);
        if self.nudged == 0 {
            return beside(column, card, cx);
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
        beside(column, card, cx)
    }

    /// The button that sends the comment being written by itself, and
    /// says why it can't.
    fn send_comment_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let sending = self.sending.is_some();
        let goes = self.goes();
        let enabled = goes.is_some() && !sending && self.draft_has_text(cx);
        let tip = match &goes {
            None => "No agent works in this worktree".to_owned(),
            Some(_) if sending => "Other comments are still on their way".to_owned(),
            Some(goes) => goes.tip("only this comment"),
        };
        button("changes-send-one", "Send", Tone::Secondary, enabled)
            .debug_selector(|| "changes-send-one".to_owned())
            .when(!enabled, |b| b.text_color(style::faint()))
            .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
            .when(enabled, |b| {
                b.on_click(cx.listener(|this, _, window, cx| this.send_comment(window, cx)))
            })
    }
}
