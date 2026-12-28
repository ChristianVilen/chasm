//! An archived session's transcript, shown over the tabs to read: where a
//! link or a mention of the session leads. Nothing in it restores the
//! session, lists it in the sidebar or sends it a message.

use chasm_model::{SessionId, SessionMention};
use gpui::{
    AnyElement, Context, Div, Entity, KeyDownEvent, SharedString, Subscription, Window, div,
    prelude::*,
};

use super::Shell;
use crate::chat::{self, ChatView};
use crate::style::{self, Typed as _};

pub(super) struct Open {
    pub session: SessionId,
    pub chat: Entity<ChatView>,
    _events: Vec<Subscription>,
}

impl Shell {
    /// Shows the session `mention` names, at the turn it names: a live
    /// one as a click on its line would, an archived one read-only, each
    /// once its profile shows. `Err` says why there is nothing to show.
    pub(super) fn show_session_link(
        &mut self,
        mention: SessionMention,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(agent) = self.all.agent(mention.session) else {
            return Err("That session wasn't found.".to_owned());
        };
        if !agent.archived() {
            self.show_mentioned(mention, cx);
            return Ok(());
        }
        if !self.archive_elsewhere(mention, cx) {
            self.archive_wanted = Some(mention);
            cx.notify();
        }
        Ok(())
    }

    /// Shows the archived session asked for, once its profile shows and
    /// nothing covers the window.
    pub(super) fn open_wanted_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive_wanted.is_none() || self.switch_pending() || self.modal_open() {
            return;
        }
        let Some(mention) = self.archive_wanted.take() else {
            return;
        };
        if self.all.agent(mention.session).is_none() {
            return self.hint("That session wasn't found.", cx);
        }
        let chat = match &self.archive {
            Some(open) if open.session == mention.session => open.chat.clone(),
            _ => self.mount_archive(mention.session, window, cx),
        };
        if let Some(turn) = mention.turn {
            chat.update(cx, |chat, cx| chat.go_to_turn(turn, cx));
        }
        self.open_archived_message(mention.session, &chat, cx);
        window.focus(&chat.read(cx).transcript_focus(cx), cx);
        self.focus_selected = false;
        self.refresh_status(cx);
        // Opened in a frame: shown in the next.
        cx.defer_in(window, |_, _, cx| cx.notify());
    }

    fn mount_archive(
        &mut self,
        session: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ChatView> {
        self.traversal = None;
        self.commit_rename(cx);
        self.history = None;
        self.settings = None;
        self.diagnostics = None;
        self.usage = None;
        let links = Self::web_links(super::web_links::LinkFrom::Chat(session), cx);
        let host = self.host.clone();
        let chat = cx.new(|cx| {
            let mut chat = ChatView::new_for_host(host, session, chat::Mode::Suspended, window, cx);
            chat.set_web_links(links);
            chat.set_archived(cx);
            chat
        });
        let events = vec![
            cx.subscribe(&chat, |this, _, missing: &chat::TurnMissing, cx| {
                this.turn_missing(missing.0, cx);
            }),
            cx.subscribe(&chat, |this, _, show: &chat::ShowSending, cx| {
                this.show_sending(show, cx);
            }),
            cx.observe(&chat, |_, _, cx| cx.notify()),
        ];
        self.archive = Some(Open {
            session,
            chat: chat.clone(),
            _events: events,
        });
        chat
    }

    /// Says the turn a link or a mention asked for isn't in its session.
    pub(super) fn turn_missing(&mut self, turn: u32, cx: &mut Context<Self>) {
        let which = match turn {
            0 => "That turn".to_owned(),
            turn => format!("Turn {turn}"),
        };
        self.hint(format!("{which} wasn\u{2019}t found in this session."), cx);
    }

    /// The main area's page of the archived session shown.
    pub(super) fn archive_page(&self, open: &Open, cx: &mut Context<Self>) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let k = &event.keystroke;
                if k.key == "escape" && !k.modifiers.modified() {
                    cx.stop_propagation();
                    this.close_page(cx);
                }
            }))
            .child(self.archive_header(open.session))
            .child(div().flex_1().min_h_0().child(open.chat.clone()))
    }

    fn archive_header(&self, session: SessionId) -> AnyElement {
        let title = crate::sidebar::model::agent_name(self.all.agent(session));
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::r(32.))
            .px(style::space::S16)
            .border_b_1()
            .border_color(style::border())
            .ty(style::ty::LABEL)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(style::text())
                    .child(SharedString::from(title)),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(style::faint())
                    .child("Archived"),
            )
            .into_any_element()
    }
}
