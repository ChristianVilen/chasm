//! Side questions: `/btw <question>` in the composer is answered in a
//! panel above it (`.btw`), outside the transcript and the agent's
//! context.
//!
//! chasmd runs each answer in a read-only fork of the session and publishes
//! the exchanges in the session's `Live` topic ([`AsideView`]); the panel
//! only draws them. Follow-ups go in the panel's own field: ↵ asks, esc
//! closes. Closing discards the side question, with an undo offered for a
//! few seconds, which chasmd keeps it for. Each answer can be quoted into
//! the composer or copied.

use chasm_markup_view::SelectBody;
use chasm_ui::selectable::{self, Scroller, Select, TextSelection};
use chasm_ui::tip::Beside as _;
use std::time::Duration;

use chasm_editor::{Editor, EditorStyle};
use chasm_model::{AgentCommand, CommandKind, Harness};
use chasm_protocol::{Action, AsideStatus, AsideView};
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, ElementId, Entity, Focusable, KeyBinding,
    ScrollHandle, Task, Window, actions, div, prelude::*, px,
};

use super::ChatView;
use super::ui::{Cap, kbd};
use crate::actions::Busy;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

actions!(
    chat,
    [
        /// Asks the panel's follow-up.
        AsideAsk,
        /// Closes the panel, discarding the side question.
        AsideClose,
    ]
);

/// The panel's key context.
pub(super) const CONTEXT: &str = "ChatAside";
/// The command's name, and the token that makes a draft a side question.
const TOKEN: &str = "/btw";
/// How long an undo is offered after closing: less than chasmd keeps the
/// side question for.
const UNDO_WINDOW: Duration = Duration::from_secs(8);

/// Binds the panel's keys, over the editor's own: call after
/// [`chasm_editor::init`].
pub fn init(cx: &mut App) {
    let field = format!("{CONTEXT} > Editor");
    for ctx in [Some(CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("enter", AsideAsk, ctx),
            KeyBinding::new("escape", AsideClose, ctx),
        ]);
    }
}

/// What the chat keeps of its side question besides what chasmd publishes.
pub(super) struct AsideUi {
    /// The follow-up field.
    input: Entity<Editor>,
    list: ScrollHandle,
    /// Over the exchanges, keyed by [`keys`].
    selection: Entity<TextSelection>,
    _selection: gpui::Subscription,
    /// Whether the panel was shown as of the last frame, and how many
    /// exchanges and answers it held, to move focus and scroll as it
    /// changes.
    shown: Option<(usize, usize)>,
    /// How long the newest exchange's answer was as of the last frame.
    streamed: usize,
    /// Its first question as of the last frame, to tell an aside from the
    /// one it replaced.
    first: Option<String>,
    /// What closing discarded, while an undo is offered.
    undo: Option<Undo>,
    /// The question asked and not yet accepted, to put back if chasmd
    /// refuses it.
    asked: Option<Asked>,
}

/// A question on its way to chasmd, and where it was typed.
struct Asked {
    id: chasm_model::ActionId,
    /// The text its field held.
    text: String,
    from: Field,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Composer,
    Panel,
}

struct Undo {
    _expires: Task<()>,
}

impl AsideUi {
    pub(super) fn new(cx: &mut Context<ChatView>) -> Self {
        let input = cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.set_markdown(false, cx);
            chasm_ui::theme::follow_zoom(&mut editor, |_| field_style(), cx);
            editor
        });
        let list = ScrollHandle::new();
        let selection = cx.new(|cx| {
            let mut selection = TextSelection::new(cx);
            selection.set_scroller(Some(Scroller::Handle(list.clone())));
            selection
        });
        // Its highlight is painted from the selection.
        let _selection = cx.observe(&selection, |_, _, cx| cx.notify());
        Self {
            input,
            list,
            selection,
            _selection,
            shown: None,
            streamed: 0,
            first: None,
            undo: None,
            asked: None,
        }
    }
}

/// The question in `draft`, if it is a side question: `/btw` and a word.
pub(super) fn question(draft: &str) -> Option<&str> {
    let rest = draft.trim_start().strip_prefix(TOKEN)?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let question = rest.trim();
    (!question.is_empty()).then_some(question)
}

/// The command the completion menu lists besides the agent's, while
/// `draft` is a lone `/word`, for a harness that answers side questions.
pub(super) fn command(harness: Harness, draft: &str) -> Option<AgentCommand> {
    let lone = draft.starts_with('/') && !draft.contains(char::is_whitespace);
    (lone && harness.caps().asides).then(|| AgentCommand {
        kind: CommandKind::Command,
        name: TOKEN.trim_start_matches('/').to_owned(),
        description: Some("Ask a side question; the answer stays out of this chat".into()),
        argument_hint: Some("<question>".into()),
        source: None,
    })
}

fn field_style() -> EditorStyle {
    EditorStyle {
        font_size: style::ty::LABEL.design_size(),
        line_height: style::ty::LABEL.design_line(),
        ..super::find::query_style()
    }
}

impl ChatView {
    /// Asks the draft as a side question if it is one, clearing the draft.
    /// A harness that can't answer one keeps the draft and says so.
    /// Whether the draft was one.
    pub(super) fn ask_aside(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.draft_text(cx);
        let Some(question) = question(&text) else {
            return false;
        };
        let session = self.session;
        let unsupported = (!self.harness().caps().asides).then(|| {
            format!(
                "{} can't answer side questions yet",
                crate::harness::short_name(self.harness())
            )
        });
        let attached = (!self.draft_attachments(cx).is_empty())
            .then(|| "A side question can't take attachments".to_owned());
        if let Some(message) = unsupported.or(attached) {
            self.actions
                .update(cx, |a, cx| a.set_notice(session, message, cx));
            return true;
        }
        let question = question.to_owned();
        let sent = self.actions.update(cx, |a, cx| {
            a.act(
                Busy::Aside(session),
                Action::AskAside { session, question },
                cx,
            )
        });
        if let Some(id) = sent {
            self.aside.asked = Some(Asked {
                id,
                text,
                from: Field::Composer,
            });
            // The draft first, or the editor would be set back to it.
            self.actions.update(cx, |a, cx| a.edited(session, "", cx));
            self.editor.update(cx, |e, cx| e.set_text("", cx));
        }
        true
    }

    /// Puts a question back where it was typed if chasmd refused it, unless
    /// that field has text again; its reason shows as the session's notice.
    pub(super) fn aside_acked(&mut self, acked: &crate::sync::Acked, cx: &mut Context<Self>) {
        let Some(asked) = self.aside.asked.take_if(|a| a.id == acked.id) else {
            return;
        };
        if !matches!(acked.result, chasm_protocol::ActResult::Rejected { .. }) {
            return;
        }
        match asked.from {
            Field::Composer => {
                if self.draft_text(cx).trim().is_empty() {
                    let session = self.session;
                    self.actions
                        .update(cx, |a, cx| a.edited(session, &asked.text, cx));
                    // An answer showing keeps the editor; the question
                    // comes back with the follow-up.
                    if self.answering.is_some() {
                        cx.notify();
                        return;
                    }
                    self.editor.update(cx, |e, cx| {
                        e.set_text(&asked.text, cx);
                        e.select_range(asked.text.len()..asked.text.len(), cx);
                    });
                }
            }
            Field::Panel => {
                self.aside.input.update(cx, |e, cx| {
                    if e.text().trim().is_empty() {
                        e.set_text(&asked.text, cx);
                        e.select_range(asked.text.len()..asked.text.len(), cx);
                    }
                });
            }
        }
        cx.notify();
    }

    fn ask_follow_up(&mut self, _: &AsideAsk, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.aside.input.read(cx).text().trim().to_owned();
        let waiting = self
            .live_ref(cx)
            .and_then(|l| l.aside.as_ref())
            .is_none_or(AsideView::busy);
        if text.is_empty() || waiting {
            return;
        }
        let session = self.session;
        let question = text.clone();
        let sent = self.actions.update(cx, |a, cx| {
            a.act(
                Busy::Aside(session),
                Action::AskAside { session, question },
                cx,
            )
        });
        if let Some(id) = sent {
            self.aside.asked = Some(Asked {
                id,
                text,
                from: Field::Panel,
            });
            self.aside.input.update(cx, |e, cx| e.set_text("", cx));
        }
    }

    fn escape_aside(&mut self, _: &AsideClose, window: &mut Window, cx: &mut Context<Self>) {
        // While the agent asks, Esc leaves the field for the question's
        // keys, the side question kept.
        if self.asking(cx) {
            let transcript = self.selection.focus_handle(cx);
            window.focus(&transcript, cx);
            cx.notify();
            return;
        }
        self.close_aside(window, cx);
    }

    fn close_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session;
        let answered = self
            .live_ref(cx)
            .and_then(|l| l.aside.as_ref())
            // chasmd discards one that is answering at once.
            .is_some_and(|a| {
                !a.busy()
                    && a.exchanges
                        .iter()
                        .any(|x| matches!(x.status, AsideStatus::Answered {}))
            });
        let sent = self.actions.update(cx, |a, cx| {
            a.act(Busy::Aside(session), Action::CloseAside { session }, cx)
        });
        if sent.is_none() {
            return;
        }
        self.aside.input.update(cx, |e, cx| e.set_text("", cx));
        if answered {
            // chasmd discards one with nothing answered at once.
            let expires = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UNDO_WINDOW).await;
                let _ = this.update(cx, |this, cx| {
                    this.aside.undo = None;
                    cx.notify();
                });
            });
            self.aside.undo = Some(Undo { _expires: expires });
        }
        if let Some(handle) = self.composer_focus(cx) {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    fn undo_aside(&mut self, cx: &mut Context<Self>) {
        let session = self.session;
        self.aside.undo = None;
        self.actions.update(cx, |a, cx| {
            a.act(Busy::Aside(session), Action::UndoAside { session }, cx)
        });
        // Its field takes focus as it shows again.
        self.aside.shown = None;
        cx.notify();
    }

    /// Moves focus into the panel as it opens, scrolls it to the newest
    /// exchange as one comes or is answered, and keeps a streaming answer
    /// in view while the panel is scrolled to its end. The selection starts
    /// over as the exchanges change.
    pub(super) fn sync_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let aside = self.live_ref(cx).and_then(|l| l.aside.as_ref());
        let now = aside.map(|a| {
            let answered = (a.exchanges.iter())
                .filter(|x| !matches!(x.status, AsideStatus::Thinking {}))
                .count();
            (a.exchanges.len(), answered)
        });
        let streamed = aside
            .and_then(|a| a.exchanges.last())
            .map_or(0, |x| x.answer.len());
        let grew = std::mem::replace(&mut self.aside.streamed, streamed) != streamed;
        let first = aside
            .and_then(|a| a.exchanges.first())
            .map(|x| x.question.clone());
        let same = std::mem::replace(&mut self.aside.first, first) == self.aside.first;
        if now == self.aside.shown && same {
            if let Some(last) = now.filter(|_| grew).and_then(|(len, _)| len.checked_sub(1)) {
                // The answer drawn again may have fewer paragraphs.
                let (_, answer, _) = keys(last);
                (self.aside.selection).update(cx, |s, _| s.forget_body(answer..answer + 1));
                if at_end(&self.aside.list) {
                    self.aside.list.scroll_to_bottom();
                }
            }
            return;
        }
        if self.aside.shown.is_none() && now.is_some() {
            if self.mode == super::Mode::Active {
                let focus = self.aside.input.focus_handle(cx);
                window.focus(&focus, cx);
            }
            self.aside.undo = None;
        }
        if now.is_some() {
            self.aside.list.scroll_to_bottom();
        }
        self.aside.selection.update(cx, |s, cx| s.reset(cx));
        self.aside.shown = now;
    }

    /// Adds `answer` to the draft as a blockquote, and focuses the
    /// composer.
    fn quote_answer(&mut self, answer: &str, window: &mut Window, cx: &mut Context<Self>) {
        let quote = markup::quote::blockquote(answer.trim());
        self.append_quote(&quote, window, cx);
    }

    /// The panel above the composer, or the offer to bring a closed one
    /// back (`.btw`).
    pub(super) fn aside_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.live_ref(cx).and_then(|l| l.aside.clone());
        let Some(view) = view else {
            return self.aside_undo(cx);
        };
        let busy = view.busy();
        let focused = self
            .aside
            .input
            .focus_handle(cx)
            .contains_focused(window, cx);
        let color = chasm_ui::theme::Palette::dark().selection;
        let select = |key| Select {
            state: self.aside.selection.clone(),
            key,
            color,
            registry: None,
        };
        let exchanges = view.exchanges.iter().enumerate().map(|(i, x)| {
            let (question_key, answer_key, failure_key) = keys(i);
            // The answer so far shows while it streams, and stays above a
            // failure.
            let partial = (!x.answer.is_empty()).then(|| {
                let doc = markup::github::parse(&x.answer);
                div().child(chasm_markup_view::render(
                    &doc,
                    &self.markup,
                    ElementId::Name(format!("aside-md-{i}").into()),
                    Some(SelectBody {
                        state: self.aside.selection.clone(),
                        body: answer_key,
                        color,
                        registry: None,
                    }),
                ))
            });
            let status = match &x.status {
                AsideStatus::Thinking {} => Some(
                    div()
                        .when(partial.is_some(), |d| d.mt(style::space::S4))
                        .ty(style::ty::LABEL)
                        .text_color(style::faint())
                        .child(super::ui::shimmer("Thinking…")),
                ),
                AsideStatus::Answered {} => None,
                AsideStatus::Failed { message } => Some(
                    div()
                        .when(partial.is_some(), |d| d.mt(style::space::S4))
                        .ty(style::ty::LABEL)
                        .text_color(style::fail())
                        .child(
                            super::rows::plain(message.clone())
                                .selectable(Some(select((failure_key, 0)))),
                        ),
                ),
            };
            let answer = matches!(x.status, AsideStatus::Answered {}).then(|| x.answer.clone());
            let actions = answer.map(|text| {
                let quoted = text.clone();
                div()
                    .flex()
                    .gap(style::space::S2)
                    .mt(style::space::S4)
                    .child(
                        action_button(
                            format!("aside-quote-{i}"),
                            Some(Icon::Quote),
                            "Quote into chat",
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                this.quote_answer(&quoted, window, cx)
                            },
                        )),
                    )
                    .child(
                        action_button(format!("aside-copy-{i}"), None, "Copy").on_click(
                            move |_: &ClickEvent, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                            },
                        ),
                    )
            });
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .mt(style::space::S8)
                        .mb(style::space::S4)
                        .ty(style::ty::LABEL)
                        .text_color(style::strong())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(
                            div()
                                .flex()
                                .gap(style::space::S6)
                                .child(
                                    div()
                                        .flex_none()
                                        .ty(style::ty::MICRO.mono())
                                        .text_color(style::accent())
                                        .child("btw"),
                                )
                                .child(
                                    div().min_w_0().child(
                                        super::rows::plain(x.question.clone())
                                            .selectable(Some(select((question_key, 0)))),
                                    ),
                                ),
                        ),
                )
                .children(partial)
                .children(status)
                .children(actions)
        });
        let note = |text: &'static str| {
            div()
                .mx(style::space::S10)
                .mb(style::space::S4)
                .flex_none()
                .ty(style::ty::CAPTION)
                .text_color(style::wait())
                .child(text)
        };
        let placeholder = self.aside.input.read(cx).text().is_empty().then(|| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .ty(style::ty::LABEL)
                .text_color(style::faint())
                .child(if busy {
                    "Ask a follow-up after this answer"
                } else {
                    "Ask a follow-up"
                })
        });
        let panel = div()
            .id("aside")
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::ask_follow_up))
            .on_action(cx.listener(Self::escape_aside))
            .flex_none()
            .w_full()
            .max_w(style::column::MAX_WIDTH)
            .flex()
            .flex_col()
            .bg(style::panel())
            .relative()
            .border_1()
            .border_color(style::edge())
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(2.))
                    .rounded_l(style::radius::R8)
                    .bg(style::accent()),
            )
            .rounded(style::radius::R8)
            .shadow_lg()
            .child(
                div()
                    .flex_none()
                    .h(style::height::H30)
                    .pl(style::space::S10)
                    .pr(style::space::S4)
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(icon(Icon::Info, style::icon::I13).text_color(style::accent()))
                    .child(
                        div()
                            .text_color(style::text())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Side question"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("aside-close")
                            .flex_none()
                            .size(style::height::H24)
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(style::radius::R5)
                            .cursor_pointer()
                            .hover(|s| s.bg(style::hover()))
                            .tooltip_beside(|_, cx| crate::tabs::tip("Close and discard (esc)", cx))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.close_aside(window, cx)
                            }))
                            .child(icon(Icon::X, style::icon::I11).text_color(style::muted())),
                    ),
            )
            .children(view.mid_turn.then(|| {
                note("The agent was working when you asked. Its running turn isn't included.")
            }))
            .children(view.no_context.then(|| {
                note("Nothing has been answered in this chat yet, so there is no conversation to draw on.")
            }))
            .child(
                selectable::area(&self.aside.selection, cx)
                    .id("aside-list")
                    .max_h(style::r(300.))
                    .overflow_y_scroll()
                    .track_scroll(&self.aside.list)
                    .px(style::space::S12)
                    .pb(style::space::S8)
                    .flex()
                    .flex_col()
                    .children(exchanges),
            )
            .child(
                div()
                    .flex_none()
                    .h(style::r(32.))
                    .px(style::space::S10)
                    .flex()
                    .items_center()
                    .gap(style::space::S8)
                    .border_t_1()
                    .border_color(style::edge())
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(self.aside.input.clone())
                            .children(placeholder),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(style::space::S4)
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(kbd("↵", Cap::Outline))
                            .child("ask ·")
                            .child(kbd("esc", Cap::Outline))
                            .child("close"),
                    ),
            )
            .when(focused, |p| p.border_color(style::accent()));
        Some(
            div()
                .flex_none()
                .w_full()
                .flex()
                .justify_center()
                .px(style::column::GUTTER)
                .pb(style::space::S6)
                .child(panel)
                .into_any_element(),
        )
    }

    /// The toast that brings back the side question just closed.
    fn aside_undo(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.aside.undo.as_ref()?;
        Some(
            div()
                .flex_none()
                .w_full()
                .flex()
                .justify_center()
                .px(style::column::GUTTER)
                .pb(style::space::S6)
                .child(
                    div()
                        .w_full()
                        .max_w(style::column::MAX_WIDTH)
                        .h(style::height::H30)
                        .px(style::space::S10)
                        .flex()
                        .items_center()
                        .gap(style::space::S8)
                        .bg(style::panel2())
                        .border_1()
                        .border_color(style::edge())
                        .rounded(style::radius::R8)
                        .ty(style::ty::LABEL)
                        .text_color(style::muted())
                        .child("Side question closed")
                        .child(div().flex_1())
                        .child(
                            div()
                                .id("aside-undo")
                                .px(style::space::S7)
                                .py(px(3.))
                                .rounded(style::radius::R5)
                                .cursor_pointer()
                                .text_color(style::accent())
                                .hover(|s| s.bg(style::hover()))
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.undo_aside(cx)),
                                )
                                .child("Undo"),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// Whether `list` shows its end, or hasn't been laid out to tell.
fn at_end(list: &ScrollHandle) -> bool {
    -list.offset().y >= list.max_offset().y - px(1.)
}

/// The selection bodies of exchange `i`'s question, answer and failure, in
/// the order they read.
fn keys(i: usize) -> (usize, usize, usize) {
    (3 * i, 3 * i + 1, 3 * i + 2)
}

/// A quiet button under an answer (`.bwx button`).
fn action_button(
    id: String,
    glyph: Option<Icon>,
    label: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::Name(id.into()))
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S4)
        .px(style::space::S6)
        .py(px(2.))
        .rounded(style::radius::R5)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .children(glyph.map(|g| icon(g, style::icon::I11).text_color(style::faint())))
        .child(label)
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{ActResult, AsideExchange, Rejection};
    use gpui::{Entity, TestAppContext};

    use super::super::tests::{asked, asking, live, mount_split, picks, serve_live, text};
    use super::*;

    fn exchange(question: &str, status: AsideStatus) -> AsideExchange {
        AsideExchange {
            question: question.into(),
            answer: match status {
                AsideStatus::Answered {} => format!("About {question}.\n\n- one\n- two"),
                _ => String::new(),
            },
            status,
        }
    }

    /// The side question asked from the composer, and its ack.
    fn ask_and_ack(chat: &Entity<ChatView>, result: ActResult, cx: &mut gpui::VisualTestContext) {
        cx.simulate_input("/btw why is it so?");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(text(chat, cx), "", "the composer clears as it is sent");
        chat.update(cx, |c, cx| {
            let id = c.aside.asked.as_ref().expect("the question is held").id;
            c.aside_acked(&crate::sync::Acked { id, result }, cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn a_refused_side_question_goes_back_in_the_composer(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        ask_and_ack(
            &chat,
            ActResult::Rejected {
                reason: Rejection::NotFound {},
            },
            cx,
        );
        assert_eq!(text(&chat, cx), "/btw why is it so?");
        assert!(chat.read_with(cx, |c, _| c.aside.asked.is_none()));
    }

    #[gpui::test]
    fn an_accepted_side_question_leaves_the_composer_empty(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        ask_and_ack(
            &chat,
            ActResult::Done {
                created: None,
                draft_rev: None,
            },
            cx,
        );
        assert_eq!(text(&chat, cx), "");
        assert!(chat.read_with(cx, |c, _| c.aside.asked.is_none()));
    }

    #[gpui::test]
    fn a_refused_question_does_not_overwrite_what_was_typed_since(cx: &mut TestAppContext) {
        let (chat, cx) = asked(cx, live(1, ""));
        cx.simulate_input("/btw first");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.simulate_input("something else");
        chat.update(cx, |c, cx| {
            let id = c.aside.asked.as_ref().unwrap().id;
            let result = ActResult::Rejected {
                reason: Rejection::NotFound {},
            };
            c.aside_acked(&crate::sync::Acked { id, result }, cx);
        });
        assert_eq!(text(&chat, cx), "something else");
    }

    #[gpui::test]
    fn the_panel_takes_focus_as_it_opens_and_shows_each_exchange(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, vec![(1, live(1, ""))], 0);
        let chat = &chats[0];
        let shown = |cx: &mut gpui::VisualTestContext| chat.read_with(cx, |c, _| c.aside.shown);
        assert_eq!(shown(cx), None);

        let mut with = live(2, "");
        with.aside = Some(AsideView {
            mid_turn: true,
            no_context: false,
            exchanges: vec![
                exchange("a", AsideStatus::Answered {}),
                exchange("b", AsideStatus::Thinking {}),
            ],
        });
        serve_live(cx, vec![(1, with.clone())], 1);
        cx.run_until_parked();
        assert_eq!(shown(cx), Some((2, 1)));
        let focused = chat.update_in(cx, |c, window, cx| {
            c.aside.input.focus_handle(cx).is_focused(window)
        });
        assert!(focused, "the follow-up field has focus");

        with.aside.as_mut().unwrap().exchanges[1] = exchange(
            "b",
            AsideStatus::Failed {
                message: "no".into(),
            },
        );
        serve_live(cx, vec![(1, with)], 2);
        cx.run_until_parked();
        assert_eq!(shown(cx), Some((2, 2)));

        serve_live(cx, vec![(1, live(4, ""))], 3);
        cx.run_until_parked();
        assert_eq!(shown(cx), None);
    }

    /// The panel's paragraphs as drawn, in the order they copy.
    fn drawn(chat: &Entity<ChatView>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
        cx.run_until_parked();
        chat.read_with(cx, |c, cx| {
            (c.aside.selection.read(cx).paragraphs())
                .map(|(_, text)| text.to_owned())
                .collect()
        })
    }

    #[gpui::test]
    fn exchanges_copy_in_reading_order_and_show_answers_as_they_stream(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, vec![(1, live(1, ""))], 0);
        let chat = &chats[0];
        let mut with = live(2, "");
        let mut streaming = exchange("b", AsideStatus::Thinking {});
        streaming.answer = "Partly".into();
        with.aside = Some(AsideView {
            mid_turn: false,
            no_context: false,
            exchanges: vec![exchange("a", AsideStatus::Answered {}), streaming],
        });
        serve_live(cx, vec![(1, with.clone())], 1);
        assert_eq!(
            drawn(chat, cx),
            ["a", "About a.", "one", "two", "b", "Partly"],
            "each question before its answer, the streaming one's so far"
        );

        // An answer drawn again with fewer paragraphs leaves none behind.
        let streaming = &mut with.aside.as_mut().unwrap().exchanges[1];
        streaming.answer = "Part one\n\nPart two".into();
        serve_live(cx, vec![(1, with.clone())], 2);
        assert_eq!(drawn(chat, cx)[5..], ["Part one", "Part two"]);
        let streaming = &mut with.aside.as_mut().unwrap().exchanges[1];
        streaming.answer = "Partly".into();
        serve_live(cx, vec![(1, with.clone())], 3);
        assert_eq!(drawn(chat, cx)[5..], ["Partly"]);

        // The same shape in a different aside starts over.
        let mut other = with.clone();
        other.aside.as_mut().unwrap().exchanges[0].question = "z".into();
        serve_live(cx, vec![(1, other)], 4);
        assert_eq!(drawn(chat, cx)[0], "z");
        assert_eq!(drawn(chat, cx).len(), 6);

        // A failure keeps what was answered above it.
        let failed = &mut with.aside.as_mut().unwrap().exchanges[1];
        failed.answer = "Partly, then".into();
        failed.status = AsideStatus::Failed {
            message: "it broke".into(),
        };
        serve_live(cx, vec![(1, with)], 5);
        assert_eq!(
            drawn(chat, cx),
            [
                "a",
                "About a.",
                "one",
                "two",
                "b",
                "Partly, then",
                "it broke"
            ]
        );

        // A new side question leaves nothing of the old one to copy.
        let mut new = live(3, "");
        new.aside = Some(AsideView {
            mid_turn: false,
            no_context: false,
            exchanges: vec![exchange("c", AsideStatus::Thinking {})],
        });
        serve_live(cx, vec![(1, new)], 6);
        assert_eq!(drawn(chat, cx), ["c"]);
    }

    #[gpui::test]
    fn esc_in_the_field_gives_the_keys_to_a_question_and_keeps_it(cx: &mut TestAppContext) {
        let mut with = asking(&[(3, false)]);
        with.aside = Some(AsideView {
            mid_turn: true,
            no_context: false,
            exchanges: vec![exchange("a", AsideStatus::Answered {})],
        });
        let (chat, cx) = asked(cx, with);
        let chat = &chat;
        chat.update_in(cx, |c, window, cx| {
            let field = c.aside.input.focus_handle(cx);
            window.focus(&field, cx);
        });
        // The field has focus: a digit is its text.
        cx.simulate_keystrokes("2");
        assert!(picks(chat, cx).is_empty());
        let field = chat.read_with(cx, |c, cx| c.aside.input.read(cx).text().to_owned());
        assert_eq!(field, "2");
        cx.simulate_keystrokes("escape");
        let focused = chat.update_in(cx, |c, window, cx| {
            c.aside.input.focus_handle(cx).is_focused(window)
        });
        assert!(!focused);
        assert!(
            chat.read_with(cx, |c, _| c.aside.shown.is_some()),
            "the panel stays"
        );
        cx.simulate_keystrokes("2");
        assert_eq!(picks(chat, cx), [vec!["o1".to_owned()]]);
    }

    #[test]
    fn a_side_question_is_btw_and_a_word() {
        assert_eq!(question("/btw why?"), Some("why?"));
        assert_eq!(question("  /btw   why\nmore  "), Some("why\nmore"));
        assert_eq!(question("/btw"), None);
        assert_eq!(question("/btw   "), None);
        assert_eq!(question("/btwx why"), None);
        assert_eq!(question("why /btw x"), None);
    }

    #[test]
    fn the_command_is_offered_only_where_asides_are_answered() {
        assert!(command(Harness::Claude, "/b").is_some());
        assert!(command(Harness::Claude, "/btw why").is_none());
        assert!(command(Harness::Claude, "text").is_none());
        assert!(command(Harness::Codex, "/b").is_none());
    }
}
