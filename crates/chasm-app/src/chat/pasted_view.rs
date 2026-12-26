//! A pasted text of the composer's, whole, in a view over the window, as a
//! tool's output view is: a click on its tile opens it. Its lines are
//! numbered and select and copy as the transcript's do; Copy copies the
//! whole text and Insert as text puts it into the message in place of the
//! tile. Esc, the close button and a press beside it close it, and focus
//! goes back to where it was.

use crate::chat::viewer::ImageHost as _;
use std::rc::Rc;

use chasm_model::Attachment;
use chasm_ui::selectable::{self, Scroller, Select, TextSelection};
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, FocusHandle, Focusable, KeyBinding,
    ListAlignment, ListState, MouseButton, SharedString, Subscription, Window, actions, div, list,
    prelude::*, px,
};

use super::attachments::{self, Pasted, TextPreview};
use super::output::CopyOf;
use super::output_view::{
    self, DIGIT, KEY_LINES, OutputBottom, OutputLineDown, OutputLineUp, OutputPageDown,
    OutputPageUp, OutputTop,
};
use super::{ChatView, Mode, rows};
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

actions!(
    chat,
    [
        /// Closes the pasted text's view.
        ClosePasted,
    ]
);

/// The view's key context.
const CONTEXT: &str = "ChatPasted";
/// Its lines', which the keys that move them are bound in.
const TEXT_CONTEXT: &str = "ChatPastedText";

/// Binds the view's keys: esc, and the output view's keys that move its
/// lines.
pub(super) fn bind_keys(cx: &mut App) {
    let text = Some(TEXT_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", ClosePasted, Some(CONTEXT)),
        KeyBinding::new("home", OutputTop, text),
        KeyBinding::new(chasm_editor::secondary!("up"), OutputTop, text),
        KeyBinding::new("end", OutputBottom, text),
        KeyBinding::new(chasm_editor::secondary!("down"), OutputBottom, text),
        KeyBinding::new("pageup", OutputPageUp, text),
        KeyBinding::new("pagedown", OutputPageDown, text),
        KeyBinding::new("up", OutputLineUp, text),
        KeyBinding::new("down", OutputLineDown, text),
    ]);
}

/// The pasted text shown, and how.
pub(super) struct PastedView {
    /// Its attachment, which the composer still has while it shows.
    attachment: Attachment,
    preview: TextPreview,
    /// The text its lines are of, once read.
    text: Option<SharedString>,
    /// Its lines, each a paragraph of `selection`.
    lines: Rc<[SharedString]>,
    list: ListState,
    selection: Entity<TextSelection>,
    focus: FocusHandle,
    /// What had focus when it opened.
    restore: Option<FocusHandle>,
    /// Closes the view when focus goes to something else in the window.
    _blur: Subscription,
    /// Closes it when the window comes back with focus taken from it.
    _back: Subscription,
}

impl ChatView {
    /// The pasted text's view is open and has the keys.
    pub(super) fn pasted_focused(&self, window: &Window, cx: &App) -> bool {
        (self.pasted_view.as_ref()).is_some_and(|view| {
            view.selection.focus_handle(cx).is_focused(window)
                || view.focus.contains_focused(window, cx)
        })
    }

    /// Shows pasted text `attachment` of the composer whole, over the
    /// window.
    pub(super) fn open_pasted(
        &mut self,
        attachment: &Attachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Attachment::Text { blob, .. } = attachment else {
            return;
        };
        self.dismiss_viewer(window, cx);
        self.dismiss_output(window, cx);
        self.dismiss_pasted(window, cx);
        let restore = window.focused(cx);
        let focus = cx.focus_handle();
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        let selection = cx.new(TextSelection::new);
        selection.update(cx, |s, _| {
            s.set_scroller(Some(Scroller::List(list.clone())))
        });
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        // The keys that copy and select all work from the start.
        window.focus(&selection.focus_handle(cx), cx);
        let blur = cx.on_focus_out(&focus, window, |this, _, window, cx| {
            if !window.is_window_active() {
                return;
            }
            this.yield_pasted(window, cx);
            // Told before the frame is over, when a notification asks for
            // no other.
            cx.defer_in(window, |_, _, cx| cx.notify());
        });
        let back = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active()
                && this.pasted_view.is_some()
                && !this.pasted_focused(window, cx)
            {
                this.yield_pasted(window, cx);
            }
        });
        self.pasted_view = Some(PastedView {
            attachment: attachment.clone(),
            preview: attachments::open_text(blob, cx),
            text: None,
            lines: Rc::from([]),
            list,
            selection,
            focus,
            restore,
            _blur: blur,
            _back: back,
        });
        cx.notify();
    }

    /// Closes the pasted text's view and gives focus back to where it was.
    pub(super) fn dismiss_pasted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.pasted_view.take() {
            if let Some(restore) = view.restore {
                window.focus(&restore, cx);
            }
            cx.notify();
        }
    }

    /// Closes the view, leaving focus where something else put it.
    fn yield_pasted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = &mut self.pasted_view {
            view.restore = None;
        }
        self.dismiss_pasted(window, cx);
    }

    /// Puts the viewed text into the message in place of its tile.
    fn insert_pasted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(attachment) = self.pasted_view.as_ref().map(|v| v.attachment.clone()) else {
            return;
        };
        self.dismiss_pasted(window, cx);
        self.edit_as_text(&attachment, window, cx);
    }

    /// Brings the view's lines up to what is read of its text.
    fn sync_pasted(&mut self, pasted: &Pasted, window: &Window, cx: &mut Context<Self>) {
        let Some(view) = &mut self.pasted_view else {
            return;
        };
        let text = pasted.shown().map(|shown| shown.text.clone());
        if view.text == text {
            return;
        }
        let lines = text
            .as_deref()
            .map(output_view::lines_of)
            .unwrap_or_default();
        let line = style::ty::CAPTION.code().line.to_pixels(window.rem_size());
        view.list.reset_with_uniform_height(lines.len(), line);
        view.selection.update(cx, |s, cx| {
            s.clear(cx);
            s.set_paragraphs(0, lines.iter().cloned());
        });
        view.text = text;
        view.lines = lines.into();
    }

    /// Line `ix` of the viewed text, numbered from one.
    fn pasted_line(&self, ix: usize) -> AnyElement {
        let Some(view) = &self.pasted_view else {
            return div().into_any_element();
        };
        let Some(text) = view.lines.get(ix) else {
            return div().into_any_element();
        };
        let ty = style::ty::CAPTION.code();
        let select = Select {
            state: view.selection.clone(),
            key: (0, ix),
            color: chasm_ui::theme::Palette::current().selection,
            registry: None,
        };
        let digits = view.lines.len().to_string().len().max(3);
        div()
            .flex()
            .items_start()
            .pl(style::space::S12)
            .pr(style::space::S16)
            .min_h(ty.line)
            .ty(ty)
            .child(
                div()
                    .flex_none()
                    .w(style::r(DIGIT * digits as f32))
                    .mr(style::space::S12)
                    .flex()
                    .justify_end()
                    .text_color(style::faint())
                    .child(SharedString::from((ix + 1).to_string())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(style::soft())
                    .child(rows::plain(text.clone()).selectable(Some(select))),
            )
            .into_any_element()
    }

    /// The open pasted text's view, over the window. One whose tile the
    /// composer no longer has closes.
    pub(super) fn render_pasted(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.pasted_view.as_ref()?;
        let attachment = view.attachment.clone();
        if !self.shown_attachments(cx).contains(&attachment) {
            cx.defer_in(window, |this, window, cx| this.dismiss_pasted(window, cx));
            return None;
        }
        let Attachment::Text {
            blob, bytes, lines, ..
        } = &attachment
        else {
            return None;
        };
        let pasted = view.preview.shown(cx);
        self.sync_pasted(&pasted, window, cx);

        let insert = (self.mode == Mode::Active
            && self.answering.is_none()
            && attachment.terminal().is_none()
            && pasted.shown().is_some())
        .then(|| {
            div()
                .id("pasted-insert")
                .debug_selector(|| "pasted-insert".to_owned())
                .flex_none()
                .h(style::height::H24)
                .px(style::space::S9)
                .flex()
                .items_center()
                .rounded(style::radius::R5)
                .border_1()
                .border_color(style::border())
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
                .child("Insert as text")
                .on_click(
                    cx.listener(|this, _: &ClickEvent, window, cx| this.insert_pasted(window, cx)),
                )
        });
        let copy = pasted.shown().is_some().then(|| {
            let blob = blob.clone();
            self.copy_control(
                "pasted-copy",
                "Copy",
                CopyOf::Pasted(blob.clone()),
                move |this, cx| this.copy_pasted(&blob, cx),
                cx,
            )
            .bg(gpui::transparent_black())
        });
        let by_file = match self.by_file(cx).contains(&attachment) {
            true => format!("{}goes as a file", rows::DOT),
            false => String::new(),
        };
        let (glyph, title) = attachments::text_title(&attachment);
        let dir = match attachment.terminal() {
            Some(from) => format!("{}{}", rows::DOT, crate::paths::tilde(&from.dir)),
            None => String::new(),
        };
        let detail = format!(
            "{} {}{}{}{by_file}{dir}",
            crate::fmt::thousands((*lines).into()),
            if *lines == 1 { "line" } else { "lines" },
            rows::DOT,
            crate::fmt::bytes(*bytes)
        );
        let head = output_view::head()
            .child(icon(glyph, style::icon::I12).text_color(style::faint()))
            .child(
                div()
                    .flex_none()
                    .ty(style::ty::CAPTION)
                    .text_color(style::text())
                    .child(SharedString::from(title.clone())),
            )
            .child(
                rows::ellipsis(detail)
                    .flex_1()
                    .ty(style::ty::CAPTION)
                    .text_color(style::muted()),
            )
            .children(insert)
            .children(copy)
            .child(output_view::head_rule())
            .child(
                output_view::head_button("pasted-close", "Close")
                    .child(icon(Icon::X, style::icon::I11).text_color(style::muted()))
                    .tooltip_beside(|_, cx| crate::tooltip::keyed("Close", Some("esc"), cx))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.dismiss_pasted(window, cx)
                    }))
                    .children(crate::dev_control::maybe_target(|| "pasted-close")),
            );

        let view = self.pasted_view.as_ref()?;
        let say = |text: &'static str| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .ty(style::ty::LABEL)
                .text_color(style::faint())
                .child(text)
                .into_any_element()
        };
        let body = match &pasted {
            Pasted::Loading => say("Loading…"),
            Pasted::Gone => say(attachments::TEXT_GONE),
            Pasted::Shown(_) => list(
                view.list.clone(),
                cx.processor(|this, ix: usize, _, _| this.pasted_line(ix)),
            )
            .size_full()
            .py(style::space::S8)
            .into_any_element(),
        };
        let body = selectable::area(&view.selection, cx)
            .size_full()
            .child(body);
        let text = div()
            .id("pasted-text")
            .debug_selector(|| "pasted-text".to_owned())
            .key_context(TEXT_CONTEXT)
            .on_action(cx.listener(|this, _: &OutputTop, _, cx| {
                this.move_pasted(cx, |l| output_view::to_end(l, false))
            }))
            .on_action(cx.listener(|this, _: &OutputBottom, _, cx| {
                this.move_pasted(cx, |l| output_view::to_end(l, true))
            }))
            .on_action(cx.listener(|this, _: &OutputPageUp, _, cx| {
                this.move_pasted(cx, |l| output_view::page(l, -0.9))
            }))
            .on_action(cx.listener(|this, _: &OutputPageDown, _, cx| {
                this.move_pasted(cx, |l| output_view::page(l, 0.9))
            }))
            .on_action(cx.listener(|this, _: &OutputLineUp, window, cx| {
                this.move_pasted(cx, |l| output_view::step(l, -KEY_LINES, window))
            }))
            .on_action(cx.listener(|this, _: &OutputLineDown, window, cx| {
                this.move_pasted(cx, |l| output_view::step(l, KEY_LINES, window))
            }))
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(style::well())
            .child(body)
            .child(chasm_ui::scroll_edges::scroll_edges(
                "chat-pasted-view-edges",
                &view.list,
            ));
        let cut = pasted.shown().is_some_and(|shown| shown.cut);
        let foot = cut.then(|| {
            div()
                .flex_none()
                .px(style::space::S12)
                .py(style::space::S5)
                .bg(style::well())
                .border_t_1()
                .border_color(style::border())
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child("Later lines not shown · Copy copies all of it")
        });
        let panel = output_view::panel().child(head).child(text).children(foot);
        let overlay = div()
            .id("pasted-view")
            .debug_selector(|| "pasted-view".to_owned())
            .key_context(CONTEXT)
            .track_focus(&view.focus)
            .role(gpui::Role::Dialog)
            .aria_label(SharedString::from(title))
            .on_action(
                cx.listener(|this, _: &ClosePasted, window, cx| this.dismiss_pasted(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.dismiss_pasted(window, cx)),
            )
            .child(panel);
        Some(output_view::over_window(
            overlay,
            "pasted-view".into(),
            window,
        ))
    }

    /// The viewed text's lines.
    #[cfg(test)]
    pub(super) fn pasted_view_lines(&self) -> Vec<String> {
        (self.pasted_view.iter())
            .flat_map(|view| view.lines.iter().map(|line| line.to_string()))
            .collect()
    }

    /// Moves the viewed lines by `by`.
    fn move_pasted(&mut self, cx: &mut Context<Self>, by: impl FnOnce(&ListState)) {
        if let Some(view) = &self.pasted_view {
            by(&view.list);
            cx.notify();
        }
    }
}
