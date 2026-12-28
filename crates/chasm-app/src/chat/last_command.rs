//! Finding the last shell command the agent wrote in a reply, to copy it.
//!
//! It is in a block of [`markup::commands`], maybe far above the newest
//! reply. The earlier pages of the transcript load one after another until
//! one has it.

use chasm_model::{ItemBody, ItemStatus, ScopeId};
use chasm_protocol::TimelinePos;
use gpui::{ClipboardItem, Context, EventEmitter};

use super::ChatView;

/// A search for the last command, going on.
pub(super) struct Seek {
    /// The replies from here on have none.
    before: Option<TimelinePos>,
}

/// What [`ChatView::copy_last_command`] came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandSought {
    /// The command, now on the clipboard.
    Copied(String),
    /// The agent gave none in this chat.
    Missing,
    /// Earlier replies can't be read without chasmd.
    Unread,
}

impl EventEmitter<CommandSought> for ChatView {}

impl ChatView {
    /// Copies the last command the agent gave, as soon as it is found, and
    /// emits what came of it.
    pub fn copy_last_command(&mut self, cx: &mut Context<Self>) {
        self.seek = Some(Seek { before: None });
        self.seek_command(cx);
    }

    /// Goes on with [`Self::copy_last_command`], if it still searches, once
    /// the transcript or the connection changed.
    pub(super) fn seek_command(&mut self, cx: &mut Context<Self>) {
        let Some(seek) = &self.seek else {
            return;
        };
        let hub = self.hub.read(cx);
        let view = self.view(hub, &ScopeId::Main {});
        let found = view.and_then(|view| {
            let unread = view
                .rows
                .iter()
                .rev()
                .skip_while(|(pos, _)| seek.before.is_some_and(|before| **pos >= before));
            unread
                .filter_map(|(_, row)| match &row.item.body {
                    ItemBody::AssistantText { text, .. } => {
                        let streaming = row.item.status == ItemStatus::Streaming;
                        markup::commands::last_command(text, streaming)
                    }
                    _ => None,
                })
                .next()
        });
        let sought = match (found, view) {
            (Some(command), _) => {
                cx.write_clipboard(
                    gpui::ClipboardKind::Standard,
                    ClipboardItem::new_string(command.clone()),
                );
                CommandSought::Copied(command)
            }
            (None, Some(view)) if view.older.is_none() => CommandSought::Missing,
            _ if !hub.state().can_act() => CommandSought::Unread,
            (None, view) => {
                let before = view.map(|view| view.low());
                self.seek = Some(Seek { before });
                return self.load_older(&ScopeId::Main {}, cx);
            }
        };
        self.seek = None;
        cx.emit(sought);
    }
}
