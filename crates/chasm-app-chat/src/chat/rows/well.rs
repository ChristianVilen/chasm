use super::*;

/// The tallest a tool's well grows before it scrolls (`.tool pre`).
pub(in crate::chat::rows) const WELL_MAX: f32 = 280.;

/// A button `id` in a card's header: `glyph`, if any, and `label`.
pub(in crate::chat) fn text_control(
    id: &'static str,
    glyph: Option<Icon>,
    label: &'static str,
    color: gpui::Rgba,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .group(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S5)
        .h(style::r(REPLY_ACTIONS_H))
        .px(style::r(7.))
        .rounded(style::radius::R5)
        .bg(style::panel())
        .ty(style::ty::CAPTION)
        .text_color(color)
        .cursor_pointer()
        .tinted_to(style::text())
        .children(glyph.map(|glyph| {
            icon(glyph, style::icon::I11)
                .text_color(color)
                .group_hover(id, |s| s.text_color(style::text()))
        }))
        .child(label)
}

impl ChatView {
    /// A tool card's copy button, `id`, doing `copy`: shown while the
    /// pointer is on `group`, or while it says how its copy of `of` went.
    pub(in crate::chat::rows) fn copy_button(
        &self,
        id: &'static str,
        group: &SharedString,
        of: CopyOf,
        copy: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let idle = self.copying(&of).is_none();
        self.copy_control(id, "Copy", of, copy, cx)
            .when(idle, |d| Hover::revealed(d, group))
    }

    /// A button `id`, labelled `label`, doing `copy`, which says how its
    /// copy of `of` went.
    pub(in crate::chat) fn copy_control(
        &self,
        id: &'static str,
        label: &'static str,
        of: CopyOf,
        copy: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let copying = self.copying(&of);
        let (glyph, label, color) = match copying {
            None => (Some(Icon::Copy), label, style::muted()),
            Some(Copying::Loading(_)) | Some(Copying::LoadingDiff(_)) => {
                (None, "Loading…", style::muted())
            }
            Some(Copying::Copied) => (Some(Icon::Check), "Copied", style::run()),
            Some(Copying::Failed) => {
                let msg = match of {
                    CopyOf::Diff(_) => "Couldn't copy diff",
                    _ => "Couldn't load the output",
                };
                (None, msg, style::fail())
            }
        };
        let tip = match of {
            CopyOf::Output(_) => "Copy the whole output",
            CopyOf::Command(_) => "Copy the command",
            CopyOf::Input(_) => "Copy the input as JSON",
            CopyOf::Reply(_) => "Copy the reply as Markdown",
            CopyOf::Plan(_) | CopyOf::ProposedPlan(_) => "Copy the plan as Markdown",
            CopyOf::Prompt(_) => "Copy the prompt",
            CopyOf::Layout(..) => "Copy the layout as JSON",
            CopyOf::Path(..) => "Copy path",
            CopyOf::Pasted(_) => "Copy the whole text",
            CopyOf::Error(_) => "Copy the whole error",
            CopyOf::Diff(_) => "Copy the diff",
        };
        text_control(id, glyph, label, color)
            .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
            .on_click(cx.listener(move |this, _, _, cx| {
                // Not a click on the header, which opens or closes it.
                cx.stop_propagation();
                copy(this, cx);
            }))
    }

    /// The button beside an output well's Copy that opens the output of
    /// call `item`, whose card is at `key`, in the view over the window;
    /// shown while the pointer is on `group`.
    pub(in crate::chat::rows) fn larger_button(
        &self,
        key: &RowKey,
        item: &chasm_model::ItemId,
        group: &SharedString,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        const ID: &str = "open-output";
        let (key, item) = (key.clone(), item.clone());
        let button = div()
            .id(ID)
            .debug_selector(|| ID.to_owned())
            .group(ID)
            .role(gpui::Role::Button)
            .aria_label("Open in a larger view")
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(style::r(REPLY_ACTIONS_H))
            .rounded(style::radius::R5)
            .bg(style::panel())
            .cursor_pointer()
            .tinted()
            // The pointer rests on it under the view it opened, where a
            // tooltip waiting to show would show over that.
            .when(!self.overlaid(), |b| {
                b.tooltip_beside(|_, cx| crate::tooltip::text("Open in a larger view", cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                // Not a click on the header, which opens or closes it.
                cx.stop_propagation();
                this.open_output(&key, item.clone(), window, cx);
            }))
            .child(
                icon(Icon::Maximise, style::icon::I11)
                    .text_color(style::muted())
                    .group_hover(ID, |s| s.text_color(style::text())),
            )
            .children(crate::control::maybe_target(|| ID));
        Hover::revealed(button, group)
    }

    /// `well` at most [`WELL_MAX`] tall, scrolled by the wheel over it, at
    /// its end first if `bottom`, and sideways if wider than the card. The
    /// wheel moves it along the axis it moves most on; the transcript
    /// takes the wheel once the well can't move further that way.
    ///
    /// The well scrolls as far as its children reach, so one that lays them
    /// out in a row must align them to its start: stretched, they are no
    /// taller than the well, and what overflows them can't be scrolled to.
    pub(in crate::chat) fn capped(
        &mut self,
        key: &RowKey,
        which: Well,
        well: Div,
        bottom: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handle = self
            .wells
            .entry((key.clone(), which))
            .or_insert_with(|| {
                let handle = ScrollHandle::new();
                if bottom {
                    handle.scroll_to_bottom();
                }
                handle
            })
            .clone();
        let wheel = handle.clone();
        let capture_latch = self.latch.clone();
        let capture_handle = handle.clone();
        let capture_key = (key.clone(), which);
        let bounce = self.bounce.clone();
        // The latch goes by where the pointer is, whatever is drawn over
        // the well: under the image or output view it takes no wheel.
        let covered = self.overlaid();
        well.id(ElementId::Name(format!("well-{which:?}").into()))
            .max_h(style::r(WELL_MAX))
            // Hidden, not scrolled: the wheel is handled here, so it
            // reaches the transcript only at an end.
            .overflow_hidden()
            .track_scroll(&handle)
            // The gesture latch sees events before the transcript does,
            // wherever the pointer is.
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        if covered {
                            return;
                        }
                        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                            if phase != gpui::DispatchPhase::Capture {
                                return;
                            }
                            if let Some(moved) =
                                capture_latch.capture(&capture_key, &capture_handle, event, window)
                            {
                                cx.stop_propagation();
                                // The transcript caught its edge as the
                                // gesture began and won't see it end.
                                let released = bounce.borrow_mut().release();
                                if moved || released {
                                    window.refresh();
                                }
                            }
                        });
                    },
                )
                .absolute()
                .size_0(),
            )
            .child(chasm_ui::scroll_edges::scroll_edges(
                "chat-rows-transcript-edges",
                &handle,
            ))
            .on_scroll(cx.listener(move |this, event: &ScrollEvent, window, cx| {
                if this.latch.held_by_transcript(event) {
                    return;
                }
                let delta = event
                    .delta
                    .pixel_delta(window.line_height(), wheel.bounds().size);
                if crate::chat::latch::scroll(&wheel, delta) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .into_any_element()
    }
}

/// A tool card's wells, each scrolled on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::chat) enum Well {
    Input,
    Output,
    /// A sent prompt's pasted text, by its index among the attachments.
    Pasted(usize),
    /// A file of a files row, by its path's hash.
    File(u64),
    /// The instructions a skill gave.
    Instructions,
    /// The system prompt of a subagent type the agent defined.
    SystemPrompt,
    /// A note's details.
    Detail,
    /// The thoughts of a row.
    Thought,
    /// The layout sent with a browser note's crop, by the image's number.
    Layout(usize),
    /// The callouts drawn on a marked-up image, by the image's number.
    Callouts(usize),
}

/// A part of a row that opens below it on its own: a browser note's
/// layout, a marked-up image's callouts, or what a run was told of others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::chat) enum Disclosure {
    /// The layout sent with a browser note's crop, by the image's number.
    Layout(usize),
    /// The callouts drawn on a marked-up image, by the image's number.
    Callouts(usize),
    /// The earlier results an automation's run was told of.
    Earlier,
}

impl Disclosure {
    /// The well it shows in, if it scrolls in one.
    pub(in crate::chat) fn well(self) -> Option<Well> {
        match self {
            Self::Layout(image) => Some(Well::Layout(image)),
            Self::Callouts(image) => Some(Well::Callouts(image)),
            Self::Earlier => None,
        }
    }
}
