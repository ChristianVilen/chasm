//! Adding the text selected in a terminal to a chat's draft: which chat it
//! goes to, and getting it there.
//!
//! The chat is chosen once, as the terminal's menu opens or the command
//! runs, and the menu names it. One that is gone by the time the text is
//! read gets nothing, and neither does another in its place. The text waits
//! in [`ToChat`] until the chat shows and has its draft from chasmd.

use std::rc::Rc;

use chasm_model::{SessionId, TerminalId, TerminalSource};
use chasm_protocol::layout::Node;
use chasm_terminal_view::Missing;
use gpui::{App, Context, Task, Window};

use super::{AgentIntent, Shell};
use crate::chat::attachments::SelectedText;
use crate::sidebar::menu::AddTo;
use crate::sidebar::model::AgentRow;
use crate::workspace::{self, Selection};

const NOT_SELECTED: &str = "No text is selected in the terminal.";
const GONE: &str = "The selected text is no longer in the scrollback.";

/// Texts on their way to chats' drafts.
#[derive(Default)]
pub(super) struct ToChat {
    /// By the chat each waits for.
    waiting: Vec<(SessionId, SelectedText)>,
    /// Reads the selection, whose scrollback may have to be fetched.
    reading: Option<Task<()>>,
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

impl Shell {
    /// The chat that terminal `id`'s selection goes to: the one beside it in
    /// its tab, or under it for a popup, else the one used last in its
    /// worktree, else a new one there.
    pub(super) fn chat_beside(&self, id: TerminalId) -> AddTo {
        let popup = self.popup_shows(id);
        let tab = (self.tab.as_ref())
            .filter(|_| self.loose.is_none())
            .filter(|_| popup || self.terminal_pane_on_screen(id).is_some());
        let leaves = tab.map(|t| t.window.root.leaves()).unwrap_or_default();
        let under = self.loose.filter(|_| popup).and_then(Selection::agent);
        let beside = (leaves.into_iter())
            .filter_map(|(_, binding)| Selection::from(binding).agent())
            .chain(under)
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
            Some(chat) => AddTo::Chat {
                session: chat.id,
                title: chat.title.clone(),
            },
            None => AddTo::New(worktree),
        }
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
            return self.hint("The selection has no text.", cx);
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
                self.show(Selection::Agent(session), cx);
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
