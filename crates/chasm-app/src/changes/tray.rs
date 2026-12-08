//! The tray under the diff: the comments waiting to be sent, who gets
//! them and the send button.

use super::*;

impl ChangesView {
    /// The comments, folded to one row: they are on their lines already.
    /// Open, it lists them, with those the diff doesn't show now; a
    /// comment being written whose lines are out of view is always
    /// listed, so it can't be lost.
    pub(super) fn tray(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.pending();
        // Not drawn under its lines, the comment being written is listed.
        let drawn = self.items.iter().any(|i| matches!(i, Item::Draft(_)));
        let draft_away = (self.drafting.as_ref())
            .filter(|_| !drawn)
            .map(|d| (d, self.away(&d.path, &d.anchor)));
        if pending.is_empty() && draft_away.is_none() && self.outcome.is_none() {
            return None;
        }
        let place = |path: &str, range: &str| format!("{}:{range}", basename(path));
        let row = |id: SharedString| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(style::space::S8)
                .h(style::height::H26)
                .ty(style::ty::LABEL)
        };
        let tag = |why: &'static str| {
            div()
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::wait())
                .child(why)
        };
        let goes = |text: String| {
            div()
                .flex_none()
                .max_w(relative(0.4))
                .overflow_hidden()
                .text_ellipsis()
                .ty(style::ty::CAPTION.mono())
                .text_color(style::accent())
                .cursor_pointer()
                .hover(|d| d.underline())
                .child(text)
        };
        let mut list = div()
            .id("changes-comments")
            .flex()
            .flex_col()
            .max_h(window.viewport_size().height / 3.)
            .overflow_y_scroll()
            .px(style::space::S12)
            .pt(style::space::S6)
            .pb(style::space::S4)
            .border_b_1()
            .border_color(style::border());
        if let Some((drafting, why)) = draft_away {
            let text = self.editor.read(cx).text();
            let text = match text.trim() {
                "" => "Unfinished comment".to_owned(),
                text => format!("Unfinished comment: {}", text.replace('\n', " ")),
            };
            let (path, anchor) = (drafting.path.clone(), drafting.anchor.clone());
            list = list.child(
                row("changes-unfinished".into())
                    .child(
                        div()
                            .id("changes-go-draft")
                            .child(goes(place(&drafting.path, &drafting.anchor.range)))
                            .tooltip_beside(|_, cx| crate::tabs::tip("Go to it", cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.go(path.clone(), anchor.clone(), cx)
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .italic()
                            .text_color(style::muted())
                            .child(text),
                    )
                    .children(why.map(tag))
                    .child(
                        div()
                            .id("changes-drop-draft")
                            .flex_none()
                            .cursor_pointer()
                            .tooltip_beside(|_, cx| crate::tabs::tip("Discard it", cx))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.cancel_comment(window, cx)),
                            )
                            .child(
                                crate::icons::icon(crate::icons::Icon::X, style::icon::I11)
                                    .text_color(style::faint()),
                            ),
                    ),
            );
        }
        if self.tray_open {
            for comment in pending {
                let (id, path, anchor) = (comment.id, comment.path.clone(), comment.anchor.clone());
                let title = comment.place();
                list = list.child(
                    row(format!("changes-listed-{id}").into())
                        .child(
                            div()
                                .id(("changes-go", id as usize))
                                .child(goes(place(&comment.path, &comment.anchor.range)))
                                .tooltip_beside(move |_, cx| crate::tabs::tip(title.clone(), cx))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.go(path.clone(), anchor.clone(), cx)
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(style::text())
                                .child(comment.text.replace('\n', " ")),
                        )
                        .children(self.away(&comment.path, &comment.anchor).map(tag))
                        .child(
                            div()
                                .id(("changes-unlist", id as usize))
                                .cursor_pointer()
                                .tooltip_beside(|_, cx| crate::tabs::tip("Remove", cx))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.remove_comment(id, cx)),
                                )
                                .child(
                                    crate::icons::icon(crate::icons::Icon::X, style::icon::I11)
                                        .text_color(style::faint()),
                                ),
                        ),
                );
            }
        }
        let n = pending.len();
        let away = (pending.iter())
            .filter(|c| self.away(&c.path, &c.anchor).is_some())
            .count();
        let open = self.tray_open;
        let toggle = (n > 0).then(|| {
            div()
                .id("changes-tray")
                .flex()
                .items_center()
                .gap(style::space::S6)
                .h(style::height::H26)
                .px(style::space::S6)
                .rounded(style::radius::R6)
                .ty(style::ty::LABEL)
                .text_color(style::text2())
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|d| d.bg(style::hover()).text_color(style::text()))
                .tooltip_beside(move |_, cx| {
                    crate::tabs::tip(
                        if open {
                            "Hide the comments"
                        } else {
                            "List the comments"
                        },
                        cx,
                    )
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.tray_open = !this.tray_open;
                    cx.notify();
                }))
                .child(
                    crate::icons::icon(
                        if open {
                            crate::icons::Icon::ChevronDown
                        } else {
                            crate::icons::Icon::ChevronUp
                        },
                        style::icon::I11,
                    )
                    .text_color(style::faint()),
                )
                .child(plural(n, "comment", "comments"))
                .when(away > 0 && !open, |d| {
                    d.child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::wait())
                            .child(format!("{away} out of view")),
                    )
                })
        });
        let outcome = self.outcome.as_ref().map(|(text, ok)| {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .ty(style::ty::LABEL)
                .text_color(if *ok { style::done() } else { style::fail() })
                .child(SharedString::from(text.clone()))
        });
        let send = (n > 0).then(|| {
            let sending = self.sending.is_some();
            let to = self.recipient.as_ref().map(|r| r.title.clone());
            let label = match (&to, sending) {
                (_, true) => "Sending…".to_owned(),
                (Some(to), false) => format!("Send to {}", short(to, 34)),
                (None, false) => "Send to agent".to_owned(),
            };
            let enabled = to.is_some() && !sending;
            let tip = match (&to, self.recipient.as_ref().is_some_and(|r| r.working)) {
                (None, _) => "No agent works in this worktree".to_owned(),
                (Some(to), busy) => format!(
                    "Send the {} to {to} as one prompt{}",
                    if n == 1 { "comment" } else { "comments" },
                    if busy {
                        ", queued until it finishes"
                    } else {
                        ""
                    }
                ),
            };
            crate::chat::ui::button(
                "changes-send",
                label,
                crate::chat::ui::Tone::Primary,
                enabled,
            )
            .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
            .when(enabled, |b| {
                b.on_click(cx.listener(|this, _, _, cx| this.send(cx)))
            })
        });
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(style::border())
                .when(self.tray_open && n > 0 || draft_away.is_some(), |d| {
                    d.child(list)
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::space::S8)
                        .h(style::r(42.))
                        .pl(style::space::S6)
                        .pr(style::space::S10)
                        .children(toggle)
                        .child(div().flex_1().min_w_0().flex().children(outcome))
                        .children(send),
                )
                .into_any_element(),
        )
    }
}
