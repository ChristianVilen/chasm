//! The composer of a chat that was asked for and that chasmd hasn't made
//! yet. It takes what is typed, pasted, dropped and sent for it, in order,
//! until the shell can give that to the chat (the shell's openings).

use std::collections::VecDeque;
use std::path::PathBuf;

use chasm_editor::Editor;
use chasm_protocol::SendMode;
use gpui::{
    App, Context, Entity, ExternalPaths, FocusHandle, Focusable, SharedString, Window, div,
    prelude::*,
};

use super::attachments::{self, Intake, Pending};
use super::composer::{self, CONTEXT, Send, Steer};
use crate::style::{self, Typed as _};

/// A prompt as it was typed: its text, what to attach, and the paths
/// dropped into it as mentions.
#[derive(Debug, Default)]
pub struct Typed {
    pub text: String,
    pub files: Vec<Pending>,
    pub dropped: Vec<PathBuf>,
}

impl Typed {
    fn is_blank(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty()
    }

    /// Adds `later` as another paragraph.
    fn join(&mut self, later: Typed) {
        if !self.text.is_empty() && !later.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(&later.text);
        self.files.extend(later.files);
        self.dropped.extend(later.dropped);
    }
}

pub struct NewChat {
    /// What it says it is waiting for.
    says: SharedString,
    editor: Entity<Editor>,
    files: Vec<Pending>,
    dropped: Vec<PathBuf>,
    /// The prompts sent, the first one next to go.
    sent: VecDeque<(Typed, SendMode)>,
    /// Its first prompt starts a worktree, and is the only one it takes.
    once: bool,
    offstage: bool,
}

impl NewChat {
    pub fn new(says: SharedString, once: bool, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| chasm_ui::theme::editor("", |_| composer::editor_style(), cx));
        let this = cx.weak_entity();
        editor.update(cx, |editor, _| {
            editor.sync_placeholder("Write a prompt while it opens");
            editor.continue_lists();
            editor.set_paste_handler(move |item, window, cx| {
                let Some(intakes) = attachments::pasted(item, true) else {
                    return false;
                };
                let this = this.clone();
                // The editor is being updated: take it in after.
                window.defer(cx, move |window, cx| {
                    this.update(cx, |this, cx| this.take_in(intakes, window, cx))
                        .ok();
                });
                true
            });
        });
        Self {
            says,
            editor,
            files: Vec::new(),
            dropped: Vec::new(),
            sent: VecDeque::new(),
            once,
            offstage: true,
        }
    }

    /// Has it wait for the chat `next` waits for.
    pub fn go_on_as(&mut self, next: &Entity<Self>, cx: &mut Context<Self>) {
        let next = next.read(cx);
        (self.says, self.once) = (next.says.clone(), next.once);
        cx.notify();
    }

    pub fn set_offstage(&mut self, offstage: bool, cx: &mut Context<Self>) {
        if self.offstage != offstage {
            self.offstage = offstage;
            cx.notify();
        }
    }

    pub fn is_composing(&self, cx: &App) -> bool {
        self.editor.read(cx).is_composing()
    }

    pub fn is_blank(&self, cx: &App) -> bool {
        self.sent.is_empty()
            && self.files.is_empty()
            && self.editor.read(cx).text().trim().is_empty()
    }

    /// The text typed that wasn't sent.
    #[cfg(any(test, feature = "test-support"))]
    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text().to_owned()
    }

    fn take_in(&mut self, intakes: Vec<Intake>, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.read(cx).is_read_only() {
            return;
        }
        for intake in intakes {
            match intake {
                Intake::Files(files) => self.files.extend(files),
                Intake::Mentions { text, paths } => {
                    self.dropped.extend(paths);
                    self.editor
                        .update(cx, |e, cx| e.paste_text(&text, window, cx));
                }
            }
        }
        cx.notify();
    }

    fn send(&mut self, mode: SendMode, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        if editor.is_composing() || editor.is_read_only() {
            return;
        }
        let text = editor.text_to_send().to_owned();
        let typed = Typed {
            text,
            ..self.take_typed(cx)
        };
        if typed.is_blank() {
            return self.put_back(typed, cx);
        }
        self.sent.push_back((typed, mode));
        if self.once {
            self.editor.update(cx, |e, cx| e.set_read_only(true, cx));
        }
        cx.notify();
    }

    fn put_back(&mut self, typed: Typed, cx: &mut Context<Self>) {
        self.files = typed.files;
        self.dropped = typed.dropped;
        self.editor.update(cx, |e, cx| {
            e.set_read_only(false, cx);
            if e.text() != typed.text {
                e.set_text(&typed.text, cx);
                let end = typed.text.len();
                e.select_range(end..end, cx);
            }
        });
        cx.notify();
    }

    fn take_typed(&mut self, cx: &mut Context<Self>) -> Typed {
        let text = self.editor.read(cx).text().to_owned();
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        Typed {
            text,
            files: std::mem::take(&mut self.files),
            dropped: std::mem::take(&mut self.dropped),
        }
    }

    pub fn has_sent(&self) -> bool {
        !self.sent.is_empty()
    }

    /// The first prompt sent, and how.
    pub fn next_sent(&mut self) -> Option<(Typed, SendMode)> {
        self.sent.pop_front()
    }

    /// Has the draft, which now has the first prompt sent, go next.
    pub fn send_draft_next(&mut self, mode: SendMode) {
        self.sent.push_front((Typed::default(), mode));
    }

    /// What was typed since the last prompt sent, with the caret.
    pub fn take_rest(&mut self, cx: &mut Context<Self>) -> (Typed, usize) {
        let caret = self.editor.read(cx).selected_range().end;
        (self.take_typed(cx), caret)
    }

    /// Makes the prompts sent and what follows them one text again, as
    /// they didn't go.
    pub fn unsend(&mut self, cx: &mut Context<Self>) {
        if self.sent.is_empty() {
            return;
        }
        let mut all = Typed::default();
        for (typed, _) in std::mem::take(&mut self.sent) {
            all.join(typed);
        }
        all.join(self.take_typed(cx));
        self.put_back(all, cx);
    }

    /// Takes over what was typed in `other`, after its own.
    pub fn absorb(&mut self, other: &Entity<Self>, cx: &mut Context<Self>) {
        let later = other.update(cx, |other, cx| {
            other.unsend(cx);
            other.take_typed(cx)
        });
        self.unsend(cx);
        let mut all = self.take_typed(cx);
        all.join(later);
        self.put_back(all, cx);
    }
}

impl Focusable for NewChat {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.read(cx).focus_handle(cx)
    }
}

impl Render for NewChat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let keys = div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Send, _, cx| this.send(SendMode::Queue, cx)))
            .on_action(cx.listener(|this, _: &Steer, _, cx| this.send(SendMode::Steer, cx)));
        if self.offstage {
            return keys
                .absolute()
                .size_0()
                .overflow_hidden()
                .child(self.editor.clone())
                .into_any_element();
        }
        let focused = self.editor.read(cx).focus_handle(cx).is_focused(window);
        let sent = self.sent.iter().map(|(typed, _)| {
            div()
                .w_full()
                .px(style::space::S14)
                .ty(style::ty::BODY)
                .text_color(style::muted())
                .child(SharedString::from(typed.text.clone()))
        });
        let files = match self.files.len() {
            0 => None,
            1 => Some("1 attachment".to_owned()),
            n => Some(format!("{n} attachments")),
        };
        keys.size_full()
            .flex()
            .flex_col()
            .items_center()
            .px(style::column::GUTTER)
            .pb(style::space::S16)
            .gap(style::space::S10)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let intakes = attachments::dropped(paths.paths(), true);
                this.take_in(intakes, window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .ty(style::ty::LABEL)
                    .text_color(style::faint())
                    .child(self.says.clone()),
            )
            .children((!self.sent.is_empty()).then(|| {
                div()
                    .w_full()
                    .max_w(style::column::MAX_WIDTH)
                    .flex()
                    .flex_col()
                    .gap(style::space::S8)
                    .children(sent)
            }))
            .child(composer::waiting_box(
                self.editor.clone().into_any_element(),
                files,
                focused,
            ))
            .into_any_element()
    }
}
