//! From a moment on a device to the chat turn and the files behind it, and
//! from the chat to the moment.

use chasm_model::{ActionId, SessionId};
use chasm_protocol::{ChangeScope, FetchBody, FetchReq, TurnSummary, WorktreeRef};
use gpui::{App, Context, Window};

use super::super::Shell;
use super::timeline::MomentNote;
use crate::chat::attachments::Pending;

/// How long after a turn's prompt was sent it may have been written down.
const LATE: i64 = 500;

/// The turn that was going on at `wall_ms`: the last that began by then.
fn turn_at(turns: &[TurnSummary], wall_ms: i64) -> Option<&TurnSummary> {
    (turns.iter())
        .filter(|turn| turn.at_ms <= wall_ms + LATE)
        .max_by_key(|turn| turn.at_ms)
}

impl Shell {
    /// Shows the turn of `session` that was going on at `wall_ms`, or the
    /// files it changed.
    pub(super) fn show_device_turn(
        &mut self,
        worktree: &WorktreeRef,
        session: &str,
        wall_ms: u64,
        files: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(session) = session.parse::<SessionId>() else {
            return self.hint("That agent's chat can't be found.", cx);
        };
        let what = FetchReq::Changes {
            worktree: worktree.clone(),
            scope: ChangeScope::Uncommitted {},
            turns_of: Some(session),
            ignore_whitespace: false,
        };
        let (me, worktree) = (cx.weak_entity(), worktree.clone());
        let handle = window.window_handle();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |shell, _, body, cx| {
                let turn = match &body {
                    Ok(FetchBody::Changes { changes }) => {
                        turn_at(&changes.turns, wall_ms as i64).cloned()
                    }
                    _ => None,
                };
                let Some(turn) = turn else {
                    return shell.hint("The turn that did this isn't kept anymore.", cx);
                };
                if !files {
                    return shell.show_prompt(session, turn.prompt, &turn.title, cx);
                }
                let me = cx.weak_entity();
                let prompt: ActionId = turn.prompt;
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = me.update(cx, |shell, cx| {
                            let scope = ChangeScope::Turn { session, prompt };
                            shell.open_changes_at(worktree, scope, window, cx)
                        });
                    });
                });
            });
        });
    }

    /// Adds a moment of the device to the message being written in `chat`.
    pub(super) fn attach_moment(
        &mut self,
        chat: Option<SessionId>,
        note: MomentNote,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = chat else {
            return self.hint("No chat is open to add the moment to.", cx);
        };
        let still = note.still.map(|(bytes, name)| Pending::Image {
            bytes,
            name: Some(name),
        });
        let files = still.into_iter().chain([Pending::Text(note.text)]);
        self.add_to_message(chat, files.collect(), cx);
    }

    /// Shows what was on the device of the selected worktree at `wall_ms`.
    pub(in crate::shell) fn show_device_moment(
        &mut self,
        wall_ms: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.device_blocked(cx) {
            return self.hint(why, cx);
        }
        let Some(worktree) = self.selected_worktree() else {
            return;
        };
        if !self.device_shown(cx) {
            self.show_device(&worktree, cx);
        }
        let pane = self.device_pane(worktree, window, cx);
        pane.update(cx, |pane, cx| pane.look_at_wall(wall_ms, cx));
        // The next keys step from there, and escape goes back to live.
        // Once the click is over, which gives the focus to the chat.
        cx.defer_in(window, |this, window, cx| {
            if this.focus_device(window, cx) {
                this.focus_selected = false;
            }
        });
        cx.notify();
    }

    /// Why the device's past can't be looked at.
    pub(in crate::shell) fn device_past_blocked(&self, cx: &App) -> Option<&'static str> {
        self.device_blocked(cx).or_else(|| {
            let has = match self.shown_device_pane(cx) {
                Some(pane) => pane.read(cx).has_past(),
                // One that isn't shown may not have looked yet.
                None => self.selected_worktree().is_some_and(|worktree| {
                    let all = self.devices_known(cx);
                    all.is_some_and(|all| super::lease::row_of(all, &worktree).is_some())
                }),
            };
            (!has).then_some("Nothing is recorded of a device here yet.")
        })
    }

    /// Marks a clip of the device beside the chat, whose pane is shown for it.
    pub(in crate::shell) fn clip_on_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(why) = self.device_past_blocked(cx) {
            return self.hint(why, cx);
        }
        let Some(worktree) = self.selected_worktree() else {
            return;
        };
        if self.shown_device_pane(cx).is_none() {
            self.show_device(&worktree, cx);
        }
        let pane = self.device_pane(worktree, window, cx);
        pane.update(cx, |pane, cx| pane.clip_once_known(cx));
        cx.defer_in(window, |this, window, cx| {
            this.focus_device(window, cx);
        });
    }

    /// Looks back on the device beside the chat, whose pane is shown for it,
    /// or goes back to live.
    pub(in crate::shell) fn look_back_on_device(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.device_past_blocked(cx) {
            return self.hint(why, cx);
        }
        if let Some(pane) = self.shown_device_pane(cx).cloned() {
            pane.update(cx, |pane, cx| pane.toggle_looking_back(cx));
            self.focus_device(window, cx);
        } else if let Some(worktree) = self.selected_worktree() {
            self.show_device(&worktree, cx);
            let pane = self.device_pane(worktree, window, cx);
            pane.update(cx, |pane, cx| pane.look_back_once_known(cx));
            cx.defer_in(window, |this, window, cx| {
                this.focus_device(window, cx);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_belongs_to_the_last_turn_begun_by_then() {
        let turn = |at_ms: i64, title: &str| TurnSummary {
            prompt: format!("{at_ms:026}").parse().unwrap(),
            title: title.into(),
            at_ms,
        };
        // As chasmd gives them, the latest first.
        let turns = [turn(9000, "c"), turn(5000, "b"), turn(1000, "a")];
        let at = |ms| turn_at(&turns, ms).map(|t| t.title.as_str());
        assert_eq!(at(1000), Some("a"));
        assert_eq!(at(8000), Some("b"));
        assert_eq!(at(60_000), Some("c"));
        assert_eq!(at(0), None);
    }
}
