//! Rewinding in place: while the rewind dock ([`super::rewind`]) stands in
//! the composer's place, the transcript shows what the dock's choice does
//! to it. A line marks where the conversation would end, above the chosen
//! prompt, which keeps its ink as what returns to the composer; the rows
//! after it are dimmed as what goes. The transcript scrolls to the line as
//! the choice moves and returns to where it was when the choice is now or
//! the dock closes with nothing rewound. Until then it only scrolls: its
//! rows take no click but a prompt's, which chooses it.

use crate::chat::viewer::ImageHost as _;
use std::collections::{HashMap, HashSet};

use chasm_model::{ItemId, ScopeId};
use gpui::{
    AnyElement, Context, Entity, FocusHandle, Focusable as _, FollowMode, ListOffset, Subscription,
    Window, div, prelude::*, px,
};

use super::model::{self, RowKey};
use super::rewind::{Rewind, RewindEvent};
use super::rows::{centered, column, row_gap};
use super::{ChatView, Mode};
use crate::style;
use crate::style::Typed as _;

/// How much of what stays shows above the line, in px: the end of the
/// reply the conversation would end with.
const KEPT_IN_VIEW: f32 = 112.;

/// The ink left to the rows that go.
const GOING: f32 = 0.3;

/// The dock open in a chat, and what it does to the transcript.
pub(super) struct Rewinding {
    view: Entity<Rewind>,
    /// Where the transcript was when the dock opened, and whether it
    /// followed its end.
    back: (ListOffset, bool),
    /// What had focus when the dock opened.
    restore: Option<FocusHandle>,
    /// The rows of the dock's prompts, as of this frame.
    prompts: HashMap<usize, ItemId>,
    /// The chosen prompt's row, as of this frame.
    cut: Option<usize>,
    /// How many times the choice moved: a scroll waiting for a frame goes
    /// ahead only if it didn't move again.
    moves: usize,
    _subscription: Subscription,
}

impl ChatView {
    /// Opens the rewind dock in the composer's place, at the prompt `to`
    /// or at now; open already, it moves to `to`. Nothing opens while the
    /// session can't be rewound.
    pub fn open_rewind(&mut self, to: Option<ItemId>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &self.rewinding {
            let view = open.view.clone();
            window.focus(&view.focus_handle(cx), cx);
            if let Some(to) = to {
                view.update(cx, |view, cx| view.pick(&to, cx));
            }
            return;
        }
        let Ok(prompts) = self.rewind_prompts(cx) else {
            return;
        };
        self.esc.reset();
        // Nothing of the chat's stays open over or beside the choice.
        self.dismiss_viewer(window, cx);
        self.dismiss_output(window, cx);
        self.dismiss_pasted(window, cx);
        self.close_find(&super::find::CloseFind, window, cx);
        self.quote.close();
        let restore = window.focused(cx);
        let back = (
            self.list.logical_scroll_top(),
            self.list.is_following_tail(),
        );
        let (session, agent) = (self.session, self.harness().display_name());
        let view = cx.new(|cx| Rewind::new(session, agent, prompts, to.as_ref(), window, cx));
        let subscription = cx.subscribe_in(&view, window, Self::rewind_event);
        self.rewinding = Some(Rewinding {
            view,
            back,
            restore,
            prompts: HashMap::new(),
            cut: None,
            moves: 0,
            _subscription: subscription,
        });
        self.follow_cut(window, cx);
        cx.notify();
    }

    /// Whether the rewind dock is open.
    pub fn rewinding(&self) -> bool {
        self.rewinding.is_some()
    }

    /// The open dock.
    #[cfg(test)]
    pub(crate) fn rewind_view(&self) -> Option<&Entity<Rewind>> {
        self.rewinding.as_ref().map(|r| &r.view)
    }

    /// The open dock's focus.
    pub(super) fn rewind_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        (self.rewinding.as_ref()).map(|r| r.view.focus_handle(cx))
    }

    fn rewind_event(
        &mut self,
        _: &Entity<Rewind>,
        event: &RewindEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            RewindEvent::Moved => self.follow_cut(window, cx),
            RewindEvent::Dismissed => self.close_rewind(false, window, cx),
            RewindEvent::Rewound => self.close_rewind(true, window, cx),
        }
    }

    /// Closes the dock. With nothing `rewound`, the transcript and focus
    /// go back to where they were; rewound, the transcript follows its
    /// new end and the composer, which has the prompt, takes focus.
    pub(super) fn close_rewind(
        &mut self,
        rewound: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.end_rewind(rewound, cx) else {
            return;
        };
        // Focus that went elsewhere meanwhile stays there.
        if !open.view.focus_handle(cx).contains_focused(window, cx) {
            return;
        }
        match open.restore.filter(|_| !rewound) {
            Some(restore) => window.focus(&restore, cx),
            None => self.focus_composer(window, cx),
        }
    }

    /// Takes the dock away and places the transcript, leaving focus alone.
    pub(super) fn end_rewind(
        &mut self,
        rewound: bool,
        cx: &mut Context<Self>,
    ) -> Option<Rewinding> {
        let open = self.rewinding.take()?;
        self.esc.reset();
        self.cancel_jump();
        match rewound {
            true => self.list.set_follow_mode(FollowMode::Tail),
            false => self.scroll_back(open.back),
        }
        cx.notify();
        Some(open)
    }

    fn scroll_back(&self, (top, following): (ListOffset, bool)) {
        match following {
            true => self.list.set_follow_mode(FollowMode::Tail),
            false => self.list.scroll_to(top),
        }
    }

    /// Gives the open dock the session's prompts as they are now.
    pub(super) fn refresh_rewind(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.rewinding.as_ref().map(|r| r.view.clone()) else {
            return;
        };
        if let Ok(prompts) = self.rewind_prompts(cx) {
            view.update(cx, |view, cx| view.set_prompts(prompts, cx));
        }
    }

    /// Scrolls the transcript to where the conversation would end, the
    /// end of what stays in view above it; at now, to where it was. A
    /// prompt on a page not loaded yet loads pages until it arrives.
    pub(super) fn follow_cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.rewinding else {
            return;
        };
        open.moves += 1;
        let (moves, back) = (open.moves, open.back);
        let cut = open.view.read(cx).cut().cloned();
        self.cancel_jump();
        let row = cut.as_ref().and_then(|cut| {
            (self.rows.iter())
                .position(|r| matches!(&r.key, RowKey::Item(ScopeId::Main {}, id) if id == cut))
        });
        match row {
            Some(row) => {
                self.list.scroll_to(ListOffset {
                    item_ix: row,
                    offset_in_item: px(0.),
                });
                // The rows above are measured by this frame's layout; the
                // next frame moves back up over the end of what stays.
                cx.on_next_frame(window, move |this, _, cx| {
                    if this.rewinding.as_ref().is_some_and(|r| r.moves == moves) {
                        let kept = px(KEPT_IN_VIEW) * this.zoom;
                        this.list.scroll_by(-kept);
                        cx.notify();
                    }
                });
            }
            None if cut
                .as_ref()
                .is_some_and(|cut| self.jump_to_earlier(cut, cx)) => {}
            None => self.scroll_back(back),
        }
        cx.notify();
    }

    /// Before the rows are drawn: where the dock's prompts and its choice
    /// are among them. A turn that started meanwhile closes the dock.
    pub(super) fn sync_rewinding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &self.rewinding else {
            return;
        };
        if matches!(
            self.status,
            Some(model::Status::Working { .. } | model::Status::Waiting)
        ) {
            self.close_rewind(false, window, cx);
            return;
        }
        let view = open.view.read(cx);
        let cut = view.cut();
        let known: HashSet<&ItemId> = view.prompts().collect();
        let mut prompts = HashMap::new();
        let mut cut_row = None;
        for (ix, row) in self.rows.iter().enumerate() {
            if let RowKey::Item(ScopeId::Main {}, id) = &row.key
                && known.contains(id)
            {
                if cut == Some(id) {
                    cut_row = Some(ix);
                }
                prompts.insert(ix, id.clone());
            }
        }
        if let Some(open) = &mut self.rewinding {
            open.prompts = prompts;
            open.cut = cut_row;
        }
    }

    /// Row `ix` of the transcript as it shows while rewinding: dimmed
    /// after the chosen prompt, the line above that one, and taking no
    /// click but one that chooses its prompt. Its height stays the same.
    pub(super) fn rewinding_row(&self, ix: usize, row: AnyElement) -> AnyElement {
        let Some(open) = &self.rewinding else {
            return row;
        };
        let going = open.cut.is_some_and(|cut| ix > cut);
        let line = (open.cut == Some(ix)).then(|| {
            let gap = self.rows.get(ix).map_or(model::Gap::None, |r| r.gap);
            cut_line(row_gap(gap))
        });
        let prompt = open.prompts.get(&ix).cloned();
        let view = open.view.clone();
        div()
            .w_full()
            .relative()
            .child(
                div()
                    .w_full()
                    .when(going, |row| {
                        row.opacity(GOING)
                            .debug_selector(move || format!("rewind-going-{ix}"))
                    })
                    .child(row),
            )
            .children(line)
            .child(
                div()
                    .id(("rewind-row", ix))
                    .absolute()
                    .inset_0()
                    .block_mouse_except_scroll()
                    .when_some(prompt, |row, id| {
                        row.debug_selector(move || format!("rewind-pick-{ix}"))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                view.update(cx, |view, cx| view.pick(&id, cx));
                            })
                    }),
            )
            .into_any_element()
    }

    /// Behind the transcript's rows while rewinding: a click between or
    /// beside them does nothing, and leaves focus with the dock.
    pub(super) fn rewinding_backdrop(&self) -> Option<impl IntoElement + use<>> {
        self.rewinding.as_ref()?;
        Some(div().absolute().inset_0().block_mouse_except_scroll())
    }

    /// The dock, where the composer is: in the column, with its margins.
    pub(super) fn rewind_dock(&self) -> Option<impl IntoElement + use<>> {
        let open = self.rewinding.as_ref()?;
        Some(
            div()
                .flex_none()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .px(style::column::GUTTER)
                .pb(style::space::S16)
                .when(self.mode == Mode::Suspended, |dock| dock.opacity(0.7))
                .child(
                    div()
                        .w_full()
                        .max_w(style::column::MAX_WIDTH)
                        .child(open.view.clone()),
                ),
        )
    }
}

/// The line where the conversation would end, across the column in the
/// space the chosen prompt's row keeps above it.
fn cut_line(gap: gpui::Rems) -> impl IntoElement {
    let ink = style::accent();
    div()
        .debug_selector(|| "rewind-cut".to_owned())
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(gpui::Rems(gap.0.max(style::space::S16.0)))
        .child(
            centered(
                column()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(style::r(10.))
                    .child(
                        div()
                            .flex_none()
                            .ty(style::ty::CAPTION)
                            .text_color(ink)
                            .child("The conversation ends here"),
                    )
                    .child(div().flex_1().h(px(1.)).bg(style::alpha(ink, 0.55))),
            )
            .h_full(),
        )
}

#[cfg(test)]
mod tests {
    use chasm_model::{ItemBody, ItemStatus};
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::find::tests::frames;
    use super::super::tests::{
        live, mount_split, reply, running_live, serve_live, serve_timeline, text,
    };
    use super::*;

    /// The ID of the prompt at `pos`.
    fn prompt_id(pos: u64) -> ItemId {
        ItemId::user(&format!("i{pos}"))
    }

    /// The first chat, its composer focused, after `turns` turns: prompt
    /// `n` (from 1) at position `2n - 1`, which is row `2n - 2`, and its
    /// reply of `lines` lines after it.
    fn chat_after(
        turns: u64,
        lines: usize,
        cx: &mut TestAppContext,
    ) -> (Entity<ChatView>, &mut VisualTestContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let action: chasm_model::ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let rows = (1..=turns)
            .flat_map(|n| {
                let mut prompt = reply(2 * n - 1, "", ItemStatus::Complete);
                prompt.item.body = ItemBody::UserMessage {
                    text: format!("prompt {n}"),
                    attachments: Vec::new(),
                    action: Some(action),
                    source: None,
                    steers: None,
                };
                let answer = vec!["A line of the reply."; lines].join("\n\n");
                [prompt, reply(2 * n, &answer, ItemStatus::Complete)]
            })
            .collect();
        serve_timeline(cx, 1, rows);
        for n in 2..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        let chat = chats[0].clone();
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        frames(cx);
        (chat, cx)
    }

    fn rewinding(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        chat.read_with(cx, |c, _| c.rewinding())
    }

    /// The prompt the open dock has chosen.
    fn cut(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Option<ItemId> {
        chat.read_with(cx, |c, cx| c.rewind_view().unwrap().read(cx).cut().cloned())
    }

    fn shows(cx: &mut VisualTestContext, selector: &'static str) -> bool {
        cx.debug_bounds(selector).is_some()
    }

    /// The transcript's rows drawn as going, of its first eight.
    fn going(cx: &mut VisualTestContext) -> Vec<usize> {
        const ROWS: [&str; 8] = [
            "rewind-going-0",
            "rewind-going-1",
            "rewind-going-2",
            "rewind-going-3",
            "rewind-going-4",
            "rewind-going-5",
            "rewind-going-6",
            "rewind-going-7",
        ];
        (0..ROWS.len())
            .filter(|&ix| cx.debug_bounds(ROWS[ix]).is_some())
            .collect()
    }

    fn composing(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        chat.update_in(cx, |c, window, cx| {
            c.editor.read(cx).focus_handle(cx).is_focused(window)
        })
    }

    /// Esc Esc puts the dock where the composer is, with the keys, at
    /// now: nothing in the transcript is marked until a prompt is chosen.
    #[gpui::test]
    fn esc_esc_opens_the_dock_in_place_at_now(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(3, 1, cx);
        assert!(shows(cx, "composer-action"));
        cx.simulate_keystrokes("escape escape");
        frames(cx);
        assert!(rewinding(&chat, cx));
        assert!(shows(cx, "rewind-dock"));
        assert!(shows(cx, "rewind-at-now"));
        assert!(
            !shows(cx, "composer-action"),
            "the dock replaces the composer"
        );
        assert_eq!(cut(&chat, cx), None);
        assert!(!shows(cx, "rewind-cut"));
        assert!(going(cx).is_empty());
        // The keys are the dock's, which is what the shell focuses as the
        // chat's composer.
        chat.update_in(cx, |c, window, cx| {
            let focus = c.composer_focus(cx).unwrap();
            assert!(focus.is_focused(window));
            assert_eq!(Some(focus), c.rewind_focus(cx));
        });
        cx.simulate_keystrokes("x y");
        assert_eq!(text(&chat, cx), "", "typing reaches no composer");
    }

    /// The transcript shows the choice: the line above the chosen prompt,
    /// that prompt in full ink, and every row after it dimmed. At now
    /// again, nothing is marked.
    #[gpui::test]
    fn stepping_back_marks_where_the_conversation_ends(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(3, 1, cx);
        cx.simulate_keystrokes("escape escape up up");
        frames(cx);
        assert_eq!(cut(&chat, cx), Some(prompt_id(3)), "the second prompt");
        // Rows: prompt 1, reply, prompt 2 (chosen), reply, prompt 3,
        // reply, and the status row.
        let dimmed = going(cx);
        assert!(dimmed.starts_with(&[3, 4, 5]), "{dimmed:?}");
        assert!(!dimmed.contains(&2), "the chosen prompt keeps its ink");
        let line = cx.debug_bounds("rewind-cut").expect("the line");
        let chosen = cx.debug_bounds("rewind-pick-2").expect("the chosen prompt");
        assert_eq!(line.top(), chosen.top(), "in the space above the prompt");
        assert!(line.bottom() < chosen.bottom());

        cx.simulate_keystrokes("end");
        frames(cx);
        assert!(!shows(cx, "rewind-cut"));
        assert!(going(cx).is_empty());
    }

    /// Marking the transcript changes no row's height: the list keeps
    /// its measurements as the choice moves.
    #[gpui::test]
    fn marking_the_transcript_moves_no_row(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(3, 1, cx);
        let heights = |cx: &mut VisualTestContext| -> Vec<gpui::Pixels> {
            chat.read_with(cx, |c, _| {
                (0..c.rows.len())
                    .filter_map(|ix| c.list.bounds_for_item(ix))
                    .map(|b| b.size.height)
                    .collect()
            })
        };
        chat.update(cx, |c, _| c.list.scroll_to(ListOffset::default()));
        frames(cx);
        let before = heights(cx);
        assert!(before.len() >= 6);
        chat.update_in(cx, |c, window, cx| {
            c.open_rewind(Some(prompt_id(1)), window, cx)
        });
        frames(cx);
        assert!(shows(cx, "rewind-cut"));
        chat.update(cx, |c, _| c.list.scroll_to(ListOffset::default()));
        frames(cx);
        // The rows in view both times: the dock takes more room than the
        // composer did.
        let marked = heights(cx);
        let both = before.len().min(marked.len());
        assert!(both >= 3);
        assert_eq!(marked[..both], before[..both]);
    }

    /// Esc closes the dock with nothing rewound and gives the keys back
    /// to the composer. It is the dock's own: it starts no Esc Esc, so
    /// one more Esc doesn't open the dock again, and two do.
    #[gpui::test]
    fn esc_closes_it_and_reaches_nothing_else(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(3, 1, cx);
        cx.simulate_keystrokes("escape escape up");
        frames(cx);
        assert!(shows(cx, "rewind-cut"));
        cx.simulate_keystrokes("escape");
        frames(cx);
        assert!(!rewinding(&chat, cx));
        assert!(!shows(cx, "rewind-dock"));
        assert!(!shows(cx, "rewind-cut"));
        assert!(shows(cx, "composer-action"));
        assert!(composing(&chat, cx));
        cx.simulate_keystrokes("escape");
        assert!(!rewinding(&chat, cx), "the closing Esc began a pair");
        cx.simulate_keystrokes("escape");
        assert!(rewinding(&chat, cx));
    }

    /// Cancel closes it as Esc does.
    #[gpui::test]
    fn cancel_closes_it(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(2, 1, cx);
        cx.simulate_keystrokes("escape escape up");
        frames(cx);
        let cancel = cx.debug_bounds("rewind-cancel").unwrap().center();
        cx.simulate_click(cancel, gpui::Modifiers::none());
        frames(cx);
        assert!(!rewinding(&chat, cx));
        assert!(composing(&chat, cx));
    }

    /// Focus goes back to the transcript if that is where it was.
    #[gpui::test]
    fn closing_gives_focus_back_to_where_it_was(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(2, 1, cx);
        let transcript = chat.read_with(cx, |c, cx| c.selection.focus_handle(cx));
        cx.update(|window, cx| window.focus(&transcript, cx));
        cx.simulate_keystrokes("escape escape");
        frames(cx);
        assert!(rewinding(&chat, cx));
        assert!(!cx.update(|window, _| transcript.is_focused(window)));
        cx.simulate_keystrokes("escape");
        assert!(cx.update(|window, _| transcript.is_focused(window)));
    }

    /// The transcript scrolls to the line as the choice moves, the end
    /// of what stays in view above it, and goes back to where the reader
    /// was at now and when the dock closes.
    #[gpui::test]
    fn the_transcript_follows_the_choice_and_goes_back(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(6, 12, cx);
        let top =
            |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.list.logical_scroll_top());
        let following =
            |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.list.is_following_tail());
        assert!(following(cx));

        // From the end, which it followed.
        cx.simulate_keystrokes("escape escape");
        frames(cx);
        assert!(following(cx), "opening at now moves nothing");
        cx.simulate_keystrokes("up up up");
        frames(cx);
        assert_eq!(cut(&chat, cx), Some(prompt_id(7)));
        assert!(!following(cx));
        let line = cx.debug_bounds("rewind-cut").expect("the line is in view");
        let viewport = chat.read_with(cx, |c, _| c.list.viewport_bounds());
        assert_eq!(line.top() - viewport.top(), px(KEPT_IN_VIEW));
        let row = chat.read_with(cx, |c, _| {
            let chosen = RowKey::Item(ScopeId::Main {}, prompt_id(7));
            c.rows.iter().position(|r| r.key == chosen).unwrap()
        });
        assert!(top(cx).item_ix < row, "the reply before it shows above");
        cx.simulate_keystrokes("end");
        frames(cx);
        assert!(following(cx), "back at now");
        cx.simulate_keystrokes("home escape");
        frames(cx);
        assert!(following(cx), "closed");

        // From where a reader had scrolled to.
        let read = ListOffset {
            item_ix: 3,
            offset_in_item: px(40.),
        };
        chat.update(cx, |c, _| c.list.scroll_to(read));
        frames(cx);
        cx.simulate_keystrokes("escape escape home");
        frames(cx);
        assert_eq!(top(cx).item_ix, 0);
        cx.simulate_keystrokes("escape");
        frames(cx);
        let back = top(cx);
        assert_eq!((back.item_ix, back.offset_in_item), (3, px(40.)));
        assert!(!following(cx));
    }

    /// While rewinding the transcript takes no click but a prompt's,
    /// which chooses it; focus stays with the dock either way.
    #[gpui::test]
    fn a_click_on_a_prompt_in_the_transcript_chooses_it(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(3, 1, cx);
        chat.update(cx, |c, _| c.list.scroll_to(ListOffset::default()));
        cx.simulate_keystrokes("escape escape");
        frames(cx);
        let focused = |cx: &mut VisualTestContext| {
            chat.update_in(cx, |c, window, cx| {
                c.rewind_focus(cx).unwrap().is_focused(window)
            })
        };
        let prompt = cx.debug_bounds("rewind-pick-2").expect("the second prompt");
        // Under the prompt, its reply: no prompt's row.
        let reply = gpui::point(prompt.center().x, prompt.bottom() + px(12.));
        cx.simulate_click(reply, gpui::Modifiers::none());
        assert_eq!(cut(&chat, cx), None);
        assert!(focused(cx), "the transcript took no focus");

        cx.simulate_click(prompt.center(), gpui::Modifiers::none());
        assert_eq!(cut(&chat, cx), Some(prompt_id(3)));
        assert!(focused(cx));
        frames(cx);
        assert!(shows(cx, "rewind-cut"));
    }

    /// A prompt's pencil opens the dock at that prompt; asked again while
    /// open, the dock moves there.
    #[gpui::test]
    fn opening_at_a_prompt_chooses_it(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(3, 1, cx);
        chat.update_in(cx, |c, window, cx| {
            c.open_rewind(Some(prompt_id(3)), window, cx)
        });
        frames(cx);
        assert_eq!(cut(&chat, cx), Some(prompt_id(3)));
        assert!(shows(cx, "rewind-cut"));
        let dock = chat.read_with(cx, |c, _| c.rewind_view().unwrap().clone());
        chat.update_in(cx, |c, window, cx| {
            c.open_rewind(Some(prompt_id(1)), window, cx)
        });
        assert_eq!(cut(&chat, cx), Some(prompt_id(1)));
        assert_eq!(
            chat.read_with(cx, |c, _| c.rewind_view().unwrap().clone()),
            dock
        );
    }

    /// Rewound, the dock closes, the transcript follows its new end and
    /// the composer, which gets the prompt back, has the keys.
    #[gpui::test]
    fn rewound_it_closes_onto_the_composer(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(6, 12, cx);
        cx.simulate_keystrokes("escape escape home");
        frames(cx);
        assert!(!chat.read_with(cx, |c, _| c.list.is_following_tail()));
        let dock = chat.read_with(cx, |c, _| c.rewind_view().unwrap().clone());
        dock.update(cx, |_, cx| cx.emit(RewindEvent::Rewound));
        frames(cx);
        assert!(!rewinding(&chat, cx));
        assert!(composing(&chat, cx));
        assert!(chat.read_with(cx, |c, _| c.list.is_following_tail()));
    }

    /// It opens only while the session can be rewound, and a turn that
    /// starts or a chat that stops taking input closes it.
    #[gpui::test]
    fn it_stays_open_only_while_the_session_can_be_rewound(cx: &mut TestAppContext) {
        let (chat, cx) = chat_after(2, 1, cx);
        cx.simulate_keystrokes("escape escape up");
        frames(cx);
        assert!(rewinding(&chat, cx));
        // An overlay over the chat, as the palette is, leaves it open.
        chat.update(cx, |c, cx| c.set_mode(Mode::Suspended, cx));
        frames(cx);
        assert!(rewinding(&chat, cx));
        assert!(shows(cx, "rewind-dock"));
        chat.update(cx, |c, cx| c.set_mode(Mode::Active, cx));
        // Another chat taking the input closes it.
        chat.update(cx, |c, cx| c.set_mode(Mode::ReadOnly, cx));
        frames(cx);
        assert!(!rewinding(&chat, cx));
        assert!(!shows(cx, "rewind-dock"));

        chat.update(cx, |c, cx| c.set_mode(Mode::Active, cx));
        chat.update_in(cx, |c, window, cx| c.open_rewind(None, window, cx));
        frames(cx);
        assert!(rewinding(&chat, cx));
        serve_live(cx, vec![(1, running_live())], 1);
        frames(cx);
        assert!(!rewinding(&chat, cx), "a turn started");
        chat.update_in(cx, |c, window, cx| c.open_rewind(None, window, cx));
        assert!(!rewinding(&chat, cx), "not while the agent works");
    }

    /// Turns `from..to` as Chasm sent their prompts: prompt `t` at
    /// position `2t`.
    fn sent_turns(from: u64, to: u64) -> Vec<chasm_protocol::TimelineRow> {
        let mut rows = super::super::find::tests::turns(from, to, &[]);
        for row in &mut rows {
            if let ItemBody::UserMessage { action, .. } = &mut row.item.body {
                *action = Some("01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap());
            }
        }
        rows
    }

    /// The dock lists every prompt of the session, those on pages the
    /// transcript hasn't loaded as chasmd lists them, and only those that
    /// can be rewound to. Choosing the oldest loads the pages down to it,
    /// and the transcript then shows where the conversation would end.
    #[gpui::test]
    fn the_dock_lists_prompts_on_pages_not_loaded(cx: &mut TestAppContext) {
        use chasm_client::Event;
        use chasm_protocol::{FetchBody, PromptSummary, ServerMsg, SubId, TimelinePos};

        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        // The latest 20 turns are loaded; 10 earlier ones are on a page.
        super::super::find::tests::serve(cx, sent_turns(10, 30), Some(20));
        for n in 2..=3 {
            serve_timeline(cx, n, Vec::new());
        }
        let chat = chats[0].clone();
        cx.update(|window, cx| {
            let focus = chat.read(cx).editor.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        });
        frames(cx);
        let listed = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |c, cx| {
                let dock = c.rewind_view().unwrap().read(cx);
                dock.prompts().cloned().collect::<Vec<_>>()
            })
        };
        // Opened before chasmd lists the earlier ones, it has the loaded.
        chat.update_in(cx, |c, window, cx| c.open_rewind(None, window, cx));
        frames(cx);
        assert_eq!(listed(cx).len(), 20);
        let req = chat.read_with(cx, |c, _| c.minimap.asking().unwrap());
        // The second earlier prompt wasn't sent by chasm.
        let prompts = (0..10)
            .map(|t| PromptSummary {
                id: prompt_id(t * 2),
                pos: TimelinePos(t * 2),
                text: format!("Question {t}"),
                at_ms: 0,
                reply_ms: None,
                attachments: Vec::new(),
                rewindable: t != 1,
            })
            .collect();
        let body = Ok(FetchBody::SessionPrompts { prompts });
        chat.update(cx, |c, cx| {
            c.earlier_listed(&crate::sync::Fetched { req, body }, cx)
        });
        frames(cx);
        let all = listed(cx);
        assert_eq!(all.len(), 29);
        assert_eq!(all[0], prompt_id(0));
        assert!(!all.contains(&prompt_id(2)));
        assert_eq!(all[28], prompt_id(58));
        assert_eq!(cut(&chat, cx), None, "still at now");

        // The oldest waits for its page.
        cx.simulate_keystrokes("home");
        frames(cx);
        assert_eq!(cut(&chat, cx), Some(prompt_id(0)));
        assert!(chat.read_with(cx, |c, _| c.jumping()));
        assert!(!shows(cx, "rewind-cut"));
        let hub = cx.update(|_, cx| crate::sync::SyncHub::global(cx));
        let handle = hub.read_with(cx, |hub, _| {
            let topic = super::super::timeline(super::super::tests::session(1), ScopeId::Main {});
            hub.handle(&topic).unwrap()
        });
        let mut page = sent_turns(0, 10);
        if let ItemBody::UserMessage { action, .. } = &mut page[2].item.body {
            *action = None;
        }
        let page = Event::Topic {
            handle,
            msg: ServerMsg::PageAdded {
                sub: SubId(201),
                seq: 1,
                rows: page,
                older: None,
            },
        };
        hub.update(cx, |hub, cx| hub.apply_events(vec![page], cx));
        frames(cx);
        assert!(!chat.read_with(cx, |c, _| c.jumping()));
        assert_eq!(cut(&chat, cx), Some(prompt_id(0)), "the choice stays");
        // Loaded, the prompt Chasm didn't send is still left out.
        assert_eq!(listed(cx), all);
        let line = cx.debug_bounds("rewind-cut").expect("the line is in view");
        let viewport = chat.read_with(cx, |c, _| c.list.viewport_bounds());
        assert!(line.top() >= viewport.top() && line.bottom() <= viewport.bottom());
        assert!(shows(cx, "rewind-going-2"), "the rows after it go");
    }

    /// The find bar's shortcut does nothing while rewinding, and a find
    /// bar open before it closes.
    #[gpui::test]
    fn the_find_bar_stays_out_of_it(cx: &mut TestAppContext) {
        use super::super::find::{CHAT_CONTEXT, FindInChat};
        let (chat, cx) = chat_after(2, 1, cx);
        cx.update(|_, cx| {
            cx.bind_keys([gpui::KeyBinding::new(
                "cmd-f",
                FindInChat,
                Some(CHAT_CONTEXT),
            )])
        });
        cx.simulate_keystrokes("cmd-f");
        assert!(chat.read_with(cx, |c, _| c.find.is_some()));
        chat.update_in(cx, |c, window, cx| c.open_rewind(None, window, cx));
        frames(cx);
        assert!(chat.read_with(cx, |c, _| c.find.is_none()));
        cx.simulate_keystrokes("cmd-f");
        assert!(chat.read_with(cx, |c, _| c.find.is_none()));
        assert!(rewinding(&chat, cx));
    }
}
