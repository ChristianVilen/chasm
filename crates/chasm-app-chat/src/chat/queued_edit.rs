//! Editing a queued prompt in the composer, and taking one off the queue
//! with an Undo.
//!
//! The edit takes the composer over from the draft, which is set aside and
//! comes back with its caret as the edit ends. chasmd keeps both
//! ([`crate::actions`]), so a chat opened anew, or elsewhere, shows the edit
//! where it was. What a send does meanwhile is a state of
//! [`super::follow_up::OnSend`].

use chasm_model::ActionId;
use chasm_protocol::{ActResult, Action, LiveSnapshot, QueuedPrompt};
use gpui::{
    AnyElement, App, Context, Div, EventEmitter, Focusable as _, FontWeight, SharedString, Window,
    div, prelude::*,
};

use super::ChatView;
use super::ui::{Cap, kbd};
use crate::actions::Busy;
use crate::actions::prompts::waits_for_user;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

/// The user took this prompt off the queue; `RestoreQueued` puts it back.
pub struct QueuedRemoved {
    pub prompt: ActionId,
    /// What tells it from the others, in a line.
    pub says: String,
}

impl EventEmitter<QueuedRemoved> for ChatView {}

impl ChatView {
    /// The queued prompts that wait, which the dock lists: those going out
    /// now show in the transcript.
    pub(super) fn waiting_prompts<'a>(&self, live: &'a LiveSnapshot) -> Vec<&'a QueuedPrompt> {
        (live.queued.iter())
            .filter(|q| !self.sent.iter().any(|p| p.id == q.action))
            // One that waits for nothing but its worktree has the header
            // to say so; one that can't go out needs its Send now.
            .filter(|q| {
                !super::sender::goes_on(q.source.as_ref()) || waits_for_user(live, self.gate())
            })
            .collect()
    }

    /// Why no queued prompt can be opened in the composer now, if one
    /// can't.
    pub(super) fn editing_blocked(&self, cx: &App) -> Option<&'static str> {
        if let Some(why) = self.inactive(cx) {
            Some(why)
        } else if self.editing.is_some() {
            Some("A queued prompt is already being edited.")
        } else if self.answering.is_some() {
            Some("The composer is answering a question.")
        } else if self.composer_importing(cx) {
            Some("An attachment is still being read.")
        } else {
            None
        }
    }

    /// Why the latest queued prompt can't be edited now, if it can't.
    pub fn edit_queued_blocked(&self, cx: &App) -> Option<&'static str> {
        self.editing_blocked(cx).or_else(|| {
            (self.latest_editable(cx).is_none()).then_some("No prompt of yours is queued.")
        })
    }

    fn latest_editable(&self, cx: &App) -> Option<ActionId> {
        let waiting = self.waiting_prompts(self.live_ref(cx)?);
        (waiting.into_iter().rev())
            .find(|q| q.editable)
            .map(|q| q.action)
    }

    /// Opens the user's latest queued prompt in the composer, or says why
    /// it can't.
    pub fn edit_latest_queued(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The composer already shows what was asked for.
        if self.editing.is_some() {
            return;
        }
        if let Some(why) = self.edit_queued_blocked(cx) {
            let session = self.session;
            self.actions
                .update(cx, |a, cx| a.set_notice(session, why.to_owned(), cx));
        } else if let Some(prompt) = self.latest_editable(cx) {
            self.edit_queued(prompt, window, cx);
        }
    }

    /// Opens the queued prompt `prompt` in the composer.
    pub(super) fn edit_queued(
        &mut self,
        prompt: ActionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.session;
        if self.editing_blocked(cx).is_none()
            && (self.actions).update(cx, |a, cx| a.edit_queued(session, prompt, cx))
        {
            self.editor.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    /// Saves the edit into its prompt; nothing while it is empty.
    pub(super) fn save_queued_edit(&mut self, cx: &mut Context<Self>) {
        self.leave_out_empty_item(cx);
        let session = self.session;
        if self.actions.update(cx, |a, cx| a.save_edit(session, cx)) {
            self.marking.memory.clear();
            self.sync_editor(cx);
        }
    }

    /// Ends the edit, leaving its prompt as it was.
    pub(super) fn cancel_queued_edit(&mut self, cx: &mut Context<Self>) {
        let session = self.session;
        if self.actions.update(cx, |a, cx| a.cancel_edit(session, cx)) {
            self.sync_editor(cx);
        }
    }

    /// Points the composer at the edit of a queued prompt, or back at the
    /// draft. While it answers a form, that keeps the editor, and what it
    /// comes back to changes.
    pub(super) fn sync_editing(&mut self, cx: &mut Context<Self>) {
        let editing = self.actions.read(cx).editing(self.session);
        if editing == self.editing {
            return;
        }
        let answering = self.answering.is_some();
        let caret = match answering {
            true => self.follow_up_caret.take(),
            // A recalled prompt was never the draft.
            false => {
                let caret = self.editor.read(cx).selected_range();
                self.recall.abandon().is_none().then_some(caret)
            }
        };
        let caret = match self.editing {
            None => {
                self.draft_caret = caret;
                None
            }
            Some(_) if editing.is_none() => self.draft_caret.take(),
            Some(_) => None,
        };
        self.recalled_for = None;
        self.editing = editing;
        cx.notify();
        if answering {
            self.follow_up_caret = caret;
            return;
        }
        self.picked_chip = None;
        self.stash_open = false;
        self.close_menu(cx);
        let actions = self.actions.read(cx);
        if editing.is_none() && (actions.draft(self.session)).is_some_and(|d| !d.is_blank()) {
            self.restored += 1;
        }
        let text = self.draft_text(cx);
        self.editor.update(cx, |editor, cx| {
            // With no undo back into the other text.
            editor.set_text(&text, cx);
            let end = text.len();
            let caret = caret
                .filter(|c| text.is_char_boundary(c.start) && text.is_char_boundary(c.end))
                .unwrap_or(end..end);
            editor.select_range(caret, cx);
        });
    }

    /// Takes the queued prompt `prompt` off the queue.
    pub(super) fn remove_queued(&mut self, prompt: ActionId, cx: &mut Context<Self>) {
        let session = self.session;
        let sent = self.actions.update(cx, |a, cx| {
            let action = Action::RemoveQueued { session, prompt };
            a.act(Busy::Queued(session, prompt), action, cx)
        });
        if let Some(id) = sent {
            let queued = self.live_ref(cx).map_or(&[][..], |l| &l.queued);
            let it = queued.iter().find(|q| q.action == prompt);
            let says = it.map(super::dock::queued_line).unwrap_or_default();
            self.removing.insert(id, (prompt, says));
        }
    }

    /// Offers the undo of a removal once chasmd did it.
    pub(super) fn removal_acked(&mut self, acked: &crate::sync::Acked, cx: &mut Context<Self>) {
        if let Some((prompt, says)) = self.removing.remove(&acked.id)
            && matches!(acked.result, ActResult::Done { .. })
        {
            cx.emit(QueuedRemoved { prompt, says });
        }
    }

    /// The composer's first row while it edits a queued prompt: what it
    /// does, and Cancel. In a chat that takes no input (`preview`) it only
    /// says so.
    pub(super) fn edit_band(&self, can_act: bool, preview: bool, cx: &Context<Self>) -> Div {
        let abandoned = (self.live_ref(cx))
            .and_then(|l| l.edit.as_ref())
            .is_some_and(|e| Some(e.id) == self.editing && !e.holds);
        let accent = style::accent();
        let cancel = (!preview).then(|| -> AnyElement {
            div()
                .id("cancel-edit")
                .debug_selector(|| "cancel-edit".to_owned())
                .flex_none()
                .flex()
                .items_center()
                .gap(style::space::S6)
                .h(style::height::H22)
                .px(style::space::S6)
                .rounded(style::radius::R5)
                .text_color(style::text2())
                .child("Cancel")
                .children(
                    crate::keymap::composer_shortcut("stop", cx).map(|key| kbd(key, Cap::Outline)),
                )
                .when(!can_act, |b| b.opacity(0.5))
                .when(can_act, |b| {
                    b.cursor_pointer()
                        .hover(|s| s.bg(style::hover()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel_queued_edit(cx);
                            this.editor.read(cx).focus_handle(cx).focus(window, cx);
                        }))
                })
                .into_any_element()
        });
        div()
            .debug_selector(|| "edit-band".to_owned())
            .flex_none()
            .flex()
            .items_center()
            .gap(style::space::S8)
            .h(style::height::H28)
            .pl(style::space::S12)
            .pr(style::space::S4)
            .border_b_1()
            .border_color(style::mix(accent, 0.25, style::border()))
            .rounded_t(style::radius::R9)
            .bg(style::mix(accent, 0.09, style::panel()))
            .ty(style::ty::LABEL)
            .text_color(accent)
            .whitespace_nowrap()
            .child(icon(Icon::Pencil, style::icon::I12).text_color(accent))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Editing queued prompt"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(style::text2())
                    .when(abandoned, |d| {
                        d.child(SharedString::from(
                            "No changes for a while: it goes as it was at its turn",
                        ))
                    }),
            )
            .children(cancel)
    }
}
