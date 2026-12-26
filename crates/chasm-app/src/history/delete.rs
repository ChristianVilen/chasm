//! The sheet that deletes a past session from History: what moves to the
//! Trash and what leaves chasm, from chasmd's plan, before the user
//! confirms; or why it can't be deleted now.

use chasm_model::{ActionId, Harness};
use chasm_protocol::{
    ActResult, Action, FetchBody, FetchId, FetchReq, HistoryDeletion, HistoryHit,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Window, actions, div,
    prelude::*, px,
};

use crate::actions::draft::describe;
use crate::fmt::plural;
use crate::icons::Icon;
use crate::paths::tilde;
use crate::sheet::{
    Look, block, button, checking, fetch_error, inline_error, kbd, line, note, sheet, title,
};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Acked, Fetched, SyncHub};

/// Paths the sheet lists before summing up the rest.
const PATHS_SHOWN: usize = 6;

/// Characters of a path that fit a row; a longer one loses its start,
/// keeping the names that tell its rows apart.
const PATH_CHARS: usize = 58;

actions!(delete_history, [Dismiss, Confirm]);

const KEY_CONTEXT: &str = "DeleteHistorySheet";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some(KEY_CONTEXT)),
        KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
    ]);
}

/// What the sheet asks of the shell: either way, to close it.
pub enum DeleteEvent {
    Dismissed,
    /// The session is gone: History drops its row.
    Deleted {
        harness: Harness,
        native_id: String,
    },
}

enum Stage {
    Checking(FetchId),
    Review {
        deletion: HistoryDeletion,
        error: Option<String>,
    },
    Deleting(ActionId),
    /// There was no plan.
    Unavailable(String),
}

pub struct DeleteHistory {
    hub: Entity<SyncHub>,
    hit: HistoryHit,
    stage: Stage,
    /// Why chasmd refused the last confirmation, shown with the plan
    /// checked again.
    refusal: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<DeleteEvent> for DeleteHistory {}

impl Focusable for DeleteHistory {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl DeleteHistory {
    pub fn new_for_hub(
        hub: Entity<SyncHub>,
        hit: HistoryHit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.subscribe(&hub, |this: &mut Self, _, acked: &Acked, cx| {
            this.acked(acked, cx)
        })
        .detach();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            hub,
            hit,
            stage: Stage::Unavailable(String::new()),
            refusal: None,
            focus,
        };
        this.check(cx);
        this
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        let what = FetchReq::HistoryDeletion {
            harness: self.hit.harness,
            native_id: self.hit.native_id.clone(),
        };
        let me = cx.weak_entity();
        self.stage = Stage::Checking(
            self.hub
                .update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched)),
        );
        cx.notify();
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Stage::Checking(req) = self.stage else {
            return;
        };
        if fetched.req != req {
            return;
        }
        self.stage = match &fetched.body {
            Ok(FetchBody::HistoryDeletion { deletion }) => Stage::Review {
                deletion: deletion.clone(),
                error: self.refusal.take(),
            },
            Ok(_) => Stage::Unavailable("chasmd answered something else.".into()),
            Err(e) => Stage::Unavailable(format!("It can't be deleted: {}.", fetch_error(e))),
        };
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Stage::Review { deletion, error } = &mut self.stage else {
            return;
        };
        if deletion.refused.is_some() {
            return;
        }
        if !self.hub.read(cx).state().can_act() {
            *error = Some("chasmd isn't connected.".into());
            cx.notify();
            return;
        }
        let action = Action::DeleteHistory {
            harness: self.hit.harness,
            native_id: self.hit.native_id.clone(),
            paths: deletion.paths.clone(),
            archived: deletion.archived,
        };
        let id = self.hub.update(cx, |hub, _| hub.act(action));
        self.stage = Stage::Deleting(id);
        cx.notify();
    }

    fn acked(&mut self, acked: &Acked, cx: &mut Context<Self>) {
        let Stage::Deleting(id) = self.stage else {
            return;
        };
        if acked.id != id {
            return;
        }
        match &acked.result {
            ActResult::Done { .. } => cx.emit(DeleteEvent::Deleted {
                harness: self.hit.harness,
                native_id: self.hit.native_id.clone(),
            }),
            // What it would delete may have changed: it's looked at again.
            ActResult::Rejected { reason } => {
                self.refusal = Some(format!("Not deleted: {}.", describe(reason)));
                self.check(cx);
            }
        }
        cx.notify();
    }

    fn body(&self, cx: &gpui::App) -> gpui::AnyElement {
        match &self.stage {
            Stage::Checking(_) => checking("Looking at what it would delete…", cx),
            Stage::Deleting(_) => checking("Moving it to the Trash…", cx),
            Stage::Unavailable(message) => inline_error(message).into_any_element(),
            Stage::Review { deletion, error } => {
                if let Some(refused) = &deletion.refused {
                    return div()
                        .debug_selector(|| "delete-history-refused".into())
                        .child(note(
                            &format!("It can't be deleted now: {refused}."),
                            style::fail(),
                        ))
                        .into_any_element();
                }
                let mut rows: Vec<_> = (deletion.paths.iter().take(PATHS_SHOWN))
                    .map(|p| line("•", style::muted(), path_tail(&tilde(p)), String::new()))
                    .collect();
                let rest = deletion.paths.len().saturating_sub(PATHS_SHOWN);
                if rest > 0 {
                    rows.push(line(
                        " ",
                        style::muted(),
                        format!("and {rest} more"),
                        String::new(),
                    ));
                }
                let mut c = div().flex().flex_col().gap(px(10.));
                c = c.child(if deletion.paths.is_empty() {
                    note("Its files are already gone.", style::muted()).into_any_element()
                } else {
                    block(Icon::File, "Moves to the Trash".into(), style::wait(), rows)
                        .into_any_element()
                });
                if deletion.archived > 0 {
                    c = c.child(
                        div()
                            .debug_selector(|| "delete-history-archived".into())
                            .child(note(
                                &format!(
                                    "Also deletes the {} that ran it, with its \
                                     conversation in Chasm.",
                                    plural(
                                        deletion.archived as usize,
                                        "archived Chasm session",
                                        "archived Chasm sessions"
                                    )
                                ),
                                style::muted(),
                            )),
                    );
                }
                c.child(note(
                    "You can put the files back from the Trash; History finds them again.",
                    style::faint(),
                ))
                .when_some(error.clone(), |c, e| c.child(inline_error(&e)))
                .into_any_element()
            }
        }
    }
}

impl Render for DeleteHistory {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let refused = match &self.stage {
            Stage::Review { deletion, .. } => Some(deletion.refused.is_some()),
            _ => None,
        };
        let retry = matches!(self.stage, Stage::Unavailable(_));
        // Once sent, it waits for chasmd's answer, to drop the row.
        let deleting = matches!(self.stage, Stage::Deleting(_));
        let mut buttons = div().flex().gap(px(8.)).justify_end().child(
            button("delete-history-cancel", "Cancel", Look::Quiet)
                .child(kbd("esc", Look::Quiet))
                .when(deleting, |b| b.opacity(0.45).cursor_default())
                .when(!deleting, |b| {
                    b.on_click(cx.listener(|_, _, _, cx| cx.emit(DeleteEvent::Dismissed)))
                }),
        );
        if let Some(refused) = refused {
            buttons = buttons.child(
                button("delete-history-confirm", "Move to Trash", Look::Danger)
                    .child(kbd("↵", Look::Danger))
                    .when(refused, |b| b.opacity(0.45).cursor_default())
                    .when(!refused, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| this.confirm(cx)))
                    }),
            );
        } else if retry {
            buttons = buttons.child(
                button("delete-history-again", "Check again", Look::Plain)
                    .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
            );
        }
        let host_suffix = crate::hosts::HostRegistry::try_global(cx)
            .and_then(|r| r.read(cx).host_suffix(self.hub.read(cx).host()));
        let heading = match host_suffix {
            Some(suffix) => format!("Delete this session {suffix}?"),
            None => "Delete this session?".to_owned(),
        };
        let name = crate::history_hit::title_text(&self.hit, self.hub.read(cx).host(), cx);
        let body = self.body(cx);
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            title(&heading, "", cx),
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(
                    div()
                        .px(px(11.))
                        .py(px(8.))
                        .rounded(style::radius::R8)
                        .bg(style::panel2())
                        .border_1()
                        .border_color(style::border())
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(note(&name, style::text2()))
                        .when_some(self.hit.cwd.as_deref(), |d, cwd| {
                            d.child(
                                div()
                                    .ty(style::ty::CAPTION.mono())
                                    .text_color(style::faint())
                                    .child(tilde(cwd)),
                            )
                        }),
                )
                .child(body),
            buttons,
        )
        .on_action(cx.listener(|this, _: &Dismiss, _, cx| {
            if !matches!(this.stage, Stage::Deleting(_)) {
                cx.emit(DeleteEvent::Dismissed)
            }
        }))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
    }
}

/// `path`, from its start's side cut down to [`PATH_CHARS`].
fn path_tail(path: &str) -> String {
    let n = path.chars().count();
    if n <= PATH_CHARS {
        return path.to_owned();
    }
    let tail: String = path.chars().skip(n - (PATH_CHARS - 1)).collect();
    format!("…{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_path_keeps_its_end() {
        assert_eq!(path_tail("~/a/b.jsonl"), "~/a/b.jsonl");
        let long = format!("/tmp/{}/0000-d1.jsonl", "x".repeat(80));
        let shown = path_tail(&long);
        assert_eq!(shown.chars().count(), PATH_CHARS);
        assert!(shown.starts_with('…') && shown.ends_with("/0000-d1.jsonl"));
    }
}
