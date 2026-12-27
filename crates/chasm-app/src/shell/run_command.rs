//! "Run in terminal" on a command in a chat: a split beside the chat runs
//! it in a shell of the user's.
//!
//! The first goes right of the chat. The next one from the same chat runs in
//! a split that an earlier one opened if its shell waits at its prompt with
//! nothing typed, else in a new split below. Only the shim can say that and
//! type before it changes ([`TerminalPane::run`]), so each such split of the
//! chat is asked in turn, the newest first. Where it can't tell, the command
//! goes to a new shell, which is known to have run nothing.

use std::collections::HashMap;
use std::time::Duration;

use chasm_model::{PaneId, SessionId, TerminalId, WindowId};
use chasm_protocol::layout::{Axis, Binding, LayoutAction, PlaceResource, Placement, Side};
use chasm_protocol::{TerminalLifecycle, WorktreeRef};
use chasm_terminal_view::Ran;
use gpui::{App, Context};

use super::{Notice, Shell};
use crate::chat::RunInTerminal;
use crate::workspace;

/// A command from `session`'s chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Command {
    pub session: SessionId,
    /// The one whose tabs have the chat.
    pub worktree: WorktreeRef,
    pub text: String,
}

/// A command a terminal was asked to run.
struct Asked {
    command: Command,
    /// The other splits to ask if it doesn't, the next one last; `None` for
    /// a new shell, which is the last resort.
    others: Option<Vec<TerminalId>>,
}

/// The splits that commands from chats run in.
#[derive(Default)]
pub(super) struct RunSplits {
    /// By chat, the newest last.
    opened: HashMap<SessionId, Vec<TerminalId>>,
    asked: HashMap<TerminalId, Asked>,
}

impl RunSplits {
    /// `terminal` opened for `command`, which it runs once it can.
    pub(super) fn opened(&mut self, terminal: TerminalId, command: Command) {
        let of = self.opened.entry(command.session).or_default();
        of.push(terminal);
        let others = None;
        self.asked.insert(terminal, Asked { command, others });
    }

    /// The command `terminal` was asked to run and hasn't answered for.
    #[cfg(test)]
    pub(super) fn waits(&self, terminal: TerminalId) -> Option<&Command> {
        self.asked.get(&terminal).map(|asked| &asked.command)
    }

    /// Forgets the terminals that `keep` says are gone.
    pub(super) fn retain(&mut self, keep: impl Fn(TerminalId) -> bool) {
        self.asked.retain(|id, _| keep(*id));
        self.opened.retain(|_, splits| {
            splits.retain(|id| keep(*id));
            !splits.is_empty()
        });
    }
}

impl Shell {
    /// Runs `run` in a split beside `session`'s chat, which it is from.
    pub(super) fn run_in_terminal(
        &mut self,
        session: SessionId,
        run: &RunInTerminal,
        cx: &mut Context<Self>,
    ) {
        if !self.lists_current(cx) {
            return;
        }
        let worktree = (self.model.agent(session)).and_then(|agent| agent.worktree.clone());
        let command = Command {
            session,
            worktree: worktree.unwrap_or_else(|| run.worktree.clone()),
            text: run.command.clone(),
        };
        let splits = self.run_splits_beside(&command, cx);
        self.ask_to_run(command, splits, cx);
    }

    /// The tab and pane that show `binding` in `worktree`.
    fn pane_of(
        &self,
        worktree: &WorktreeRef,
        binding: &Binding,
        cx: &App,
    ) -> Option<(WindowId, PaneId)> {
        self.layout_of(worktree, cx)?.find(binding)
    }

    /// The splits opened for commands of the chat `command` is from that are
    /// in its tab still, the newest last.
    fn run_splits_beside(&self, command: &Command, cx: &App) -> Vec<TerminalId> {
        let (session, worktree) = (command.session, &command.worktree);
        let chat = self.pane_of(worktree, &Binding::Agent { session }, cx);
        let Some((tab, _)) = chat else {
            return Vec::new();
        };
        let splits = self.run_splits.opened.get(&session);
        (splits.into_iter().flatten().copied())
            .filter(|terminal| {
                let binding = Binding::Terminal {
                    terminal: *terminal,
                };
                self.pane_of(worktree, &binding, cx)
                    .is_some_and(|(window, _)| window == tab)
            })
            .collect()
    }

    /// Has the last of `splits` run `command` that can, or a new one.
    fn ask_to_run(
        &mut self,
        command: Command,
        mut splits: Vec<TerminalId>,
        cx: &mut Context<Self>,
    ) {
        while let Some(terminal) = splits.pop() {
            let running = (self.model.shell(terminal))
                .filter(|row| row.lifecycle == TerminalLifecycle::Running {})
                .map(|row| row.run);
            let Some(mounted) = self.terminals.get(&terminal) else {
                continue;
            };
            if Some(mounted.run) != running || self.run_splits.asked.contains_key(&terminal) {
                continue;
            }
            let text = command.text.clone();
            let pane = mounted.pane.clone();
            if pane.update(cx, |pane, cx| pane.run(text, Duration::ZERO, cx)) {
                let others = Some(splits);
                (self.run_splits.asked).insert(terminal, Asked { command, others });
                return;
            }
        }
        self.run_in_new_split(command, cx);
    }

    fn run_in_new_split(&mut self, command: Command, cx: &mut Context<Self>) {
        let session = command.session;
        let worktree = &command.worktree;
        let Some(agent) = self.model.agent(session) else {
            return;
        };
        let cwd = Some(agent.cwd.clone());
        let below = (self.run_splits_beside(&command, cx).last()).and_then(|terminal| {
            let binding = Binding::Terminal {
                terminal: *terminal,
            };
            let (window, pane) = self.pane_of(worktree, &binding, cx)?;
            Some((window, pane, Axis::TopBottom))
        });
        let beside = || {
            let (window, pane) = self.pane_of(worktree, &Binding::Agent { session }, cx)?;
            Some((window, pane, Axis::LeftRight))
        };
        let at = match below.or_else(beside) {
            Some((window, pane, axis)) => Placement::Split {
                window,
                pane,
                axis,
                side: Side::After,
            },
            None => Placement::NewTab {
                name: None,
                activate: true,
            },
        };
        self.layout(
            LayoutAction::Place {
                target: workspace::target(worktree),
                resource: PlaceResource::Shell { cwd },
                at,
            },
            cx,
        );
        self.opens_to_run(command);
    }

    /// Terminal `id` ran the command it was asked to, or didn't.
    pub(super) fn command_ran(&mut self, id: TerminalId, ran: Ran, cx: &mut Context<Self>) {
        let Some(Asked { command, others }) = self.run_splits.asked.remove(&id) else {
            return;
        };
        match (ran, others) {
            (Ran::Typed, others) => {
                // A new one has the focus already.
                if others.is_some() {
                    self.show_run_split(&command.worktree, id, cx);
                }
            }
            (Ran::NotTyped, Some(others)) => self.ask_to_run(command, others, cx),
            (Ran::NotTyped, None) => self.say_not_run(
                "The command wasn't run: the new shell didn't get to an empty prompt.",
                cx,
            ),
            (Ran::Unknown, _) => self.say_not_run(
                "The connection to the terminal was lost. Check whether the command ran before you run it again.",
                cx,
            ),
        }
    }

    fn say_not_run(&mut self, why: &str, cx: &mut Context<Self>) {
        self.notice = Some(Notice::Failed(why.to_owned()));
        cx.notify();
    }

    /// Gives the keys to terminal `id`, for what its command may ask, unless
    /// the user left the chat's tab meanwhile.
    fn show_run_split(&mut self, worktree: &WorktreeRef, id: TerminalId, cx: &mut Context<Self>) {
        let place = self.pane_of(worktree, &Binding::Terminal { terminal: id }, cx);
        let (Some((window, pane)), Some(tab)) = (place, &self.tab) else {
            return;
        };
        if self.loose.is_some() || tab.window.id != window {
            return;
        }
        self.select_pane(worktree, window, pane, cx);
    }
}
