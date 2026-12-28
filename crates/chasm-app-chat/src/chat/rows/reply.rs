use super::*;

/// What follows the last part of a reply the row carries only the start of:
/// that, and a button to read the rest.
pub(in crate::chat::rows) fn cut_note(
    item: &chasm_model::ItemId,
    total: u64,
    loading: bool,
    failed: bool,
    me: &WeakEntity<ChatView>,
) -> Div {
    let ask = |label: &'static str| {
        let (id, me) = (item.clone(), me.clone());
        div()
            .id("load-text")
            .debug_selector(|| "load-text".to_owned())
            .px(style::r(7.))
            .rounded(style::radius::R5)
            .text_color(style::muted())
            .cursor_pointer()
            .tinted_to(style::text())
            .on_click(move |_, _, cx| {
                let id = id.clone();
                me.update(cx, |this, cx| {
                    this.load_output(id, crate::chat::output::whole_text(total), cx)
                })
                .ok();
            })
            .child(label)
    };
    let note = div()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .py(style::space::S5)
        .ty(style::ty::CAPTION)
        .text_color(style::faint());
    match (loading, failed) {
        (true, _) => note.child("Loading the rest of the reply…"),
        (_, true) => note
            .child("Couldn't load the rest of the reply")
            .child(ask("Try again")),
        _ => note
            .child("Later text not shown")
            .child(ask("Show the rest")),
    }
}

impl ChatView {
    /// Part `n` of reply `item`'s `text`, as row `ix`; the last has the
    /// caret, or the note on a reply cut off, under it, or, if the reply
    /// `ends_turn`, its actions, then how long the turn `worked`, if given.
    /// Where the row carries only the
    /// start of the reply, `total` bytes long whole, the last part is
    /// followed by a button that reads the rest, and once read all of it
    /// is drawn.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::chat::rows) fn text_part(
        &mut self,
        item: &Item,
        text: &str,
        total: Option<u64>,
        n: usize,
        ends_turn: bool,
        worked: Option<i64>,
        ix: usize,
        me: &WeakEntity<ChatView>,
        cx: &App,
    ) -> AnyElement {
        let (text, cut) = self.outputs.reply_text(&item.id, text, total);
        // As much of it as is let out yet.
        let shown = self.reveals.shown(&item.id, text, item.status);
        let (text, status) = (shown.text, shown.status);
        let streaming = status == ItemStatus::Streaming;
        // Parsed as the rows were projected, unless dropped since.
        let parsed = (self.markdown.peek(&item.id))
            .unwrap_or_else(|| self.markdown.get(&item.id, text, streaming));
        let parts = &parsed.parts;
        let last = n + 1 >= parts.len();
        let fade = (streaming && !cx.reduce_motion())
            .then(|| self.reveals.fade(&item.id, text, self.frame_at))
            .flatten()
            .and_then(|alphas| {
                // The characters of the parts after this one, as far back
                // as the fade reaches.
                let mut after = 0;
                for part in parts.iter().skip(n + 1).rev() {
                    if after >= alphas.len() {
                        break;
                    }
                    after += (chasm_markup_view::part_texts(parsed.block(part), part.part).iter())
                        .map(|t| t.chars().count())
                        .sum::<usize>();
                }
                Fade { alphas, after: 0 }.before(after)
            });
        #[cfg(any(test, feature = "test-support"))]
        if last && streaming {
            self.last_fade = fade
                .as_ref()
                .map(|fade| (fade.alphas[0], self.reveals.caret()));
        }
        let mut body = div().flex().flex_col().w_full();
        // While it streams, the caret follows the last part's last word.
        let mut caret_inline = false;
        if let Some(part) = parts.get(n) {
            caret_inline = streaming
                && last
                && self.reveals.caret()
                && !self.as_of.lost()
                && chasm_markup_view::ends_in_text(parsed.block(part), part.part);
            // The tail may still change, so it isn't highlighted yet.
            let style = if part.tail {
                &self.markup_plain
            } else {
                &self.markup
            };
            body = body.child(chasm_markup_view::render_part(
                parsed.block(part),
                if !self.agent_pane_drawing() && self.away.row == Some(ix) {
                    None
                } else {
                    parsed.prev(part)
                },
                part.part,
                style,
                body_id("md", &item.id, n),
                Some(self.select_body(ix, 0)),
                caret_inline.then(|| ui::inline_caret(self.zoom)),
                fade,
            ));
        }
        if last {
            body = text_end(
                body,
                status,
                !caret_inline && self.reveals.caret() && !self.as_of.lost(),
            );
            if let Some((total, loading, failed)) = cut {
                body = body.child(cut_note(&item.id, total, loading, failed, me));
            }
            let latest = self.latest_reply.as_ref() == Some(&item.id);
            // Without turns to tell which reply ends one, the latest does.
            let ends_turn = ends_turn || (latest && item.turn.is_none());
            if ends_turn && status == ItemStatus::Complete && has_actions(item) {
                // Every turn's reply keeps its actions' room, shown or
                // not, and in a chat that doesn't take input, so no reply
                // changes height once its turn is over. The latest shows
                // them; an earlier one, under the pointer.
                let active = self.mode == crate::chat::Mode::Active;
                let shown = active && (latest || self.actions_shown(&item.id));
                // Finding when it used the device goes through its turn.
                let after = worked.map(|ms| ended_text(Outcome::Completed, Some(ms)));
                let actions = shown
                    .then(|| self.device_moment(item, cx))
                    .and_then(|at| self.reply_actions(item, total, after, at, !latest, me))
                    .unwrap_or_else(|| div().h(style::r(REPLY_ACTIONS_H)));
                body = body.child(actions.mt(style::space::S4).ml(style::r(-4.)));
                if active {
                    return div()
                        .id("reply")
                        .when(latest, |d| d.debug_selector(|| "latest-reply".to_owned()))
                        .on_hover(self.reply_hover(item, me))
                        .child(body)
                        .into_any_element();
                }
            }
        }
        body.into_any_element()
    }

    /// The status row, `row`, below everything else: what the running
    /// turn is doing; once it is over, what the reply that ends it offers,
    /// then how it ended, unless its fold says so. It keeps one height
    /// from a prompt's send to the next, so a turn's end moves nothing.
    pub(in crate::chat::rows) fn foot(
        &self,
        row: &Row,
        status: Status,
        me: &WeakEntity<ChatView>,
        cx: &gpui::App,
    ) -> AnyElement {
        let (outcome, ms) = match status {
            Status::Working { since_ms, prior_ms } => {
                return working_line(self.as_of, since_ms, prior_ms).into_any_element();
            }
            Status::Waiting => return status_row().child("Waiting for you").into_any_element(),
            Status::Ended { outcome, ms, .. } => (outcome, ms),
        };
        let ended = match outcome {
            Outcome::Completed => row.worked.map(|ms| ended_text(outcome, Some(ms))),
            _ => Some(ended_text(outcome, ms)),
        };
        // In a chat that doesn't take input, the reply offers nothing.
        let active = self.mode == crate::chat::Mode::Active;
        let hub = self.hub.read(cx);
        let actions = (row.members.first())
            .filter(|_| active)
            .and_then(|id| self.view(hub, &ScopeId::Main {})?.get(id))
            .and_then(|reply| {
                let moment = self.device_moment(&reply.item, cx);
                self.reply_actions(
                    &reply.item,
                    reply.text_total,
                    ended.clone(),
                    moment,
                    true,
                    me,
                )
            });
        match actions {
            Some(actions) => status_row()
                .pl_0()
                .child(actions.ml(style::r(-4.)))
                .into_any_element(),
            None => status_row()
                .text_color(style::faint())
                .children(ended)
                .into_any_element(),
        }
    }

    /// Whether an earlier reply's actions show: while the pointer is on
    /// the reply, while the session forks from it, or while its Copy says
    /// it copied.
    pub(in crate::chat::rows) fn actions_shown(&self, id: &chasm_model::ItemId) -> bool {
        [&self.reply_hovered, &self.forking]
            .iter()
            .any(|h| h.as_ref() == Some(id))
            || self.copying(&CopyOf::Reply(id.clone())).is_some()
    }

    /// Notes the pointer entering or leaving reply `item`.
    pub(in crate::chat::rows) fn reply_hover(
        &self,
        item: &Item,
        me: &WeakEntity<ChatView>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        let (me, id) = (me.clone(), item.id.clone());
        move |hovered: &bool, _: &mut Window, cx: &mut App| {
            me.update(cx, |this, cx| {
                let slot = &mut this.reply_hovered;
                if *hovered {
                    *slot = Some(id.clone());
                } else if slot.as_ref() == Some(&id) {
                    *slot = None;
                } else {
                    return;
                }
                cx.notify();
            })
            .ok();
        }
    }

    /// The Copy action `id` of a Markdown `source`, `label` in its tooltip.
    /// Where `source` is only the start of an item's text, `total` bytes
    /// long whole, `of` is that item's output, and copying reads the whole
    /// first.
    pub(in crate::chat) fn copy_action(
        &self,
        id: &'static str,
        label: &'static str,
        of: CopyOf,
        total: Option<u64>,
        source: String,
        me: &WeakEntity<ChatView>,
    ) -> Stateful<Div> {
        let (copied, since) = self.copy_glyph(&of);
        let me = me.clone();
        copy_action_button(id, copied, since)
            .debug_selector(move || id.to_owned())
            .tooltip_beside(move |_, cx| {
                crate::tooltip::text(if copied { "Copied" } else { label }, cx)
            })
            .on_click(move |_, _, cx| {
                let (of, source) = (of.clone(), source.clone());
                me.update(cx, |this, cx| match (&of, total) {
                    (CopyOf::Output(id), Some(total)) => {
                        let whole = crate::chat::output::whole_text(total);
                        this.copy_output(id.clone(), Some(whole), &source, cx)
                    }
                    _ => this.copied(of, source, cx),
                })
                .ok();
            })
    }

    /// What can be done with a complete reply, in a row
    /// [`REPLY_ACTIONS_H`] high, scaled with the text: copy its Markdown
    /// source, fork the session from it in the main conversation where the
    /// agent can continue from there, and quote it in the draft; then when
    /// it came, and `after` it, if given. A turn that used the worktree's
    /// device last at `on_device` can be seen there.
    pub(in crate::chat::rows) fn reply_actions(
        &self,
        item: &Item,
        total: Option<u64>,
        after: Option<String>,
        on_device: Option<u64>,
        fade: bool,
        me: &WeakEntity<ChatView>,
    ) -> Option<Div> {
        let ItemBody::AssistantText { text, resume_at } = &item.body else {
            return None;
        };
        if !has_actions(item) {
            return None;
        }
        // Where the row has only the start of the reply, copying reads the
        // whole first.
        let of = match total {
            Some(_) => CopyOf::Output(item.id.clone()),
            None => CopyOf::Reply(item.id.clone()),
        };
        let copy = self.copy_action("copy-reply", "Copy reply", of, total, text.clone(), me);
        let fork = (resume_at.is_some() && item.scope == (ScopeId::Main {})).then(|| {
            let (id, me) = (item.id.clone(), me.clone());
            action_button("fork", Icon::Fork, false)
                .tooltip_beside(|_, cx| {
                    crate::tooltip::text(
                        "Fork from here: start a new session with the conversation up to here",
                        cx,
                    )
                })
                .on_click(move |_, _, cx| {
                    me.update(cx, |_, cx| {
                        cx.emit(crate::chat::ForkRequested { at: id.clone() })
                    })
                    .ok();
                })
        });
        let (quoted, quoter) = (text.clone(), me.clone());
        let quote = action_button("quote-reply", Icon::Quote, false)
            .tooltip_beside(|_, cx| crate::tooltip::text("Quote in reply", cx))
            .on_click(move |_, window, cx| {
                quoter
                    .update(cx, |this, cx| {
                        let quote = markup::quote::blockquote(quoted.trim());
                        this.append_quote(&quote, window, cx)
                    })
                    .ok();
            });
        let device = on_device.map(|at| {
            let me = me.clone();
            action_button("reply-on-device", Icon::Device, false)
                .debug_selector(|| "reply-on-device".to_owned())
                .tooltip_beside(|_, cx| {
                    crate::tooltip::text("Show the device as this turn left it", cx)
                })
                .on_click(move |_, _, cx| {
                    me.update(cx, |_, cx| cx.emit(crate::chat::ShowOnDevice(at)))
                        .ok();
                })
        });
        let row = div()
            .flex()
            .items_center()
            .gap(style::r(2.))
            .child(copy)
            .children(fork)
            .child(quote)
            .children(device)
            .child(action_time(item.at_ms))
            .children(after.map(|after| {
                // The row's gap and this make the dot's space before it.
                dotted(after, style::faint())
                    .flex_none()
                    .ml(style::r(2.))
                    .ty(style::ty::CAPTION)
            }));
        // The latest reply's actions are already visible in the status
        // row when a send moves them onto the reply.
        Some(row.when(fade, |row| {
            let shown = SharedString::from(format!("reply-actions-{:?}", item.id));
            Hover::appearing(row.child(Hover::appearance(shown.clone())), &shown)
        }))
    }
}

/// Whether a reply has actions: it is whole and says something.
fn has_actions(item: &Item) -> bool {
    let ItemBody::AssistantText { text, .. } = &item.body else {
        return false;
    };
    item.status == ItemStatus::Complete && !text.trim().is_empty()
}

/// An icon button among a reply's or a prompt's actions, its tooltip
/// saying what it does; `done` once it did it, as a Copy that copied.
pub(in crate::chat::rows) fn action_button(
    id: &'static str,
    glyph: Icon,
    done: bool,
) -> Stateful<Div> {
    let color = if done { style::run() } else { style::faint() };
    action_frame(
        id,
        icon(glyph, style::icon::I12)
            .text_color(color)
            .when(!done, |i| {
                i.group_hover(id, |s| s.text_color(style::text()))
            })
            .into_any_element(),
    )
}

/// A Copy action button `id`, whose Copy glyph crossfades into a check in
/// the done colour while it `copied`, `since` that last changed.
pub(in crate::chat::rows) fn copy_action_button(
    id: &'static str,
    copied: bool,
    since: Option<std::time::Instant>,
) -> Stateful<Div> {
    let idle = icon(Icon::Copy, style::icon::I12)
        .text_color(style::faint())
        .group_hover(id, |s| s.text_color(style::text()));
    let done = icon(Icon::Check, style::icon::I12).text_color(style::run());
    action_frame(
        id,
        chasm_ui::fade::crossfade(id, style::icon::I12, idle, done, copied, since),
    )
}

/// The square button `id` around `glyph`.
pub(in crate::chat::rows) fn action_frame(id: &'static str, glyph: AnyElement) -> Stateful<Div> {
    div()
        .id(id)
        .group(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .size(style::r(REPLY_ACTIONS_H))
        .rounded(style::radius::R5)
        .cursor_pointer()
        .tinted()
        .child(glyph)
}

/// When a reply or a prompt came, as the local time of day, after its
/// actions.
pub(in crate::chat::rows) fn action_time(at_ms: i64) -> Div {
    div()
        .flex_none()
        .pl(style::space::S4)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .child(crate::chat::wakeups::clock(at_ms, crate::times::now_ms()))
}
