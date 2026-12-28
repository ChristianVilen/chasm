//! Opening the chat at a message a search found, with find open on what
//! matched there, or at what sent a prompt to another chat, which is marked
//! for a moment.
//!
//! chasmd says which item of the transcript shows the message
//! ([`FetchReq::FindMessage`], [`FetchReq::FindSending`]), and the pages down to it load. Then its
//! fold opens, if it is in one, and the find bar opens on the first of the
//! matched phrases the item draws. A chat that wasn't on screen draws no
//! transcript until it is at the match, so its end never shows on the way;
//! one the user was reading stays where it is until then. A message the
//! transcript doesn't have leaves the chat as it opens otherwise.

use crate::chat::viewer::ImageHost as _;
use std::rc::Rc;
use std::time::Duration;

use chasm_model::{ActionId, ItemId, ScopeId};
use chasm_protocol::{FetchBody, FetchId, FetchReq, TimelinePos};
use gpui::{AnimationExt as _, AnyElement, Context, Focusable as _, Task, Window, div, prelude::*};

pub use crate::found_message::FoundMessage;

use super::model::{Row, RowKey};
use super::{ChatView, Mode};
use crate::style;

/// Items loaded above the message, for what led to it.
const ABOVE: u64 = 40;
/// How long the transcript may stay undrawn while its message is sought.
const HIDDEN: Duration = Duration::from_secs(2);

/// The most folds one is in: a finished turn's, and a row of reads in it.
const FOLDS: u8 = 4;

/// Where in a chat to go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Goal {
    /// A message a search found.
    Found(Rc<FoundMessage>),
    /// What sent this prompt of another chat, or what it reports on.
    Sending(ActionId),
}

/// A row to mark for a moment, as the chat just went to it.
pub(super) struct Landed {
    key: RowKey,
    /// Tells one jump's mark from the next one's.
    serial: usize,
    _fades: Task<()>,
}

/// A message on its way into view.
pub(super) struct Sought {
    goal: Goal,
    stage: Stage,
    /// The transcript isn't drawn until the message is in view.
    hidden: bool,
    /// The user typed a draft meanwhile, which keeps the keys.
    typed: bool,
    _shows: Option<Task<()>>,
}

enum Stage {
    /// chasmd looks for its item.
    Asking(FetchId),
    /// `item` is on its way, or in a fold that opens once.
    Loading {
        item: ItemId,
        pos: TimelinePos,
        /// How many folds opened for it.
        opened: u8,
    },
    /// Find scrolls to the match.
    Placing,
}

impl ChatView {
    /// Goes to `goal`, with find open on a message found. `fresh`: the chat
    /// wasn't on screen before, so its transcript shows first at the message.
    pub fn go_to_message(&mut self, goal: Goal, fresh: bool, cx: &mut Context<Self>) {
        self.cancel_jump();
        self.minimap.turn = None;
        let session = self.session;
        let what = match &goal {
            Goal::Found(found) => FetchReq::FindMessage {
                session,
                harness: found.harness,
                native_id: found.native_id.clone(),
                message: found.message,
                find: found.find.clone(),
            },
            Goal::Sending(prompt) => FetchReq::FindSending {
                session,
                prompt: *prompt,
            },
        };
        let me = cx.weak_entity();
        let req = (self.hub).update(cx, |hub, _| hub.fetch_then(what, me, Self::message_found));
        let shows = fresh.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HIDDEN).await;
                this.update(cx, |this, cx| {
                    if let Some(sought) = &mut this.sought {
                        sought.hidden = false;
                        cx.notify();
                    }
                })
                .ok();
            })
        });
        self.sought = Some(Sought {
            goal,
            stage: Stage::Asking(req),
            hidden: fresh,
            typed: false,
            _shows: shows,
        });
        cx.notify();
    }

    /// Leaves the message sought, if one is, where it is.
    pub fn leave_message(&mut self, cx: &mut Context<Self>) {
        if self.sought.take().is_some() {
            cx.notify();
        }
    }

    /// Whether a message is on its way into view.
    #[cfg(any(test, feature = "test-support"))]
    pub fn seeking(&self) -> bool {
        self.sought.is_some()
    }

    /// Whether the transcript isn't drawn, for a message on its way.
    pub(super) fn message_hidden(&self) -> bool {
        self.sought.as_ref().is_some_and(|s| s.hidden)
    }

    /// Keeps the keys with the draft, which was typed into.
    pub(super) fn typed_meanwhile(&mut self) {
        if let Some(sought) = &mut self.sought {
            sought.typed = true;
        }
    }

    fn message_found(
        &mut self,
        req: FetchId,
        body: Result<FetchBody, chasm_protocol::FetchError>,
        cx: &mut Context<Self>,
    ) {
        let Some(sought) = &mut self.sought else {
            return;
        };
        if !matches!(sought.stage, Stage::Asking(asked) if asked == req) {
            return;
        }
        match body {
            Ok(FetchBody::FindMessage { item, pos }) => {
                sought.stage = Stage::Loading {
                    item,
                    pos,
                    opened: 0,
                };
                self.invalidate(cx);
            }
            _ => self.leave_message(cx),
        }
    }

    /// Goes on to the message sought once rows changed: loads the pages
    /// down to it, opens its fold, then finds in it.
    pub(super) fn resume_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sought {
            goal,
            stage: Stage::Loading { item, pos, opened },
            typed,
            ..
        }) = &self.sought
        else {
            return;
        };
        let (goal, item, pos, opened, typed) = (goal.clone(), item.clone(), *pos, *opened, *typed);
        let Some(view) = self.view(self.hub.read(cx), &ScopeId::Main {}) else {
            return;
        };
        if view.get(&item).is_none() {
            if view.older.is_some_and(|older| pos < older.before) {
                let until = TimelinePos(pos.0.saturating_sub(ABOVE));
                self.load_older_to(&ScopeId::Main {}, Some(until), cx);
            } else {
                self.leave_message(cx);
            }
            return;
        }
        let shows = |key: &RowKey| {
            matches!(key, RowKey::Item(ScopeId::Main {}, id) | RowKey::Part(ScopeId::Main {}, id, _)
                if *id == item)
        };
        // A lone call, and one that runs, show on the row that stands for
        // them.
        let stands = |r: &Row| {
            r.members.contains(&item) && (r.inline_card() || matches!(r.key, RowKey::Live(..)))
        };
        let shown = (self.rows.iter().position(|r| shows(&r.key)))
            .or_else(|| self.rows.iter().position(stands));
        let Some(first) = shown else {
            let fold = (self.rows.iter())
                .find(|r| r.members.contains(&item) && !self.model.is_open(&r.key))
                .map(|r| r.key.clone());
            match (fold, &mut self.sought) {
                (Some(fold), Some(sought)) if opened < FOLDS => {
                    if let Stage::Loading { opened, .. } = &mut sought.stage {
                        *opened += 1;
                    }
                    self.toggle(fold, cx);
                }
                _ => self.leave_message(cx),
            }
            return;
        };
        if self.rewinding() {
            return self.leave_message(cx);
        }
        let Goal::Found(found) = goal else {
            self.dismiss_viewer(window, cx);
            self.dismiss_output(window, cx);
            self.dismiss_pasted(window, cx);
            self.scroll_to_prompt(first);
            self.mark_landed(first, cx);
            return self.leave_message(cx);
        };
        let rows = (self.rows[first..].iter())
            .take_while(|r| shows(&r.key))
            .count();
        if !self.find_in(first..first + rows, &found.find, cx) {
            self.scroll_to_prompt(first);
            return self.leave_message(cx);
        }
        self.dismiss_viewer(window, cx);
        self.dismiss_output(window, cx);
        self.dismiss_pasted(window, cx);
        if let Some(sought) = &mut self.sought {
            sought.stage = Stage::Placing;
        }
        if self.mode == Mode::Active
            && !typed
            && let Some(editor) = self.find_editor()
        {
            window.focus(&editor.focus_handle(cx), cx);
        }
    }

    /// Marks row `ix`, which the chat went to, for a moment.
    fn mark_landed(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(key) = self.rows.get(ix).map(|r| r.key.clone()) else {
            return;
        };
        let serial = self.landed.as_ref().map_or(0, |l| l.serial + 1);
        let fades = cx.spawn(async move |this, cx| {
            (cx.background_executor())
                .timer(style::motion::LANDED)
                .await;
            this.update(cx, |this, cx| {
                this.landed = None;
                cx.notify();
            })
            .ok();
        });
        self.landed = Some(Landed {
            key,
            serial,
            _fades: fades,
        });
        cx.notify();
    }

    /// Row `ix` of the transcript, over the mark of the one the chat just
    /// went to.
    pub(super) fn landed_row(
        &self,
        ix: usize,
        row: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(landed), Some(at)) = (&self.landed, self.rows.get(ix)) else {
            return row;
        };
        if landed.key != at.key {
            return row;
        }
        let (_, color) = chasm_ui::find_bar::found_colors();
        let mark = div()
            .debug_selector(|| "landed-row".to_owned())
            .absolute()
            .top(-style::space::S4)
            .bottom(-style::space::S4)
            .left(-style::space::S8)
            .right(-style::space::S8)
            .rounded(style::radius::R6)
            .bg(color);
        let mark = match cx.reduce_motion() {
            true => mark.into_any_element(),
            false => mark
                .with_animation(
                    gpui::ElementId::NamedInteger("landed".into(), landed.serial as u64),
                    gpui::Animation::new(style::motion::LANDED).with_easing(gpui::ease_in_out),
                    |el, t| el.opacity(1. - t),
                )
                .into_any_element(),
        };
        let column = super::rows::column().relative().h_full().child(mark);
        div()
            .relative()
            .w_full()
            .child(
                div()
                    .absolute()
                    .top(super::rows::row_gap(at.gap))
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .child(super::rows::centered(column).h_full()),
            )
            .child(row)
            .into_any_element()
    }

    /// Draws the transcript again once find has the match in view.
    pub(super) fn settle_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(&self.sought, Some(s) if matches!(s.stage, Stage::Placing)) {
            return;
        }
        let wanted = self.selection.read(cx).found_reveal();
        if wanted.is_none_or(|(serial, ..)| self.reveal.get().0 == serial) {
            self.sought = None;
        } else {
            window.request_animation_frame();
        }
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{ItemBody, ItemStatus, RunSeq, TurnId};
    use chasm_protocol::{FetchError, TimelineRow};
    use gpui::{Entity, TestAppContext, VisualTestContext};

    use super::super::find::tests::{add_page_at, command, frames, in_view, prompt, serve, turns};
    use super::super::tests::{live, mount_split, reply, serve_live};
    use super::*;
    use crate::sync::SyncHub;
    use chasm_protocol::Harness;

    fn chat(cx: &mut TestAppContext) -> (Entity<ChatView>, VisualTestContext) {
        let (chats, mut window_cx) = mount_split(cx);
        let cx = &mut window_cx;
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let composer = chats[0].read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
        cx.update(|window, cx| window.focus(&composer, cx));
        (chats[0].clone(), window_cx)
    }

    fn found(message: i64, find: &[&str]) -> Rc<FoundMessage> {
        Rc::new(FoundMessage {
            harness: Harness::Claude,
            native_id: "n".into(),
            message,
            find: find.iter().map(|f| f.to_string()).collect(),
        })
    }

    /// Opens the chat at `found`, and the request it asked.
    fn go(
        chat: &Entity<ChatView>,
        found: Rc<FoundMessage>,
        fresh: bool,
        cx: &mut VisualTestContext,
    ) -> FetchId {
        chat.update(cx, |c, cx| c.go_to_message(Goal::Found(found), fresh, cx));
        frames(cx);
        chat.read_with(cx, |c, _| match &c.sought.as_ref().unwrap().stage {
            Stage::Asking(req) => *req,
            _ => panic!("not asking"),
        })
    }

    fn answer(req: FetchId, body: Result<FetchBody, FetchError>, cx: &mut VisualTestContext) {
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        hub.update(cx, |hub, cx| hub.answer(req, body, cx));
        frames(cx);
    }

    fn at(row: &TimelineRow) -> Result<FetchBody, FetchError> {
        Ok(FetchBody::FindMessage {
            item: row.item.id.clone(),
            pos: row.pos,
        })
    }

    /// The find bar's query and count, with whether its field has the
    /// keys and whether the current match is laid out in view.
    fn bar(
        chat: &Entity<ChatView>,
        cx: &mut VisualTestContext,
    ) -> Option<(String, usize, bool, bool)> {
        chat.update_in(cx, |c, window, cx| {
            let find = c.find.as_ref()?;
            let rect = c.selection.read(cx).found_reveal().and_then(|r| r.2);
            let viewport = c.list.viewport_bounds();
            Some((
                find.field_text(cx).to_owned(),
                find.current? + 1,
                c.find_focused(window, cx),
                rect.is_some_and(|r| {
                    (r.center().y - viewport.center().y).abs() < viewport.size.height / 2.
                }),
            ))
        })
    }

    fn hidden(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> bool {
        chat.read_with(cx, |c, cx| {
            assert_eq!(c.opacity(cx) == 0., c.message_hidden());
            c.message_hidden()
        })
    }

    #[gpui::test]
    fn it_opens_at_the_message_with_find_on_its_match(cx: &mut TestAppContext) {
        let (chat, mut cx) = chat(cx);
        let cx = &mut cx;
        let rows = turns(0, 150, &[3, 80, 149]);
        let target = rows[161].clone();
        serve(cx, rows, None);
        frames(cx);
        let req = go(&chat, found(1, &["zebra Ran", "ZEBRA"]), true, cx);
        assert!(hidden(&chat, cx), "the end shows first");
        answer(req, at(&target), cx);
        assert!(!hidden(&chat, cx));
        // The match in the message, not the nearest or the first.
        let here = Some(("zebra Ran".to_owned(), 2, true, true));
        assert_eq!(bar(&chat, cx), here);
        cx.simulate_keystrokes("enter");
        frames(cx);
        assert_eq!(bar(&chat, cx).unwrap().1, 3);
        cx.simulate_keystrokes("shift-enter");
        frames(cx);
        assert_eq!(bar(&chat, cx), here);
        cx.simulate_keystrokes("escape");
        frames(cx);
        assert_eq!(bar(&chat, cx), None);
        let composer = chat.read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
        assert!(cx.update(|window, _| composer.is_focused(window)));
    }

    /// The page that holds the message is asked for at once, and the end
    /// isn't drawn while it is on its way.
    #[gpui::test]
    fn a_match_on_an_earlier_page_shows_once_the_page_is_there(cx: &mut TestAppContext) {
        let (chat, mut cx) = chat(cx);
        let cx = &mut cx;
        let rows = turns(0, 300, &[40]);
        let target = rows[81].clone();
        serve(cx, rows[400..].to_vec(), Some(400));
        frames(cx);
        let req = go(&chat, found(1, &["zebra"]), true, cx);
        answer(req, at(&target), cx);
        let hub = cx.update(|_, cx| SyncHub::global(cx));
        let asked = hub.read_with(cx, |hub, _| hub.older_asked.clone());
        assert_eq!(asked, [Some(TimelinePos(81 - ABOVE))]);
        assert!(hidden(&chat, cx));
        assert_eq!(bar(&chat, cx), None);
        add_page_at(cx, 1, rows[..400].to_vec());
        assert!(!hidden(&chat, cx));
        assert_eq!(bar(&chat, cx), Some(("zebra".into(), 1, true, true)));
    }

    #[gpui::test]
    fn a_match_in_a_finished_turns_fold_opens_it(cx: &mut TestAppContext) {
        let (chat, mut cx) = chat(cx);
        let cx = &mut cx;
        let mut rows = turns(0, 40, &[]);
        let turn = TurnId {
            run: RunSeq(1),
            n: 1,
        };
        let mut work = vec![
            prompt(100, "Look into it"),
            reply(101, "The zebra is in the parser.", ItemStatus::Complete),
            command(102, "ls", "a", false),
            command(103, "pwd", "b", false),
            reply(104, "Done.", ItemStatus::Complete),
        ];
        for row in &mut work {
            row.item.turn = Some(turn);
        }
        let target = work[1].clone();
        rows.extend(work);
        serve(cx, rows, None);
        frames(cx);
        let shows = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
            chat.read_with(cx, |c, _| {
                c.rows
                    .iter()
                    .any(|r| matches!(&r.key, RowKey::Item(_, id) if *id == target.item.id))
            })
        };
        assert!(!shows(&chat, cx), "the fold is closed");
        let req = go(&chat, found(1, &["zebra"]), true, cx);
        answer(req, at(&target), cx);
        assert!(shows(&chat, cx));
        assert!(!hidden(&chat, cx));
        assert_eq!(bar(&chat, cx), Some(("zebra".into(), 1, true, true)));
    }

    #[gpui::test]
    fn a_match_in_a_folded_prompt_opens_it(cx: &mut TestAppContext) {
        let (chat, mut cx) = chat(cx);
        let cx = &mut cx;
        let lines: Vec<String> = (0..40).map(|n| format!("line {n}")).collect();
        let target = prompt(100, &format!("{}\nthe zebra", lines.join("\n")));
        let mut rows = turns(0, 40, &[]);
        rows.push(target.clone());
        serve(cx, rows, None);
        frames(cx);
        let req = go(&chat, found(1, &["zebra"]), true, cx);
        answer(req, at(&target), cx);
        assert_eq!(bar(&chat, cx), Some(("zebra".into(), 1, true, true)));
        let key = RowKey::Item(ScopeId::Main {}, target.item.id);
        assert!(chat.read_with(cx, |c, _| c.model.is_open(&key)));
    }

    /// What sent a prompt shows out of its folds, marked for a moment, in a
    /// turn with others after it.
    #[gpui::test]
    fn a_command_that_sent_a_prompt_shows_out_of_its_folds(cx: &mut TestAppContext) {
        let (chat, mut cx) = chat(cx);
        let cx = &mut cx;
        let mut work = vec![
            prompt(0, "Start them"),
            command(1, "chasm agent new --file a.md", "a", false),
            command(2, "chasm agent new --file b.md", "b", false),
            reply(3, "Both work.", ItemStatus::Complete),
        ];
        for row in &mut work {
            row.item.turn = Some(TurnId {
                run: RunSeq(1),
                n: 1,
            });
        }
        let target = work[2].clone();
        work.extend(turns(10, 60, &[]));
        serve(cx, work, None);
        frames(cx);
        let row = |chat: &Entity<ChatView>, cx: &mut VisualTestContext| {
            chat.read_with(cx, |c, _| {
                (c.rows.iter())
                    .position(|r| matches!(&r.key, RowKey::Item(_, id) if *id == target.item.id))
            })
        };
        assert_eq!(row(&chat, cx), None, "it is folded");
        chat.update(cx, |c, cx| {
            c.go_to_message(Goal::Sending(ActionId(Default::default())), true, cx)
        });
        frames(cx);
        let req = chat.read_with(cx, |c, _| match &c.sought.as_ref().unwrap().stage {
            Stage::Asking(req) => *req,
            _ => panic!("not asking"),
        });
        answer(req, at(&target), cx);
        let ix = row(&chat, cx).expect("its folds are open");
        assert!(in_view(&chat, ix, cx));
        assert!(!hidden(&chat, cx));
        assert_eq!(bar(&chat, cx), None);
        assert!(cx.debug_bounds("landed-row").is_some());
        cx.advance_clock(style::motion::LANDED);
        frames(cx);
        assert!(chat.read_with(cx, |c, _| c.landed.is_none()));
    }

    /// A message a rewind took out, or one whose request fails, leaves the
    /// chat at its end with no bar.
    #[gpui::test]
    fn a_message_that_is_gone_leaves_the_chat_as_it_opens(cx: &mut TestAppContext) {
        let (chat, mut cx) = chat(cx);
        let cx = &mut cx;
        let rows = turns(0, 50, &[4]);
        serve(cx, rows, None);
        frames(cx);
        let last = chat.read_with(cx, |c, _| c.rows.len() - 1);
        // Not found, and found at a place the transcript lost since.
        for body in [Err(FetchError::NotFound {}), at(&prompt(900, "gone"))] {
            let req = go(&chat, found(1, &["zebra"]), true, cx);
            answer(req, body, cx);
            assert!(!chat.read_with(cx, |c, _| c.seeking()));
            assert!(!hidden(&chat, cx));
            assert_eq!(bar(&chat, cx), None);
            assert!(in_view(&chat, last, cx));
            let composer = chat.read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
            assert!(cx.update(|window, _| composer.is_focused(window)));
        }
    }

    /// What matched may be drawn as something else, such as a link's
    /// address: the message shows without a bar that finds nothing.
    #[gpui::test]
    fn a_match_that_isnt_drawn_shows_its_message(cx: &mut TestAppContext) {
        let (chat, mut cx) = chat(cx);
        let cx = &mut cx;
        let mut rows = turns(0, 50, &[]);
        if let ItemBody::AssistantText { text, .. } = &mut rows[9].item.body {
            *text = "See [the notes](https://example.org/zebra).".into();
        }
        let target = rows[9].clone();
        serve(cx, rows, None);
        frames(cx);
        let req = go(&chat, found(1, &["zebra"]), true, cx);
        answer(req, at(&target), cx);
        assert_eq!(bar(&chat, cx), None);
        assert!(!hidden(&chat, cx));
        assert!(chat.read_with(cx, |c, _| {
            let (first, last) = c.rows_in_view().unwrap();
            (first..=last)
                .any(|ix| matches!(&c.rows[ix].key, RowKey::Item(_, id) if *id == target.item.id))
        }));
    }

    /// A draft typed while the message is on its way keeps the keys.
    #[gpui::test]
    fn a_draft_typed_meanwhile_keeps_the_keys(cx: &mut TestAppContext) {
        let (chat, mut cx) = chat(cx);
        let cx = &mut cx;
        let rows = turns(0, 50, &[4]);
        let target = rows[9].clone();
        serve(cx, rows, None);
        frames(cx);
        let req = go(&chat, found(1, &["zebra"]), true, cx);
        cx.simulate_input("wait");
        answer(req, at(&target), cx);
        assert_eq!(bar(&chat, cx), Some(("zebra".into(), 1, false, true)));
        cx.simulate_input(" on");
        assert_eq!(chat.read_with(cx, |c, cx| c.draft_text(cx)), "wait on");
    }

    /// chasmd that doesn't answer doesn't leave the chat undrawn.
    #[gpui::test]
    fn the_transcript_draws_after_a_while_without_an_answer(cx: &mut TestAppContext) {
        let (chat, mut cx) = chat(cx);
        let cx = &mut cx;
        serve(cx, turns(0, 50, &[4]), None);
        frames(cx);
        go(&chat, found(1, &["zebra"]), true, cx);
        assert!(hidden(&chat, cx));
        cx.advance_clock(HIDDEN);
        frames(cx);
        assert!(!hidden(&chat, cx));
    }
}
