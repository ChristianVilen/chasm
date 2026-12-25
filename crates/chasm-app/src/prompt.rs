//! The window's prompts (`Window::prompt`, GPUI's own included) as a
//! chasm sheet, where the system draws none: on Linux and Windows, and in
//! a dev-controlled window, which is hidden so a native sheet wouldn't
//! show.
//!
//! The title and detail wrap in the panel. Enter answers the first button
//! that isn't a cancel, Esc the cancel button, if there is one.

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, PromptButton,
    PromptHandle, PromptLevel, PromptResponse, RenderablePromptHandle, SharedString, Window,
    actions, div, prelude::*,
};

use crate::sheet::{Look, ModalAlign, ModalShell, button, kbd, modal_shell};
use crate::style;
use crate::style::Typed as _;

actions!(prompt, [Confirm, Cancel]);

const KEY_CONTEXT: &str = "Prompt";

pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", Confirm, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(KEY_CONTEXT)),
    ]);
}

/// Draws the app's prompts as [`Prompt`] sheets where the system has no
/// sheet to show, or where `controlled` hides the window.
pub fn install(controlled: bool, cx: &mut App) {
    if controlled || !cfg!(target_os = "macos") {
        cx.set_prompt_builder(build);
    }
}

fn build(
    level: PromptLevel,
    message: &str,
    detail: Option<&str>,
    buttons: &[PromptButton],
    handle: PromptHandle,
    window: &mut Window,
    cx: &mut App,
) -> RenderablePromptHandle {
    let view = cx.new(|cx| Prompt {
        level,
        message: SharedString::from(message.to_owned()),
        detail: detail
            .filter(|d| !d.trim().is_empty())
            .map(|d| SharedString::from(d.to_owned())),
        buttons: buttons.to_vec(),
        focus: cx.focus_handle(),
    });
    handle.with_view(view, window, cx)
}

pub struct Prompt {
    level: PromptLevel,
    message: SharedString,
    detail: Option<SharedString>,
    buttons: Vec<PromptButton>,
    focus: FocusHandle,
}

impl EventEmitter<PromptResponse> for Prompt {}

impl Focusable for Prompt {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Prompt {
    /// What Enter answers: the first button that isn't a cancel, or the
    /// only one.
    fn default_answer(&self) -> Option<usize> {
        (self.buttons.iter().position(|b| !b.is_cancel()))
            .or_else(|| (self.buttons.len() == 1).then_some(0))
    }

    /// What Esc answers: the cancel button, or the only one.
    fn cancel_answer(&self) -> Option<usize> {
        (self.buttons.iter().position(PromptButton::is_cancel))
            .or_else(|| (self.buttons.len() == 1).then_some(0))
    }

    fn answer(ix: Option<usize>, cx: &mut Context<Self>) {
        if let Some(ix) = ix {
            cx.emit(PromptResponse(ix));
        }
    }
}

impl Render for Prompt {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let primary = self.default_answer();
        let cancel = self.cancel_answer();
        let danger = matches!(self.level, PromptLevel::Critical);
        // The answer Enter gives sits at the right, as on macOS.
        let buttons = (self.buttons.iter().enumerate().rev()).map(|(ix, b)| {
            let look = if Some(ix) == primary && Some(ix) != cancel {
                if danger { Look::Danger } else { Look::Plain }
            } else {
                Look::Quiet
            };
            let id = SharedString::from(format!("prompt-button-{ix}"));
            button(id.clone(), b.label().clone(), look)
                .debug_selector(move || id.to_string())
                .children(crate::dev_control::maybe_target(move || {
                    format!("prompt-button-{ix}")
                }))
                .when(Some(ix) == cancel && Some(ix) != primary, |el| {
                    el.child(kbd("esc", look))
                })
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(PromptResponse(ix));
                }))
        });
        let content = div()
            .flex()
            .flex_col()
            .gap(style::r(12.))
            .px(style::r(18.))
            .py(style::r(16.))
            .child(
                div()
                    .debug_selector(|| "prompt-message".to_owned())
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .ty(crate::sheet::TITLE)
                    .text_color(style::strong())
                    .child(self.message.clone()),
            )
            .children(self.detail.clone().map(|detail| {
                div()
                    .debug_selector(|| "prompt-detail".to_owned())
                    .min_w_0()
                    .ty(style::ty::LABEL)
                    .text_color(style::text2())
                    .child(detail)
            }))
            .child(
                div()
                    .pt(style::r(4.))
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(style::r(8.))
                    .children(buttons),
            );
        // A prompt fills the window over everything else in it.
        div().size_full().child(
            modal_shell(
                ModalShell {
                    backdrop_id: "prompt-backdrop".into(),
                    panel_id: "prompt-panel".into(),
                    key_context: KEY_CONTEXT,
                    focus: &self.focus,
                    width: style::r(420.),
                    align: ModalAlign::Center,
                    clip: false,
                    stop_panel_click: true,
                    in_place: false,
                },
                window,
                |panel| panel.child(content).into_any_element(),
            )
            .debug_selector(|| "prompt".to_owned())
            .cursor_default()
            .on_action(cx.listener(move |_, _: &Confirm, _, cx| Self::answer(primary, cx)))
            .on_action(cx.listener(move |_, _: &Cancel, _, cx| Self::answer(cancel, cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{
        Modifiers, PromptLevel, TestAppContext, VisualTestContext, Window, div, prelude::*,
    };

    struct Empty;

    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    fn mount(cx: &mut TestAppContext) -> &mut VisualTestContext {
        cx.update(|cx| {
            super::init(cx);
            cx.set_prompt_builder(super::build);
        });
        let (_, cx) = cx.add_window_view(|_, _| Empty);
        cx
    }

    /// Opens a prompt; the cell gets its answer.
    fn ask(cx: &mut VisualTestContext) -> Rc<Cell<Option<usize>>> {
        let answer = cx.update(|window, cx| {
            window.prompt(
                PromptLevel::Info,
                "Turn on the thing?",
                Some("A long explanation of what the thing does, which wraps in the panel."),
                &["Turn On", "Cancel"],
                cx,
            )
        });
        let got = Rc::new(Cell::new(None));
        let set = got.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |_| set.set(answer.await.ok())).detach();
        });
        cx.run_until_parked();
        got
    }

    fn answered(cx: &mut VisualTestContext, answer: Rc<Cell<Option<usize>>>) -> Option<usize> {
        cx.run_until_parked();
        answer.get()
    }

    #[gpui::test]
    fn draws_its_title_detail_and_buttons_in_the_window(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let _answer = ask(cx);
        assert!(!cx.has_pending_prompt(), "no system prompt");
        for part in [
            "prompt",
            "prompt-message",
            "prompt-detail",
            "prompt-button-0",
        ] {
            assert!(cx.debug_bounds(part).is_some(), "{part} drawn");
        }
        let panel = cx.debug_bounds("prompt").unwrap();
        let detail = cx.debug_bounds("prompt-detail").unwrap();
        assert!(
            panel.contains(&detail.origin),
            "the detail is in the window"
        );
        // Turn On, the answer Enter gives, at the right of Cancel.
        let on = cx.debug_bounds("prompt-button-0").unwrap();
        let cancel = cx.debug_bounds("prompt-button-1").unwrap();
        assert!(on.left() > cancel.left());
    }

    #[gpui::test]
    fn a_click_answers_with_its_button(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let answer = ask(cx);
        let at = cx.debug_bounds("prompt-button-1").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        assert_eq!(answered(cx, answer), Some(1));
        assert!(cx.debug_bounds("prompt").is_none(), "the prompt went");
    }

    #[gpui::test]
    fn enter_answers_the_default_and_escape_cancels(cx: &mut TestAppContext) {
        let cx = mount(cx);
        let answer = ask(cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(answered(cx, answer), Some(0));

        let answer = ask(cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(answered(cx, answer), Some(1));
    }
}
