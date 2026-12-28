//! Adding the text selected in a terminal to a chat's draft, or sending it
//! there: which chat it goes to, and getting it there.
//!
//! The chat is chosen once, as the terminal's menu opens or the command
//! runs, and the menu names it. One that is gone by the time the text is
//! read gets nothing, and neither does another in its place. The text waits
//! in [`ToChat`] until the chat shows and has its draft from chasmd.
//!
//! Text is sent only to a chat on screen, as a message of its own that
//! leaves the draft alone, and the terminal keeps the keys. It steers a
//! running turn or is queued as the composer's Enter would have it. The
//! selection goes once chasmd took the message.

use std::rc::Rc;

use chasm_model::{Attachment, SessionId, TerminalId, TerminalSource};
use chasm_protocol::ActResult;
use chasm_protocol::layout::Node;
use chasm_terminal_view::Missing;
use gpui::{
    App, AppContext as _, AsyncApp, Context, Entity, Focusable as _, SharedString, Task,
    WeakEntity, Window,
};

use super::{AgentIntent, Notice, Shell};
use crate::actions::Busy;
use crate::actions::draft::describe;
use crate::chat::ChatView;
use crate::chat::attachments::{self, Pending, SelectedText};
use crate::hosts::HostRegistry;
use crate::remote_files::Upload;
use crate::sidebar::menu::{AddTo, SendItem};
use crate::sidebar::model::AgentRow;
use crate::workspace::{self, Selection};
use crate::{keymap, prefix};

const NOT_SELECTED: &str = "No text is selected in the terminal.";
const GONE: &str = "The selected text is no longer in the scrollback.";
const NO_TEXT: &str = "The selection has no text.";
const UNDERWAY: &str = "The last selection is still being sent.";

/// Texts on their way to chats' drafts.
#[derive(Default)]
pub(super) struct ToChat {
    /// By the chat each waits for.
    waiting: Vec<(SessionId, SelectedText)>,
    /// Reads the selection, whose scrollback may have to be fetched.
    reading: Option<Task<()>>,
    /// Sends a selection, until chasmd has answered.
    sending: Option<Task<()>>,
}

/// What became of a selection that was to be sent.
enum Sent {
    /// chasmd has it, and it waits its turn if `queued`.
    Went { queued: bool },
    /// Only a part could be read, which isn't sent unasked.
    Part(Missing, String),
    /// Nothing went, for this reason.
    Not(String),
    /// There was nothing to send, as this says.
    Nothing(&'static str),
}

impl ToChat {
    pub(super) fn add(&mut self, session: SessionId, text: &SelectedText) {
        self.waiting.push((session, text.clone()));
    }

    /// Whether a text waits for `session`.
    pub(super) fn waits_for(&self, session: SessionId) -> bool {
        self.waiting.iter().any(|(id, _)| *id == session)
    }

    /// Drops what waits for chats not in `keep`.
    pub(super) fn retain(&mut self, keep: impl Fn(SessionId) -> bool) {
        self.waiting.retain(|(id, _)| keep(*id));
    }
}

/// The chat used last: the one selected last, or of those not selected
/// since the window opened, the one that was active last.
fn used_last<'a>(
    chats: impl Iterator<Item = &'a AgentRow>,
    used: impl Fn(SessionId) -> Option<usize>,
) -> Option<&'a AgentRow> {
    chats
        .filter(|a| !a.archived())
        .max_by_key(|a| (used(a.id), a.last_activity_ms))
}

fn to(chat: &AgentRow) -> AddTo {
    AddTo::Chat {
        session: chat.id,
        title: chat.title.clone(),
    }
}

/// Sends `text` to `chat` as the chip a draft makes of it, once its file is
/// where the chat's agent gets it. Gives whether it was queued, or why
/// chasmd doesn't have it.
async fn send(
    shell: &WeakEntity<Shell>,
    chat: &Entity<ChatView>,
    text: SelectedText,
    cx: &mut AsyncApp,
) -> Result<bool, String> {
    let quit = |_| "the window closed".to_owned();
    let paths = cx.update(|cx| attachments::paths(cx));
    let paths = paths.ok_or("there is nowhere to store the text")?;
    let made =
        cx.background_spawn(async move { attachments::import(&paths, Pending::Terminal(text)) });
    let made = vec![Upload::new(made.await?)];
    let there = shell.update(cx, |shell, cx| shell.actions.read(cx).upload(made, cx));
    let file = (there.map_err(quit)?.await.pop()).ok_or("the text didn't get there")??;
    let sent = shell.update(cx, |shell, cx| shell.send_file(chat, file, cx));
    let (queued, answered) = sent.map_err(quit)??;
    match answered.recv().await {
        Ok(ActResult::Done { .. }) => Ok(queued),
        Ok(ActResult::Rejected { reason }) => Err(describe(&reason)),
        Err(_) => Err("chasmd gave no answer".to_owned()),
    }
}

impl Shell {
    /// The chat that terminal `id`'s selection goes to: the one beside it in
    /// its tab, or under it for a popup, else the one used last in its
    /// worktree, else a new one there.
    pub(super) fn chat_beside(&self, id: TerminalId) -> AddTo {
        let tab = self.tab_of(id);
        let leaves = tab.map(|t| t.window.root.leaves()).unwrap_or_default();
        let beside = (leaves.into_iter())
            .filter_map(|(_, binding)| Selection::from(binding).agent())
            .chain(self.loose_under(id))
            .filter_map(|id| self.model.agent(id));
        let history = self.peers.navigation.borrow();
        let used = |id| history.used(self.host.id(), id);
        let own = (self.model.any_shell(id)).map(|shell| shell.worktree.clone());
        let worktree = own
            .filter(|w| workspace::listed(&self.model, w))
            .or_else(|| self.selected_worktree());
        let there = || {
            let worktree = worktree.as_ref()?;
            let chats = self.model.agents();
            let chats = chats.filter(|a| a.worktree.as_ref() == Some(worktree));
            used_last(chats, used)
        };
        match used_last(beside, used).or_else(there) {
            Some(chat) => to(chat),
            None => AddTo::New(worktree),
        }
    }

    /// The tab on screen that terminal `id` is in, or over as a popup.
    fn tab_of(&self, id: TerminalId) -> Option<&super::split::Tab> {
        (self.tab.as_ref())
            .filter(|_| self.loose.is_none())
            .filter(|_| self.popup_shows(id) || self.terminal_pane_on_screen(id).is_some())
    }

    /// The chat outside every tab that terminal `id` is over as a popup.
    fn loose_under(&self, id: TerminalId) -> Option<SessionId> {
        (self.loose.filter(|_| self.popup_shows(id))).and(self.chat_in_view())
    }

    /// The chat that terminal `id`'s selection is sent to: of those on
    /// screen beside it or under its popup, the one used last.
    fn chat_with(&self, id: TerminalId) -> Option<(&AgentRow, &Entity<ChatView>)> {
        if self.panes_covered() {
            return None;
        }
        let shown = self.tab_of(id).map(|tab| tab.visible()).unwrap_or_default();
        let mut chats: Vec<_> = (shown.into_iter())
            .filter_map(|(pane, binding)| {
                let agent = Selection::from(&binding).agent()?;
                Some((agent, self.slots.get(&pane)?.chat.as_ref()?))
            })
            .collect();
        chats.extend(self.loose_under(id).zip(self.loose_chat.as_ref()));
        let history = self.peers.navigation.borrow();
        let used = |id| history.used(self.host.id(), id);
        let rows = chats.iter().filter_map(|(id, _)| self.model.agent(*id));
        let row = used_last(rows, used)?;
        let (_, chat) = chats.iter().find(|(id, _)| *id == row.id)?;
        Some((row, chat))
    }

    fn popup_shows(&self, id: TerminalId) -> bool {
        let shown = self.popup.as_ref().and_then(|popup| popup.shown);
        shown.is_some_and(|(shown, _)| shown == id)
    }

    /// Whether `to` is still there to take text.
    pub(super) fn takes_text(&self, to: &AddTo) -> bool {
        match to {
            AddTo::Chat { session, .. } => {
                (self.model.agent(*session)).is_some_and(|a| !a.archived())
            }
            AddTo::New(_) => true,
        }
    }

    /// Why the selection of the terminal on screen can't be added to a chat.
    pub(super) fn selection_blocked(&self, cx: &App) -> Option<&'static str> {
        if !self.hub.read(cx).state().can_act() {
            return Some(super::commands::CHASMD_AWAY);
        }
        let Some(id) = self.shown_terminal() else {
            return Some("No terminal is selected.");
        };
        let selected = (self.terminals.get(&id))
            .is_some_and(|mounted| mounted.pane.read(cx).has_selection(cx));
        (!selected).then_some(NOT_SELECTED)
    }

    /// Adds the selection of the terminal on screen to the chat beside it,
    /// as its menu does.
    pub(super) fn add_shown_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(why) = self.selection_blocked(cx) {
            return self.hint(why, cx);
        }
        if let Some(id) = self.shown_terminal() {
            self.add_selection(id, self.chat_beside(id), cx);
        }
    }

    /// Whether the key that sends a selection has one to send: the terminal
    /// on screen has the keys, and text is selected in it.
    pub(super) fn send_key_applies(&self, window: &Window, cx: &App) -> bool {
        let mounted = (self.shown_terminal()).and_then(|id| self.terminals.get(&id));
        mounted.is_some_and(|mounted| {
            let pane = mounted.pane.read(cx);
            pane.has_selection(cx) && pane.focus_handle(cx).is_focused(window)
        })
    }

    /// Why the selection of the terminal on screen can't be sent to the chat
    /// in view, or added to another without one.
    pub(super) fn send_blocked(&self, cx: &App) -> Option<SharedString> {
        if !self.hub.read(cx).state().can_act() {
            return Some(format!("{} Nothing can be sent now.", self.away(cx)).into());
        }
        if let Some(why) = self.selection_blocked(cx) {
            return Some(why.into());
        }
        let (row, chat) = self.chat_with(self.shown_terminal()?)?;
        let why = chat.read(cx).refuses_message(cx)?;
        Some(format!("{} takes no message now. {why}", to(row).name()).into())
    }

    fn away(&self, cx: &App) -> String {
        let hosts = HostRegistry::try_global(cx).filter(|_| !self.host.id().is_local());
        match hosts {
            Some(hosts) => {
                let name = hosts.read(cx).host_display_name(self.host.id()).to_owned();
                format!("{name} isn't connected.")
            }
            None => "chasmd isn't connected.".to_owned(),
        }
    }

    /// The item that sends terminal `id`'s selection to `to`, its menu's
    /// chat; `None` unless that is the chat in view.
    pub(super) fn menu_send(&self, id: TerminalId, to: &AddTo, cx: &App) -> Option<SendItem> {
        let AddTo::Chat { session, .. } = to else {
            return None;
        };
        let (_, chat) = (self.chat_with(id)).filter(|(row, _)| row.id == *session)?;
        Some(SendItem {
            key: keymap::direct_shortcut(prefix::Cmd::TerminalSendToChat, cx),
            enabled: self.hub.read(cx).state().can_act()
                && chat.read(cx).refuses_message(cx).is_none(),
        })
    }

    /// Sends the selection of the terminal on screen to the chat in view, or
    /// without one adds it to a chat as [`Self::add_shown_selection`] does.
    pub(super) fn send_shown_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(why) = self.send_blocked(cx) {
            return self.hint(why, cx);
        }
        let Some(id) = self.shown_terminal() else {
            return;
        };
        match self.chat_with(id).map(|(row, _)| row.id) {
            Some(session) => self.send_selection(id, session, cx),
            None => self.add_selection(id, self.chat_beside(id), cx),
        }
    }

    /// Sends terminal `id`'s selection to `session`, a chat in view, as a
    /// message of its own.
    pub(super) fn send_selection(
        &mut self,
        id: TerminalId,
        session: SessionId,
        cx: &mut Context<Self>,
    ) {
        if self.to_chat.sending.is_some() {
            return self.hint(UNDERWAY, cx);
        }
        let in_view = self.chat_with(id).filter(|(row, _)| row.id == session);
        let Some((row, chat)) = in_view else {
            return self.hint("The chat is no longer on screen. Nothing was sent.", cx);
        };
        let (to, chat) = (to(row), chat.clone());
        let Some(pane) = self.terminals.get(&id).map(|mounted| mounted.pane.clone()) else {
            return;
        };
        let selection = pane.read(cx).selection(cx);
        let text = pane.update(cx, |pane, cx| pane.selected_text(cx));
        let (Some(selection), Some(text)) = (selection, text) else {
            return self.hint(NOT_SELECTED, cx);
        };
        let from = self.terminal_source(id);
        self.notice = None;
        self.to_chat.sending = Some(cx.spawn(async move |this, cx| {
            let sent = match text.recv().await {
                Ok(taken) => match taken.missing {
                    Some(Missing::All) => Sent::Nothing(GONE),
                    Some(missing) => Sent::Part(missing, taken.text),
                    None if taken.text.trim().is_empty() => Sent::Nothing(NO_TEXT),
                    None => {
                        let text = SelectedText {
                            text: taken.text,
                            from: from.clone(),
                        };
                        match send(&this, &chat, text, cx).await {
                            Ok(queued) => Sent::Went { queued },
                            Err(why) => Sent::Not(why),
                        }
                    }
                },
                Err(_) => Sent::Nothing(GONE),
            };
            let _ = this.update(cx, |this, cx| {
                this.to_chat.sending = None;
                let name = to.name();
                match sent {
                    Sent::Went { queued } => {
                        pane.update(cx, |pane, cx| pane.deselect(&selection, cx));
                        let went = if queued { "Queued for" } else { "Sent to" };
                        this.toast(format!("{went} {name}"), None, cx);
                    }
                    Sent::Part(missing, text) => {
                        let done = format!("added to the draft of {name}, not sent");
                        this.say_missing(missing, &done, cx);
                        this.add_text(id, SelectedText { text, from }, to, cx);
                    }
                    Sent::Not(why) => {
                        let why = why.trim_end_matches('.');
                        this.notice = Some(Notice::Failed(format!("Not sent to {name}: {why}.")));
                        cx.notify();
                    }
                    Sent::Nothing(why) => this.hint(why, cx),
                }
            });
        }));
    }

    /// Sends `text`, stored as `file`, to `chat`. Gives whether it is queued,
    /// and chasmd's answer once that comes.
    fn send_file(
        &mut self,
        chat: &Entity<ChatView>,
        file: Attachment,
        cx: &mut Context<Self>,
    ) -> Result<(bool, async_channel::Receiver<ActResult>), String> {
        let session = chat.read(cx).session();
        if (self.model.agent(session)).is_none_or(|row| row.archived()) {
            return Err("the chat was closed".to_owned());
        }
        if let Some(why) = chat.read(cx).refuses_message(cx) {
            return Err(why);
        }
        let mode = chat.read(cx).enter_mode(cx);
        let id = self.actions.update(cx, |actions, cx| {
            let (what, files) = (Busy::Output(session), vec![file]);
            actions.send_prompt(what, String::new(), files, mode, cx)
        });
        let id = id.ok_or_else(|| self.away(cx))?;
        let queued = chat.read(cx).queues(id, cx);
        let (answer, answered) = async_channel::bounded(1);
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.on_acked(id, me, move |_: &mut Self, _, result, _| {
                let _ = answer.try_send(result);
            })
        });
        chat.update(cx, |chat, cx| chat.follow_sent(cx));
        Ok((queued, answered))
    }

    /// Adds terminal `id`'s selection to the draft of `to`, once its rows
    /// are read, and shows that chat.
    pub(super) fn add_selection(&mut self, id: TerminalId, to: AddTo, cx: &mut Context<Self>) {
        let Some(mounted) = self.terminals.get(&id) else {
            return;
        };
        let pane = mounted.pane.clone();
        let Some(text) = pane.update(cx, |pane, cx| pane.selected_text(cx)) else {
            return self.hint(NOT_SELECTED, cx);
        };
        let from = self.terminal_source(id);
        self.to_chat.reading = Some(cx.spawn(async move |this, cx| {
            let text = text.recv().await;
            let _ = this.update(cx, |this, cx| match text {
                Ok(taken) => {
                    if let Some(missing) = taken.missing {
                        this.say_missing(missing, "added", cx);
                    }
                    if taken.missing != Some(Missing::All) {
                        let text = taken.text;
                        this.add_text(id, SelectedText { text, from }, to, cx);
                    }
                }
                Err(_) => this.say_missing(Missing::All, "added", cx),
            });
        }));
    }

    /// Says which lines of a terminal's selection weren't `done` ("added",
    /// "copied"), as they are gone.
    pub(super) fn say_missing(&mut self, missing: Missing, done: &str, cx: &mut Context<Self>) {
        let why = match missing {
            Missing::All => return self.hint(GONE, cx),
            Missing::Ended => "The terminal ended: only its last lines were",
            Missing::Scrolled => "Older lines left the scrollback: only the last ones were",
        };
        self.toast(format!("{why} {done}."), None, cx);
    }

    /// Terminal `id` as its output names it: by its command popup's
    /// title, else its pane's name, else its tab's if it has that to itself,
    /// else what the sidebar calls it.
    fn terminal_source(&self, id: TerminalId) -> TerminalSource {
        let row = self.model.any_shell(id);
        let named = (self.tab.as_ref())
            .zip(self.terminal_pane_on_screen(id))
            .and_then(|(tab, pane)| {
                let window = &tab.window;
                let alone = matches!(window.root, Node::Leaf { .. });
                let tab_name = window.name.as_deref().filter(|_| alone);
                window.root.pane_name(pane).or(tab_name)
            });
        let command = (self.popup.as_ref())
            .filter(|_| self.popup_shows(id))
            .and_then(|popup| popup.command.as_ref())
            .map(|command| command.name.as_str());
        let name = (command.or(named))
            .or(row.map(|r| r.name()))
            .unwrap_or_default();
        let dir = row.map(|r| r.cwd.as_ref().unwrap_or(&r.worktree.path));
        TerminalSource::new(name, dir.map_or("", String::as_str))
    }

    /// Adds `text`, selected in terminal `id`, to the draft of `to`.
    fn add_text(&mut self, id: TerminalId, text: SelectedText, to: AddTo, cx: &mut Context<Self>) {
        if text.text.trim().is_empty() {
            return self.hint(NO_TEXT, cx);
        }
        if !self.takes_text(&to) {
            let text = format!("{} was closed. Nothing was added.", to.name());
            return self.toast(text, None, cx);
        }
        // A command still running in a popup would end with it: the chat
        // takes the text once that is done.
        let popup = self.popup.as_ref().filter(|_| self.popup_shows(id));
        let ends = |popup: &super::Popup| popup.command.as_ref().is_none_or(|c| c.failed.is_some());
        match popup.map(ends) {
            Some(true) => self.hide_popup(cx),
            Some(false) => self.toast(format!("Added to {}", to.name()), None, cx),
            None => {}
        }
        self.uncover_panes(cx);
        match to {
            AddTo::Chat { session, .. } => {
                self.to_chat.add(session, &text);
                self.show_chat(session, cx);
            }
            AddTo::New(worktree) => {
                let intent = AgentIntent::Attach(Rc::new(text));
                match worktree {
                    Some(worktree) => self.place_agent_with_intent(worktree, intent, cx),
                    None => self.new_agent_with_intent(intent, cx),
                }
            }
        }
    }

    /// Puts the texts that wait for the selected chat in its draft, and
    /// gives its composer the keys.
    pub(super) fn fill_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.to_chat.waiting.is_empty() || self.panes_covered() {
            return;
        }
        let Some(chat) = self.selected_chat().cloned() else {
            return;
        };
        let session = chat.read(cx).session();
        let texts: Vec<SelectedText> = (self.to_chat.waiting.iter())
            .filter(|(id, _)| *id == session)
            .map(|(_, text)| text.clone())
            .collect();
        if texts.is_empty() {
            return;
        }
        match chat.update(cx, |chat, cx| chat.take_terminal_texts(&texts, cx)) {
            Ok(false) => return,
            Ok(true) => {
                // What is typed for it on its way goes in after the text, and
                // hands over the keys then.
                if self.typing_ahead() {
                    cx.notify();
                } else {
                    chat.update(cx, |chat, cx| chat.focus_composer(window, cx));
                    self.focus_selected = false;
                }
            }
            Err(why) => self.toast(why.why(), None, cx),
        }
        self.to_chat.waiting.retain(|(id, _)| *id != session);
    }
}

#[cfg(test)]
#[path = "terminal_to_chat_tests.rs"]
mod tests;
