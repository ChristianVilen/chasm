//! The button that runs a command of a reply in a terminal, which the chat's
//! host opens beside it.

use std::rc::Rc;

use chasm_markup_view::CodeRun;
use chasm_protocol::WorktreeRef;
use gpui::{Context, EventEmitter};

use super::ChatView;
use crate::icons::Icon;

/// The user has this command of a reply run in a terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunInTerminal {
    /// The chat's.
    pub worktree: WorktreeRef,
    pub command: String,
}

impl EventEmitter<RunInTerminal> for ChatView {}

impl ChatView {
    /// Has the commands in replies offer to run in a terminal, while the
    /// worktree they would run in is there. [`RunInTerminal`] asks for it.
    pub fn offer_to_run(&mut self) {
        self.offers_to_run = true;
    }

    pub(super) fn can_run(&self) -> bool {
        self.offers_to_run && !self.checkout_missing && self.worktree().is_some()
    }

    /// The button on a reply's commands.
    pub(super) fn code_run(&self, cx: &Context<Self>) -> Option<CodeRun> {
        let me = cx.weak_entity();
        self.can_run().then(|| CodeRun {
            icon: Icon::Play.path().into(),
            run: Rc::new(move |command, _, cx| {
                let command = command.to_owned();
                me.update(cx, |me, cx| {
                    if let Some(worktree) = me.worktree() {
                        cx.emit(RunInTerminal { worktree, command });
                    }
                })
                .ok();
            }),
        })
    }
}
