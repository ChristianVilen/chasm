use super::*;
use crate::dev_control::target;
use gpui::{MouseMoveEvent, MouseUpEvent, img};

fn button(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .relative()
        .cursor_pointer()
        .flex_none()
        .px(style::space::S6)
        .py(style::space::S4)
        .rounded(style::radius::R4)
        .ty(style::ty::LABEL)
        .text_color(style::text2())
        .hover(|s| s.bg(style::hover()).text_color(style::strong()))
        .child(label)
        .child(target(id))
}

impl Browser {
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if self.editor.read(cx).is_composing() || self.address.read(cx).is_composing() {
            return;
        }
        match (&self.mode, key.key.as_str()) {
            (Mode::Address, "escape") if self.host.has_page() => {
                cx.stop_propagation();
                self.resume(cx);
                self.focus(window, cx);
            }
            (Mode::Frozen { crop: Some(_), .. }, "enter") if key.modifiers.platform => {
                cx.stop_propagation();
                if !event.is_held {
                    self.send(cx)
                }
            }
            (Mode::Capturing | Mode::Frozen { .. }, "escape") => {
                cx.stop_propagation();
                if !event.is_held && self.delivery == Delivery::Idle {
                    self.resume(cx);
                    self.focus(window, cx);
                }
            }
            _ => {}
        }
    }

    fn toolbar(&self, cx: &Context<Self>) -> Div {
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .h(style::height::H28)
            .px(style::space::S6)
            .bg(style::panel())
            .ty(style::ty::CAPTION)
            .text_color(style::muted());
        let bar = match &self.mode {
            Mode::Address => bar.child("Local browser"),
            Mode::Live => bar
                .child(button("browser-address", "Address").on_click(cx.listener(
                    |b, _: &ClickEvent, window, cx| {
                        b.host.hide();
                        b.mode = Mode::Address;
                        b.error = None;
                        b.focus(window, cx);
                        b.address
                            .update(cx, |e, cx| e.select_range(0..e.text().len(), cx));
                        cx.notify();
                    },
                )))
                .child(button("browser-reload", "Reload").on_click(cx.listener(
                    |b, _: &ClickEvent, _, cx| {
                        b.error = None;
                        b.host.load(None);
                        cx.notify();
                    },
                )))
                .child(
                    button("browser-annotate", "Annotate")
                        .text_color(style::accent())
                        .on_click(
                            cx.listener(|b, _: &ClickEvent, window, cx| b.freeze(window, cx)),
                        ),
                ),
            Mode::Capturing => bar.child("Capturing…"),
            Mode::Frozen { crop, .. } => bar
                .child(if crop.is_some() {
                    "Frozen"
                } else {
                    "Drag to mark an area"
                })
                .child(target("browser-frozen")),
        };
        let bar = bar.relative().child(div().flex_1());
        match self.mode {
            Mode::Address | Mode::Live
                if !matches!(self.mode, Mode::Address) || !self.host.has_page() =>
            {
                bar.child(
                    button("browser-close", "Close")
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(Close))),
                )
            }
            _ if self.delivery != Delivery::Idle => bar.child("Sending…"),
            _ => bar.child(button("browser-cancel", "Cancel").on_click(cx.listener(
                |b, _: &ClickEvent, w, cx| {
                    b.resume(cx);
                    b.focus(w, cx)
                },
            ))),
        }
    }

    fn open_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.address.read(cx).is_composing() {
            let url = self.address.read(cx).text().to_owned();
            self.load(&url, window, cx);
        }
    }

    fn start(&self, cx: &Context<Self>) -> Div {
        let mut page = div()
            .key_context("BrowserAddress")
            .on_action(cx.listener(|b, _: &OpenAddress, w, cx| b.open_address(w, cx)))
            .flex()
            .flex_col()
            .p(style::space::S16)
            .gap(style::space::S10)
            .child(div().ty(style::ty::LABEL).child("Open a local web page"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(style::space::S6)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .bg(style::panel2())
                            .p(style::space::S6)
                            .border_1()
                            .border_color(style::border())
                            .rounded(style::radius::R4)
                            .child(self.address.clone())
                            .child(target("browser-url")),
                    )
                    .child(
                        button("browser-go", "Open")
                            .text_color(style::accent())
                            .on_click(
                                cx.listener(|b, _: &ClickEvent, w, cx| b.open_address(w, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .ty(style::ty::CAPTION)
                    .text_color(style::muted())
                    .child("Enter a loopback URL such as localhost:5173"),
            );
        if let Some(jobs) = crate::resources::Latest::get(cx) {
            let mut seen = HashSet::new();
            for (p, job) in crate::resources::Ports::every(&jobs) {
                let here = self.worktree.is_some() && self.worktree == job.worktree;
                let own = matches!(job.owner, chasm_protocol::JobOwner::Agent{session} if session==self.owner);
                if !p.opens() || !(here || own) || !seen.insert(p.port) {
                    continue;
                }
                let id = SharedString::from(format!("browser-port-{}", p.port));
                page = page.child(
                    div()
                        .id(id.clone())
                        .relative()
                        .cursor_pointer()
                        .text_color(style::accent())
                        .ty(style::ty::LABEL)
                        .hover(|s| s.text_color(style::strong()))
                        .child(format!("localhost:{}", p.port))
                        .child(target(id))
                        .on_click(
                            cx.listener(move |b, _: &ClickEvent, w, cx| b.load(&p.url(), w, cx)),
                        ),
                );
            }
        }
        page
    }

    fn finish_drag(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Mode::Frozen {
            frame,
            size,
            drag,
            crop,
        } = &mut self.mode
        else {
            return;
        };
        if crop.is_some() {
            return;
        }
        let Some((a, b)) = drag else { return };
        *b = event.position - self.bounds.get().origin;
        let rect = capture::selection(*a, *b, *size);
        if rect.size.width < px(4.) || rect.size.height < px(4.) {
            *drag = None;
        } else {
            *crop = frame.crop(*size, rect);
            if crop.is_some() {
                window.focus(&self.editor.focus_handle(cx), cx);
            } else {
                *drag = None;
                self.error = Some("Could not crop the image. Select again.".into());
            }
        }
        cx.notify();
    }

    fn popover(&self, crop: &Crop, rect: Rect, window: &Window, cx: &Context<Self>) -> Div {
        let bounds = self.bounds.get().size;
        let width = style::r(290.)
            .to_pixels(window.rem_size())
            .min(bounds.width);
        let height = style::r(228.).to_pixels(window.rem_size());
        let left = rect.origin.x.min(bounds.width - width).max(px(0.));
        let below = rect.bottom() + px(6.);
        div()
            .absolute()
            .left(left)
            .map(|card| {
                if below + height <= bounds.height {
                    card.top(below)
                } else if rect.origin.y >= height {
                    card.bottom((bounds.height - rect.origin.y + px(6.)).max(px(0.)))
                } else {
                    card.bottom_0()
                }
            })
            .w(width)
            .p(style::space::S10)
            .flex()
            .flex_col()
            .gap(style::space::S6)
            .bg(style::panel())
            .border_1()
            .border_color(style::border())
            .rounded(style::radius::R8)
            .shadow_md()
            .ty(style::ty::LABEL)
            .child(target("browser-note"))
            .child(div().truncate().child(format!("To {}", self.title)))
            .child(
                img(crop.image.clone())
                    .w_full()
                    .h(style::r(60.))
                    .object_fit(gpui::ObjectFit::Contain),
            )
            .child(
                div()
                    .relative()
                    .p(style::space::S6)
                    .bg(style::bg())
                    .rounded(style::radius::R4)
                    .child(self.editor.clone())
                    .child(target("browser-comment")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .ty(style::ty::CAPTION)
                            .text_color(style::muted())
                            .child("⌘Enter to send"),
                    )
                    .child(div().flex_1())
                    .when(self.delivery == Delivery::Idle, |d| {
                        d.child(
                            button("browser-send", "Send (1)")
                                .bg(style::panel2())
                                .text_color(style::accent())
                                .on_click(cx.listener(|b, _: &ClickEvent, _, cx| b.send(cx))),
                        )
                    }),
            )
    }
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let visible = matches!(self.mode, Mode::Live | Mode::Capturing) && !self.covered.get();
        let host = Rc::downgrade(&self.host);
        let bounds = self.bounds.clone();
        let mut body = div().flex_1().min_h_0().relative().overflow_hidden().child(
            gpui::canvas(
                move |r, w, _| {
                    bounds.set(r);
                    r.intersect(&w.content_mask().bounds)
                },
                move |_, r, w, _| {
                    let Some(host) = host.upgrade() else { return };
                    if visible && r.size.width > px(0.) && r.size.height > px(0.) {
                        host.show(r, w)
                    } else {
                        host.hide()
                    }
                },
            )
            .absolute()
            .inset_0(),
        );
        match &self.mode {
            Mode::Address => body = body.child(self.start(cx)),
            Mode::Frozen {
                frame,
                size,
                drag,
                crop,
            } => {
                body = body.child(
                    img(frame.image.clone())
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(size.width)
                        .h(size.height),
                );
                if crop.is_none() {
                    body = body
                        .cursor(gpui::CursorStyle::Crosshair)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|b, e: &MouseDownEvent, w, cx| {
                                let p = e.position - b.bounds.get().origin;
                                if let Mode::Frozen { drag, .. } = &mut b.mode {
                                    b.error = None;
                                    *drag = Some((p, p));
                                    b.focus(w, cx);
                                    cx.notify();
                                }
                            }),
                        )
                        .on_mouse_move(cx.listener(|b, e: &MouseMoveEvent, _, cx| {
                            if e.pressed_button == Some(MouseButton::Left)
                                && let Mode::Frozen {
                                    drag: Some((_, end)),
                                    ..
                                } = &mut b.mode
                            {
                                *end = e.position - b.bounds.get().origin;
                                cx.notify();
                            }
                        }))
                        .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_drag))
                        .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_drag));
                }
                if let Some((start, end)) = drag {
                    let rect = capture::selection(*start, *end, *size);
                    body = body.child(
                        div()
                            .absolute()
                            .left(rect.origin.x)
                            .top(rect.origin.y)
                            .w(rect.size.width)
                            .h(rect.size.height)
                            .border_2()
                            .border_color(style::accent()),
                    );
                    if let Some(crop) = crop {
                        body = body.child(self.popover(crop, rect, window, cx))
                    }
                }
            }
            Mode::Live if self.status.is_none() => body = body.child(target("browser-ready")),
            _ => {}
        }
        let status = self.error.as_ref().or({
            if matches!(self.mode, Mode::Live | Mode::Capturing) {
                self.status.as_ref()
            } else {
                None
            }
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(style::bg())
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key))
            .child(self.toolbar(cx))
            .children(status.map(|message| {
                div()
                    .px(style::space::S8)
                    .py(style::space::S4)
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child(message.clone())
            }))
            .child(body)
    }
}
