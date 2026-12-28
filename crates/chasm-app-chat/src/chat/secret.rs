//! The field exposes a document of bullets to the platform. Each offset
//! counts one bullet, regardless of the UTF-8 length of the hidden scalar.
use super::{
    ChatView, Mode,
    ui::{self, Tone},
};
use crate::{
    icons::Icon,
    style::{self, Typed as _},
};
use chasm_protocol::{
    FetchBody, FetchId, FetchReq,
    secret::{Answer, Label, Reply, Request},
};
use gpui::{
    AnyElement, App, Bounds, Context, ElementInputHandler, Entity, EntityInputHandler, FocusHandle,
    KeyDownEvent, MouseButton, Pixels, Point, UTF16Selection, Window, canvas, div, prelude::*,
};
use std::ops::Range;

#[cfg(test)]
mod tests;

pub(super) struct Card {
    id: String,
    label: Option<Label>,
    pending: Option<FetchId>,
    failed: bool,
    field: Entity<Field>,
    _observe: gpui::Subscription,
}

struct Field {
    focus: FocusHandle,
    value: String,
    anchor: usize,
    cursor: usize,
    marked: Option<Range<usize>>,
    error: Option<&'static str>,
    enabled: bool,
}

impl Field {
    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }
    fn len(&self) -> usize {
        self.value.chars().count()
    }
    fn mask(&self) -> String {
        "•".repeat(self.len())
    }
    fn select(&mut self, range: Range<usize>) {
        let len = self.len();
        self.anchor = range.start.min(len);
        self.cursor = range.end.min(len);
    }
    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        marking: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.enabled {
            return;
        }
        let r = range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        let index = |i| {
            self.value
                .char_indices()
                .nth(i)
                .map_or(self.value.len(), |(i, _)| i)
        };
        let start = index(r.start);
        let end = index(r.end).max(start);
        if !text.is_empty()
            && let Err(error) = Answer::validate_insert(text, self.value.len() - (end - start))
        {
            self.error = Some(error);
        } else {
            let at = self.value[..start].chars().count();
            self.value.replace_range(start..end, text);
            self.cursor = at + text.chars().count();
            self.anchor = self.cursor;
            self.marked = (marking && !text.is_empty()).then_some(at..self.cursor);
            self.error = None;
        }
        cx.notify();
    }
    fn take(&mut self) -> String {
        self.enabled = false;
        self.marked = None;
        self.anchor = 0;
        self.cursor = 0;
        self.error = None;
        std::mem::take(&mut self.value)
    }
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    fn paste_primary(&mut self, cx: &mut Context<Self>) {
        if !self.enabled {
            return;
        }
        if let Some(text) = chasm_editor::read_primary_text(cx) {
            self.replace(None, &text, false, cx);
        }
    }
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.enabled {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let key = &event.keystroke;
        let shortcut = key.modifiers.secondary(cx);
        let len = self.len();
        match key.key.as_str() {
            "a" if shortcut => self.select(0..len),
            "v" if shortcut => {
                if let Some(text) = chasm_editor::take_clipboard(cx)
                    .and_then(|item| item.text())
                    .filter(|s| !s.is_empty())
                {
                    self.replace(None, &text, false, cx);
                } else {
                    self.error = Some("Paste a nonempty text value.");
                }
            }
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            "insert" if key.modifiers == gpui::Modifiers::shift() => {
                self.paste_primary(cx);
            }
            "c" | "x" | "z" | "y" if shortcut => {}
            "enter" | "tab" => {}
            "left" | "right" | "home" | "end" => {
                let left = matches!(key.key.as_str(), "left" | "home");
                self.cursor = if shortcut || matches!(key.key.as_str(), "home" | "end") {
                    if left { 0 } else { len }
                } else if !key.modifiers.shift && self.cursor != self.anchor {
                    if left {
                        self.selection().start
                    } else {
                        self.selection().end
                    }
                } else if left {
                    self.cursor.saturating_sub(1)
                } else {
                    (self.cursor + 1).min(len)
                };
                if !key.modifiers.shift {
                    self.anchor = self.cursor;
                }
            }
            "backspace" | "delete" => {
                let mut range = self.selection();
                if range.is_empty() {
                    if key.key == "backspace" {
                        range.start = range.start.saturating_sub(1);
                    } else {
                        range.end = (range.end + 1).min(len);
                    }
                }
                self.replace(Some(range), "", false, cx);
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let len = self.len();
        let r = range.start.min(len)..range.end.min(len);
        *adjusted = Some(r.clone());
        Some("•".repeat(r.len()))
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.selection(),
            reversed: self.cursor < self.anchor,
        })
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, _: &mut Window, cx: &mut Context<Self>) {
        self.select(r);
        cx.notify();
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone()
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(r, text, false, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace(r, text, true, cx);
        if self.error.is_none()
            && let (Some(marked), Some(range)) = (&self.marked, selected)
        {
            let offset = |n| {
                marked.start
                    + text
                        .char_indices()
                        .scan(0, |total, (_, ch)| {
                            *total += ch.len_utf16();
                            Some(*total)
                        })
                        .take_while(|end| *end <= n)
                        .count()
            };
            self.select(offset(range.start)..offset(range.end));
        }
    }
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(bounds)
    }
    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let field = cx.entity();
        let focus = self.focus.clone();
        let focused = focus.is_focused(window);
        let range = self.selection();
        let len = self.len();
        let el = div()
            .id("secret-field")
            .debug_selector(|| "secret-field".into())
            .key_context("Secret")
            .track_focus(&self.focus)
            .cursor_text()
            .whitespace_nowrap()
            .relative()
            .flex()
            .items_center()
            .overflow_hidden()
            .h(style::height::H26)
            .px(style::space::S8)
            .bg(style::panel2())
            .border_1()
            .border_color(if focused {
                style::accent()
            } else {
                style::edge()
            })
            .rounded(style::radius::R6)
            .ty(style::ty::BODY.mono())
            .text_color(style::strong())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let el = el.on_mouse_down(
            MouseButton::Middle,
            cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
                cx.stop_propagation();
                this.paste_primary(cx);
                cx.notify();
            }),
        );
        el.on_key_down(cx.listener(Self::key))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        window.handle_input(&focus, ElementInputHandler::new(bounds, field), cx);
                    },
                )
                .absolute()
                .size_full(),
            )
            .when(!focused, |d| d.child(self.mask()))
            .when(focused, |d| {
                d.child(
                    div()
                        .flex()
                        .min_w_0()
                        .overflow_hidden()
                        .justify_end()
                        .child(div().flex_none().child("•".repeat(range.start))),
                )
                .child(if range.is_empty() {
                    div()
                        .debug_selector(|| "secret-caret".into())
                        .flex_none()
                        .w(style::border::HAIRLINE)
                        .h(style::space::S14)
                        .bg(style::accent())
                } else {
                    div()
                        .bg(style::accent())
                        .text_color(style::on_accent())
                        .child("•".repeat(range.len()))
                })
                .child(div().flex_none().child("•".repeat(len - range.end)))
            })
    }
}

impl ChatView {
    pub(super) fn secret_focused(&self, window: &Window, cx: &App) -> bool {
        self.secret
            .as_ref()
            .is_some_and(|c| c.field.read(cx).focus.is_focused(window))
    }
    pub(super) fn clear_secret(&mut self, cx: &mut Context<Self>) {
        if let Some(card) = self.secret.take() {
            card.field.update(cx, |field, cx| {
                field.take();
                cx.notify();
            });
        }
    }
    pub(super) fn sync_secret(&mut self, cx: &mut Context<Self>) {
        let id = self
            .live_ref(cx)
            .filter(|_| self.mode == Mode::Active && self.hub.read(cx).state().connected())
            .and_then(|l| l.secret.as_ref())
            .map(|p| p.id.clone());
        if self.secret.as_ref().map(|c| &c.id) == id.as_ref() {
            return;
        }
        self.clear_secret(cx);
        let Some(id) = id else {
            return;
        };
        let field = cx.new(|cx| Field {
            focus: cx.focus_handle(),
            value: String::new(),
            anchor: 0,
            cursor: 0,
            marked: None,
            error: None,
            enabled: true,
        });
        self.secret = Some(Card {
            id: id.clone(),
            label: None,
            pending: None,
            failed: false,
            _observe: cx.observe(&field, |_, _, cx| cx.notify()),
            field,
        });
        self.secret_fetch(Request::Inspect { id }, cx);
    }
    fn secret_fetch(&mut self, request: Request, cx: &mut Context<Self>) {
        let Some(card) = self.secret.as_mut() else {
            return;
        };
        if card.pending.is_some() {
            return;
        }
        let providing = matches!(request, Request::Provide { .. });
        let me = cx.weak_entity();
        let req = FetchReq::Secret {
            session: self.session,
            request,
        };
        card.pending = Some(self.hub.update(cx, |hub, _| {
            hub.fetch_then(req, me, move |chat, id, body, cx| {
                if providing && !matches!(body, Ok(FetchBody::Secret(Reply::Settled))) {
                    chat.actions.update(cx, |a, cx| {
                        a.set_notice(
                            chat.session,
                            "Could not confirm delivery. A fresh request may be needed.".into(),
                            cx,
                        )
                    });
                }
                let Some(card) = chat.secret.as_mut().filter(|c| c.pending == Some(id)) else {
                    return;
                };
                card.pending = None;
                match body {
                    Ok(FetchBody::Secret(Reply::Metadata(label))) => card.label = Some(label),
                    Ok(FetchBody::Secret(Reply::Settled)) => card.label = None,
                    _ => card.failed = true,
                }
                cx.notify();
            })
        }));
        cx.notify();
    }
    fn submit_secret(&mut self, id: &str, provide: bool, cx: &mut Context<Self>) {
        let Some(card) = self
            .secret
            .as_ref()
            .filter(|c| c.id == id && c.pending.is_none() && !c.failed && c.label.is_some())
        else {
            return;
        };
        if provide && !card.field.read(cx).valid() {
            return;
        }
        let value = card.field.update(cx, |field, cx| {
            cx.notify();
            field.take()
        });
        let id = id.to_owned();
        let request = if provide {
            let Ok(answer) = Answer::try_from(value) else {
                return;
            };
            Request::Provide { id, answer }
        } else {
            Request::Decline { id }
        };
        self.secret_fetch(request, cx);
    }
    pub(super) fn secret_card(&self, can_act: bool, cx: &Context<Self>) -> Option<AnyElement> {
        let card = self.secret.as_ref()?;
        let tone = style::ask();
        let base = ui::card(tone)
            .flex_none()
            .w_full()
            .max_w(style::column::MAX_WIDTH)
            .child(
                ui::card_head(Icon::StatusApproval, tone)
                    .child(ui::card_title().child("Secret requested")),
            );
        if card.failed {
            return Some(
                base.child(
                    ui::card_foot(false)
                        .child("Request unavailable. A fresh request may be needed."),
                )
                .into_any_element(),
            );
        }
        let label = card.label.as_ref()?;
        let field = card.field.read(cx);
        let button = |name: &'static str, provide: bool| {
            let enabled = can_act && card.pending.is_none() && (!provide || field.valid());
            let id = card.id.clone();
            ui::button(
                format!("secret-{name}"),
                name,
                if provide {
                    Tone::Primary
                } else {
                    Tone::Secondary
                },
                enabled,
            )
            .debug_selector(|| format!("secret-{name}"))
            .when(enabled, |b| {
                b.on_click(cx.listener(move |chat, _, _, cx| chat.submit_secret(&id, provide, cx)))
            })
        };
        const WARNING: &str = "Kept out of chat. Commands running as you can read this file and may print \
            its contents. Chasm deletes it when this turn ends or after 30 minutes, whichever comes first.";
        Some(
            base.child(
                div()
                    .px(style::space::S14)
                    .pb(style::space::S10)
                    .ty(style::ty::BODY)
                    .child(div().ty(style::ty::LABEL.mono()).child(label.name.clone()))
                    .child(div().child(label.purpose.clone())),
            )
            .child(
                ui::card_options(tone)
                    .p(style::space::S10)
                    .gap(style::space::S8)
                    .child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::muted())
                            .child(WARNING),
                    )
                    .when(field.enabled, |d| d.child(card.field.clone()))
                    .when_some(field.error, |d, e| {
                        d.child(
                            div()
                                .ty(style::ty::CAPTION)
                                .text_color(style::wait())
                                .child(e),
                        )
                    }),
            )
            .child(
                ui::card_foot(true)
                    .child(button("Provide", true))
                    .child(button("Decline", false)),
            )
            .into_any_element(),
        )
    }
}
impl Field {
    fn valid(&self) -> bool {
        self.enabled && self.marked.is_none() && self.error.is_none() && !self.value.is_empty()
    }
}
