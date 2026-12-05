//! The composer under the dock: the session's draft in an editor, and what
//! sending it does now. Enter sends, or queues while a turn runs; ⌘Enter
//! steers the running turn; Esc in an empty composer interrupts it.

use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_protocol::{Action, LiveSnapshot, SendMode};
use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable, FontWeight, KeyBinding, SharedString, Window,
    actions, div, font, prelude::*, px,
};

use super::{ChatView, Mode};
use crate::actions::{Actions, Busy};
use crate::style;

actions!(composer, [Send, Steer, Stop]);

const CONTEXT: &str = "Composer";

/// Binds the composer's keys, over the editor's own: call after
/// [`chasm_editor::init`].
pub fn init(cx: &mut App) {
    let ctx = Some("Composer > Editor");
    cx.bind_keys([
        KeyBinding::new("enter", Send, ctx),
        KeyBinding::new("cmd-enter", Steer, ctx),
        KeyBinding::new("escape", Stop, ctx),
    ]);
}

/// The dark prototype's composer text.
fn editor_style() -> EditorStyle {
    let palette = chasm_ui::theme::Palette::dark();
    EditorStyle {
        font: font(chasm_editor::platform::ui_font()),
        font_size: style::size::S13_5,
        line_height: style::size::S13_5 * style::size::LINE_HEIGHT,
        padding_x: px(14.),
        padding_top: px(11.),
        padding_bottom: px(4.),
        text: style::text().into(),
        heading: style::text().into(),
        caret: style::accent().into(),
        grow_rows: Some((2, 12)),
        ..palette.editor_style()
    }
}

/// What the session's turn allows the composer to do.
pub(super) struct Turn {
    /// The running turn, which a steer or an interrupt addresses.
    pub running: Option<chasm_model::TurnId>,
    /// A request Chasm doesn't understand is open: only deny and interrupt.
    pub unsupported: bool,
}

impl Turn {
    pub fn of(live: Option<&LiveSnapshot>) -> Self {
        let state = live.map(|l| &l.state);
        Self {
            running: state.and_then(|s| match &s.turn {
                chasm_model::TurnState::Running { turn, .. } => Some(*turn),
                chasm_model::TurnState::Idle {} => None,
            }),
            unsupported: state.is_some_and(|s| {
                s.open_requests
                    .iter()
                    .any(|r| matches!(r.req, chasm_model::Request::Unsupported { .. }))
            }),
        }
    }
}

impl ChatView {
    /// The composer's editor, holding the session's draft. It isn't
    /// focused: the host focuses an active chat's composer when it means to.
    pub(super) fn new_editor(
        session: chasm_model::SessionId,
        mode: Mode,
        actions: &Entity<Actions>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Editor> {
        let text = actions
            .read(cx)
            .draft(session)
            .map(|d| d.text().to_owned())
            .unwrap_or_default();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new(&text, cx);
            editor.set_markdown(false, cx);
            editor.set_style(editor_style(), cx);
            editor.set_read_only(mode != Mode::Active, cx);
            let end = text.len();
            editor.select_range(end..end, cx);
            editor
        });
        cx.subscribe(&editor, |this, editor, event: &EditorEvent, cx| {
            if *event == EditorEvent::Edited {
                let text = editor.read(cx).text().to_owned();
                if this.draft_text(cx) != text {
                    let session = this.session;
                    this.actions
                        .update(cx, |a, cx| a.edited(session, &text, cx));
                }
            }
        })
        .detach();
        let handle = editor.read(cx).focus_handle(cx);
        cx.on_blur(&handle, window, |this, _, cx| {
            let session = this.session;
            this.actions.update(cx, |a, cx| a.flush(session, cx));
        })
        .detach();
        editor
    }

    fn draft_text(&self, cx: &App) -> String {
        self.actions
            .read(cx)
            .draft(self.session)
            .map(|d| d.text().to_owned())
            .unwrap_or_default()
    }

    /// Shows the draft's text if it changed other than by typing: chasmd's
    /// draft, a send clearing it, or a rejected send restoring it.
    pub(super) fn sync_editor(&mut self, cx: &mut Context<Self>) {
        let text = self.draft_text(cx);
        self.editor.update(cx, |editor, cx| {
            if editor.text() != text {
                editor.set_text(&text, cx);
                let end = text.len();
                editor.select_range(end..end, cx);
            }
        });
    }

    fn send(&mut self, mode: SendMode, cx: &mut Context<Self>) {
        if self.mode != Mode::Active {
            return;
        }
        let turn = Turn::of(self.live_snapshot(cx).as_deref());
        if turn.unsupported {
            return;
        }
        // A steer needs a turn to land in; without one it is a prompt.
        let mode = match (mode, turn.running) {
            (SendMode::Steer, None) => SendMode::Queue,
            (mode, _) => mode,
        };
        let session = self.session;
        self.actions.update(cx, |a, cx| a.send(session, mode, cx));
    }

    pub(super) fn interrupt(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Active {
            return;
        }
        let Some(turn) = Turn::of(self.live_snapshot(cx).as_deref()).running else {
            return;
        };
        let session = self.session;
        self.actions.update(cx, |a, cx| {
            a.act(
                Busy::Interrupt(session),
                Action::Interrupt { session, turn },
                cx,
            )
        });
    }

    pub(super) fn composer(&self, cx: &Context<Self>) -> AnyElement {
        let turn = Turn::of(self.live_ref(cx));
        let can_act = self.hub.read(cx).state().can_act();
        let actions = self.actions.read(cx);
        let draft = actions.draft(self.session);
        let empty = draft.is_none_or(|d| d.text().trim().is_empty());
        let sending = draft.is_some_and(|d| d.sending());
        let conflict = draft.is_some_and(|d| d.conflict().is_some());
        let stopping = actions.is_busy(&Busy::Interrupt(self.session));

        let foot_action = if turn.running.is_some() && empty {
            let enabled = can_act && !stopping;
            send_button(
                "stop",
                if stopping { "Stopping…" } else { "Stop" },
                "esc",
                false,
                enabled,
            )
            .child(
                div()
                    .size(px(8.))
                    .rounded(style::radius::R2)
                    .bg(style::text2()),
            )
            .when(enabled, |b| {
                b.on_click(cx.listener(|this, _, _, cx| this.interrupt(cx)))
            })
            .into_any_element()
        } else {
            let enabled = can_act && !empty && !sending && !conflict && !turn.unsupported;
            let (label, key) = if turn.running.is_some() {
                ("Queue", "↵")
            } else {
                ("Send", "↵")
            };
            send_button("send", label, key, !empty, enabled)
                .when(enabled, |b| {
                    b.on_click(cx.listener(|this, _, _, cx| this.send(SendMode::Queue, cx)))
                })
                .into_any_element()
        };
        let hint = if turn.unsupported {
            Some("Deny the request or interrupt to go on".to_owned())
        } else if !can_act {
            Some("Offline: the draft is saved once chasmd is back".to_owned())
        } else if turn.running.is_some() && !empty {
            Some("⌘↵ steer".to_owned())
        } else {
            None
        };

        let editor_box = div()
            .w_full()
            .max_w(px(752.))
            .flex()
            .flex_col()
            .border_1()
            .border_color(style::edge())
            .rounded(style::radius::R10)
            .bg(style::panel())
            .child(div().relative().child(self.editor.clone()).when(
                empty && draft.is_none_or(|d| d.text().is_empty()),
                |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(11.))
                            .left(px(14.))
                            .text_size(style::size::S13_5)
                            .text_color(style::faint())
                            .child(if turn.running.is_some() {
                                "Queue a follow-up, or steer with ⌘↵"
                            } else {
                                "Message Claude"
                            }),
                    )
                },
            ))
            .child(
                div()
                    .h(px(30.))
                    .px(px(12.))
                    .pb(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .text_size(style::size::S11_5)
                    .text_color(style::faint())
                    .child(div().flex_1())
                    .children(hint.map(|h| div().child(SharedString::from(h))))
                    .child(foot_action),
            );

        div()
            .when(self.mode == Mode::Active, |d| d.key_context(CONTEXT))
            .on_action(cx.listener(|this, _: &Send, _, cx| this.send(SendMode::Queue, cx)))
            .on_action(cx.listener(|this, _: &Steer, _, cx| this.send(SendMode::Steer, cx)))
            .on_action(cx.listener(|this, _: &Stop, _, cx| {
                let running = Turn::of(this.live_ref(cx)).running.is_some();
                if running && this.draft_text(cx).trim().is_empty() {
                    this.interrupt(cx);
                } else {
                    // The editor's own Escape.
                    cx.propagate();
                }
            }))
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .px(px(24.))
            .pb(px(16.))
            .children(self.draft_bar(cx))
            .child(editor_box)
            .into_any_element()
    }

    /// A read-only chat's stand-in for the composer: what waits in the
    /// session, and that a click makes the chat the active one.
    pub(super) fn focus_bar(&self, cx: &Context<Self>) -> AnyElement {
        let live = self.live_ref(cx);
        let waiting = live.map_or(0, |l| l.state.open_requests.len());
        let status = if waiting > 0 {
            Some((
                style::wait(),
                if waiting == 1 {
                    "Waiting for you".to_owned()
                } else {
                    format!("{waiting} requests waiting")
                },
            ))
        } else if Turn::of(live).running.is_some() {
            Some((style::text2(), "Working…".to_owned()))
        } else {
            None
        };
        let has_draft = self
            .actions
            .read(cx)
            .draft(self.session)
            .is_some_and(|d| !d.text().trim().is_empty());
        div()
            .id("focus-bar")
            .flex_none()
            .w_full()
            .flex()
            .justify_center()
            .px(px(24.))
            .pb(px(12.))
            .child(
                div()
                    .w_full()
                    .max_w(px(752.))
                    .h(px(30.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(style::radius::R8)
                    .border_1()
                    .border_color(style::border())
                    .text_size(style::size::S12)
                    .text_color(style::faint())
                    .cursor_pointer()
                    .hover(|s| s.border_color(style::edge()).text_color(style::text2()))
                    .children(
                        status.map(|(tone, text)| {
                            div().text_color(tone).child(SharedString::from(text))
                        }),
                    )
                    .when(has_draft, |d| d.child(div().child("Unsent draft")))
                    .child(div().flex_1())
                    .child("Click to focus"),
            )
            .into_any_element()
    }

    /// A conflict with the draft chasmd has, or why something failed.
    fn draft_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let actions = self.actions.read(cx);
        let session = self.session;
        if let Some(theirs) = actions.draft(session).and_then(|d| d.conflict()) {
            let preview = theirs.text.lines().next().unwrap_or("").to_owned();
            return Some(
                bar(style::wait())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(SharedString::from(format!(
                                "This draft changed elsewhere: “{preview}”"
                            ))),
                    )
                    .child(link("keep-mine", "Keep mine").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.actions.update(cx, |a, cx| a.keep_mine(session, cx))
                        },
                    )))
                    .child(link("take-theirs", "Use theirs").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.actions.update(cx, |a, cx| a.take_theirs(session, cx))
                        },
                    )))
                    .into_any_element(),
            );
        }
        let message = actions.notice(session).map(str::to_owned).or_else(|| {
            actions
                .draft(session)
                .and_then(|d| d.error())
                .map(|e| format!("The draft isn't saved: {e}"))
        })?;
        Some(
            bar(style::fail())
                .child(div().flex_1().min_w_0().child(SharedString::from(message)))
                .child(
                    link("dismiss", "Dismiss").on_click(cx.listener(move |this, _, _, cx| {
                        this.actions
                            .update(cx, |a, cx| a.dismiss_notice(session, cx))
                    })),
                )
                .into_any_element(),
        )
    }
}

fn bar(tone: gpui::Rgba) -> Div {
    div()
        .w_full()
        .max_w(px(752.))
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(10.))
        .py(px(6.))
        .rounded(style::radius::R8)
        .border_1()
        .border_color(style::alpha(tone, 0.4))
        .bg(style::alpha(tone, 0.08))
        .text_size(style::size::S12)
        .text_color(style::text2())
}

fn link(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .text_color(style::accent())
        .cursor_pointer()
        .hover(|s| s.text_color(style::strong()))
        .child(label)
}

/// The composer's main button, with its key.
fn send_button(
    id: &'static str,
    label: &'static str,
    key: &'static str,
    primary: bool,
    enabled: bool,
) -> gpui::Stateful<Div> {
    let (bg, fg) = if primary && enabled {
        (style::accent(), style::bg())
    } else {
        (style::panel2(), style::text2())
    };
    div()
        .id(id)
        .flex_none()
        .flex()
        .flex_row_reverse()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(9.))
        .rounded(style::radius::R6)
        .bg(bg)
        .text_color(fg)
        .text_size(style::size::S12)
        .font_weight(FontWeight::MEDIUM)
        .when(!enabled, |b| b.opacity(0.45))
        .when(enabled, |b| b.cursor_pointer())
        .child(div().text_size(style::size::S11).opacity(0.7).child(key))
        .child(label)
}
