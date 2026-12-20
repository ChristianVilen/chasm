//! Links to a turn of the chat, `chasm://session/<id>#<turn>` in the
//! channel's scheme ([`crate::links`]): the right-click
//! menu of a prompt or reply copies one, and a chip of one, clicked in
//! another chat, shows this one scrolled to the turn. The same menu, opened
//! on a quote, also copies the quote's markdown.
//!
//! A turn is numbered as [`chasm_model::SessionMention`] says: by its
//! prompt's place among the main conversation's prompts, as the minimap
//! counts them, those on pages not loaded yet included. Until those are
//! listed, a row has no number and its menu doesn't open.

use chasm_model::{ActionId, ItemBody, ScopeId, SessionMention};
use chasm_ui::menu::{MenuItem, anchored_menu, menu_panel};
use gpui::{
    AnyElement, App, ClipboardItem, Context, MouseButton, MouseDownEvent, Pixels, Point,
    SharedString, Window, div, prelude::*,
};

use super::ChatView;
use super::model::RowKey;
use super::session_mention::Excerpts;

/// The menu of a prompt or reply, open at a point, with the link and the
/// quote it copies.
pub(super) struct LinkMenu {
    at: Point<Pixels>,
    /// `None` until the turn is counted.
    link: Option<SessionMention>,
    /// The markdown of the quote the menu opened on.
    quote: Option<SharedString>,
}

const COPY_QUOTE: &str = "Copy quote";
const COPY_LINK: &str = "Copy message link";

#[derive(Clone, Copy)]
enum Pick {
    Quote,
    Link,
}

/// Asks the shell to say a message link was copied.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = chat, no_json)]
pub struct MessageLinkCopied;

/// Asks the shell to say a quote was copied.
#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = chat, no_json)]
pub struct QuoteCopied;

impl ChatView {
    /// The turn of row `ix` of the transcript, counting from 1, if it is
    /// a prompt or a reply of the main conversation and the prompts before
    /// it are all counted.
    pub(super) fn turn_at(&self, ix: usize, cx: &App) -> Option<u32> {
        let row = self.rows.get(ix)?;
        let (RowKey::Item(ScopeId::Main {}, id) | RowKey::Part(ScopeId::Main {}, id, _)) = &row.key
        else {
            return None;
        };
        let view = self.view(self.hub.read(cx), &ScopeId::Main {})?;
        let body = &view.get(id)?.item.body;
        if !matches!(
            body,
            ItemBody::UserMessage { .. } | ItemBody::AssistantText { .. }
        ) || !self.minimap.counted(view.older)
        {
            return None;
        }
        let before = self.minimap.prompts.partition_point(|&p| p <= ix);
        u32::try_from(self.minimap.earlier.len() + before)
            .ok()
            .filter(|n| *n > 0)
    }

    /// The start of the prompt of `turn`, counting from 1, as the
    /// minimap knows it.
    fn turn_excerpt(&self, turn: u32, cx: &App) -> Option<String> {
        let k = (turn as usize).checked_sub(1)?;
        let earlier = &self.minimap.earlier;
        if let Some(p) = earlier.get(k) {
            return Some(p.text.clone());
        }
        let row = *self.minimap.prompts.get(k - earlier.len())?;
        let RowKey::Item(_, id) = &self.rows.get(row)?.key else {
            return None;
        };
        let view = self.view(self.hub.read(cx), &ScopeId::Main {})?;
        match &view.get(id)?.item.body {
            ItemBody::UserMessage {
                text, attachments, ..
            } => Some(chasm_model::async_questions::shown_with(text, attachments).into_owned()),
            _ => None,
        }
    }

    /// Row `ix` of the transcript, with the menu of a prompt or reply on a
    /// right-click.
    pub(super) fn linkable_row(
        &self,
        ix: usize,
        row: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let linkable = matches!(
            self.rows.get(ix).map(|r| &r.key),
            Some(RowKey::Item(ScopeId::Main {}, _) | RowKey::Part(ScopeId::Main {}, _, _))
        );
        if !linkable || self.mode != super::Mode::Active {
            return row;
        }
        div()
            .w_full()
            .debug_selector(move || format!("message-row-{ix}"))
            .child(row)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event, window, cx| {
                    this.link_menu_at(ix, event, window, cx)
                }),
            )
            .into_any_element()
    }

    /// Opens the menu of the prompt or reply on row `ix` where `event`
    /// pressed, unless the selection's menu opens there.
    fn link_menu_at(
        &mut self,
        ix: usize,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quote_menu_takes(event.position, cx) {
            return;
        }
        let link = (self.turn_at(ix, cx)).map(|turn| SessionMention::turn(self.session, turn));
        let quote = chasm_markup_view::pressed_quote(event.position, cx);
        if link.is_none() && quote.is_none() {
            return;
        }
        cx.stop_propagation();
        self.link_menu = Some(LinkMenu {
            at: event.position,
            link,
            quote,
        });
        cx.notify();
    }

    /// The menu of a prompt or reply, while open.
    pub(super) fn render_link_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.link_menu.as_ref()?;
        let items: Vec<_> = [
            menu.quote
                .as_ref()
                .map(|_| MenuItem::action(COPY_QUOTE, Pick::Quote)),
            menu.link
                .as_ref()
                .map(|_| MenuItem::action(COPY_LINK, Pick::Link)),
        ]
        .into_iter()
        .flatten()
        .collect();
        let pick = cx.entity().downgrade();
        let dismiss = pick.clone();
        Some(
            anchored_menu(menu_panel(
                &items,
                move |picked, window, cx| {
                    pick.update(cx, |this, cx| match picked {
                        Pick::Quote => this.copy_menu_quote(window, cx),
                        Pick::Link => this.copy_message_link(window, cx),
                    })
                    .ok();
                },
                move |_, cx| {
                    dismiss
                        .update(cx, |this, cx| {
                            this.link_menu = None;
                            cx.notify();
                        })
                        .ok();
                },
            ))
            .id("message-link-menu")
            .position(menu.at)
            .priority(2)
            .into_any_element(),
        )
    }

    /// Copies the open menu's link, and notes the start of its turn's
    /// prompt for the chip it makes.
    fn copy_message_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self.link_menu.take().and_then(|m| m.link) else {
            return;
        };
        if let Some(turn) = link.turn
            && let Some(excerpt) = self.turn_excerpt(turn, cx)
        {
            let host = self.hub.read(cx).host().clone();
            Excerpts::tell_for(&host, link.session, turn, excerpt, cx);
        }
        cx.write_to_clipboard(ClipboardItem::new_string(crate::links::session(link)));
        window.dispatch_action(Box::new(MessageLinkCopied), cx);
        cx.notify();
    }

    /// Copies the markdown of the quote the open menu is on.
    fn copy_menu_quote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(quote) = self.link_menu.take().and_then(|m| m.quote) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(quote.to_string()));
        window.dispatch_action(Box::new(QuoteCopied), cx);
        cx.notify();
    }

    /// Scrolls to `turn`, once the transcript has loaded and its prompts
    /// are counted.
    pub(crate) fn go_to_turn(&mut self, turn: impl Into<TurnAt>, cx: &mut Context<Self>) {
        self.sought = None;
        self.minimap.turn = Some(turn.into());
        self.invalidate(cx);
    }

    /// Which turn the prompt `action`, titled `title`, started, counting
    /// from 1; none while the prompts aren't all counted or if it can't be
    /// told. Of a prompt on a page not loaded only the text is known.
    pub(crate) fn number_of(&self, action: ActionId, title: &str, cx: &App) -> Option<u32> {
        let view = self.view(self.hub.read(cx), &ScopeId::Main {})?;
        if !self.minimap.counted(view.older) {
            return None;
        }
        let earlier = &self.minimap.earlier;
        let loaded = self.minimap.prompts.iter().position(|&row| {
            let RowKey::Item(_, id) = &self.rows[row].key else {
                return false;
            };
            view.get(id).is_some_and(|t| {
                matches!(&t.item.body, ItemBody::UserMessage { action: Some(a), .. } if *a == action)
            })
        });
        let k = loaded.map(|k| earlier.len() + k).or_else(|| {
            let mut alike = (earlier.iter().enumerate()).filter(|(_, p)| {
                chasm_model::prompt_title_with(&p.text, &p.attachments).as_deref() == Some(title)
            });
            let (k, _) = alike.next()?;
            alike.next().is_none().then_some(k)
        })?;
        Some(k as u32 + 1)
    }

    /// Goes on with [`Self::go_to_turn`]: to the turn once the prompts are
    /// counted; nowhere, saying so, if the chat has no such turn.
    pub(super) fn resume_turn(&mut self, cx: &mut Context<Self>) {
        let Some(turn) = self.minimap.turn.clone() else {
            return;
        };
        let older = match self.view(self.hub.read(cx), &ScopeId::Main {}) {
            Some(view) => view.older,
            None => return,
        };
        if !self.minimap.counted(older) {
            return;
        }
        self.minimap.turn = None;
        let turn = match &turn {
            TurnAt::Number(turn) => *turn,
            TurnAt::Prompt(action, title) => self.number_of(*action, title, cx).unwrap_or(0),
        };
        let k = (turn as usize).saturating_sub(1);
        if turn > 0 && k < self.minimap.len() {
            self.go_to_prompt(k, cx);
        } else {
            cx.emit(super::TurnMissing(turn));
        }
    }

    /// Whether a turn [`Self::go_to_turn`] asked for waits for the prompts
    /// to be counted, or for the page that holds it.
    pub(crate) fn turn_pending(&self) -> bool {
        self.minimap.turn.is_some() || self.jumping()
    }
}

/// A turn of a chat to go to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TurnAt {
    /// Counting from 1.
    Number(u32),
    /// The one this prompt, of this title, started.
    Prompt(ActionId, String),
}

impl From<u32> for TurnAt {
    fn from(turn: u32) -> Self {
        Self::Number(turn)
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{ChasmSource, ItemBody, ItemId, ItemStatus, PromptSource};
    use chasm_protocol::{FetchBody, PromptSummary, TimelinePos, TimelineRow};
    use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};

    use super::super::find::tests::{frames, in_view, prompt, serve, turns};
    use super::super::tests::{live, mount_split, reply, serve_live, session};
    use super::*;

    /// A prompt a recurring heartbeat sent, at `pos`.
    fn wake(pos: u64, run: u32) -> TimelineRow {
        let mut row = prompt(pos, &format!("Wake {run}"));
        if let ItemBody::UserMessage { source, .. } = &mut row.item.body {
            *source = Some(PromptSource::Chasm {
                reason: ChasmSource::Heartbeat {
                    id: "hb1".into(),
                    name: Some("ci".into()),
                    once: false,
                    run,
                    reports: Vec::new(),
                },
            });
        }
        row
    }

    /// The rows of the main transcript that draw the item at `pos`.
    fn rows_of(chat: &Entity<ChatView>, pos: u64, cx: &mut VisualTestContext) -> Vec<usize> {
        let ids = [ItemId::user(&format!("i{pos}")), reply_id(pos)];
        chat.read_with(cx, |c, _| {
            (c.rows.iter().enumerate())
                .filter(|(_, r)| match &r.key {
                    RowKey::Item(ScopeId::Main {}, id) | RowKey::Part(ScopeId::Main {}, id, _) => {
                        ids.contains(id)
                    }
                    _ => false,
                })
                .map(|(ix, _)| ix)
                .collect()
        })
    }

    fn reply_id(pos: u64) -> ItemId {
        reply(pos, "", ItemStatus::Complete).item.id
    }

    fn turn_at(chat: &Entity<ChatView>, ix: usize, cx: &mut VisualTestContext) -> Option<u32> {
        chat.read_with(cx, |c, cx| c.turn_at(ix, cx))
    }

    /// The earlier page's prompts, as chasmd lists them: turns `0..n` of
    /// [`turns`].
    fn listed(n: u64) -> Vec<PromptSummary> {
        (0..n)
            .map(|t| PromptSummary {
                id: ItemId::user(&format!("i{}", t * 2)),
                pos: TimelinePos(t * 2),
                text: format!("Question {t}"),
                at_ms: 0,
                reply_ms: None,
                attachments: Vec::new(),
                rewindable: false,
            })
            .collect()
    }

    /// A turn is its prompt's place among all the session's prompts: those
    /// on pages not loaded count once chasmd lists them, and a reply, in
    /// each of its parts, is in its prompt's turn. A heartbeat's wake is a
    /// turn as any prompt is.
    #[gpui::test]
    fn a_rows_turn_counts_every_prompt_before_it(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut rows = turns(10, 13, &[]);
        rows.push(wake(26, 1));
        rows.push(reply(27, "Still green.", ItemStatus::Complete));
        rows.push(prompt(28, "And now?"));
        serve(cx, rows, Some(20));
        frames(cx);
        let chat = chats[0].clone();
        let question_10 = rows_of(&chat, 20, cx)[0];
        // Until the earlier prompts are counted, no row has a turn.
        assert_eq!(turn_at(&chat, question_10, cx), None);
        let (req, _) = chat.read_with(cx, |c, _| c.minimap.asking().zip(Some(())).unwrap());
        let body = Ok(FetchBody::SessionPrompts {
            prompts: listed(10),
        });
        chat.update(cx, |c, cx| {
            c.earlier_listed(&crate::sync::Fetched { req, body }, cx)
        });
        frames(cx);
        assert_eq!(turn_at(&chat, question_10, cx), Some(11));
        // The reply's parts are rows of their own, all in its turn.
        let answer_10 = rows_of(&chat, 21, cx);
        assert!(answer_10.len() > 1, "{answer_10:?}");
        for ix in answer_10 {
            assert_eq!(turn_at(&chat, ix, cx), Some(11));
        }
        assert_eq!(turn_at(&chat, rows_of(&chat, 26, cx)[0], cx), Some(14));
        assert_eq!(turn_at(&chat, rows_of(&chat, 27, cx)[0], cx), Some(14));
        assert_eq!(turn_at(&chat, rows_of(&chat, 28, cx)[0], cx), Some(15));
        // Their count is the minimap's.
        assert_eq!(chat.read_with(cx, |c, _| c.minimap.len()), 15);
    }

    /// A right-click on a reply copies the link to its turn; a jump to
    /// that turn shows its prompt.
    #[gpui::test]
    fn a_replys_menu_copies_its_turns_link_and_a_jump_shows_it(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        serve(cx, turns(0, 30, &[]), None);
        frames(cx);
        let chat = chats[0].clone();
        let none = Modifiers::none();
        let last_reply = rows_of(&chat, 59, cx)[0];
        let at = cx
            .debug_bounds(format!("message-row-{last_reply}").leak())
            .expect("the reply is painted")
            .center();
        cx.simulate_mouse_down(at, MouseButton::Right, none);
        cx.simulate_mouse_up(at, MouseButton::Right, none);
        frames(cx);
        assert!(chat.read_with(cx, |c, _| c.link_menu.is_some()));
        let item = cx.debug_bounds("menu-item-0").unwrap();
        cx.simulate_click(item.center(), none);
        frames(cx);
        let copied = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied, Some(format!("chasm://session/{}#30", session(1))));
        assert!(chat.read_with(cx, |c, _| c.link_menu.is_none()));
        // Its chip's tooltip has the start of the turn's prompt.
        let excerpt = cx.update(|_, cx| Excerpts::of(session(1), 30, cx));
        assert_eq!(excerpt.as_deref(), Some("Question 29"));

        let question_2 = rows_of(&chat, 4, cx)[0];
        assert!(!in_view(&chat, question_2, cx));
        chat.update(cx, |c, cx| c.go_to_turn(3, cx));
        frames(cx);
        assert!(in_view(&chat, question_2, cx));
        assert!(chat.read_with(cx, |c, _| c.minimap.turn.is_none()));

        // A turn the session lacks is reported, and the transcript stays.
        let missing = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = missing.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&chat, move |_, e: &super::super::TurnMissing, _| {
                seen.borrow_mut().push(e.0)
            })
        });
        chat.update(cx, |c, cx| c.go_to_turn(42, cx));
        frames(cx);
        assert_eq!(*missing.borrow(), [42]);
        assert!(in_view(&chat, question_2, cx));
        assert!(chat.read_with(cx, |c, _| !c.turn_pending()));
    }

    /// A right-click on a quote in a reply offers its markdown first.
    #[gpui::test]
    fn a_quotes_menu_copies_its_markdown(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let text = "Send this:\n\n> Hi, see `x` and\n> [docs](https://example.com).\n\nDone.";
        serve(
            cx,
            vec![
                prompt(0, "Question 0"),
                reply(1, text, chasm_model::ItemStatus::Complete),
            ],
            None,
        );
        frames(cx);
        let chat = chats[0].clone();
        let none = Modifiers::none();
        let at = cx.debug_bounds("quote").expect("the quote").center();
        cx.simulate_mouse_down(at, MouseButton::Right, none);
        cx.simulate_mouse_up(at, MouseButton::Right, none);
        frames(cx);
        let item = cx.debug_bounds("menu-item-0").unwrap();
        cx.simulate_click(item.center(), none);
        frames(cx);
        let copied = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(
            copied.as_deref(),
            Some("Hi, see `x` and\n[docs](https://example.com).")
        );
        assert!(chat.read_with(cx, |c, _| c.link_menu.is_none()));

        // Outside the quote the menu only links.
        let after = rows_of(&chat, 1, cx).last().copied().unwrap();
        let at = cx
            .debug_bounds(format!("message-row-{after}").leak())
            .unwrap()
            .center();
        cx.simulate_mouse_down(at, MouseButton::Right, none);
        cx.simulate_mouse_up(at, MouseButton::Right, none);
        frames(cx);
        assert!(cx.debug_bounds("menu-item-0").is_some());
        assert!(cx.debug_bounds("menu-item-1").is_none());
        let menu = chat.read_with(cx, |c, _| {
            c.link_menu
                .as_ref()
                .map(|m| (m.quote.clone(), m.link.is_some()))
        });
        assert_eq!(menu, Some((None, true)));
    }
}
