//! A sent image at full size. A click on its thumbnail in the transcript
//! opens it over the transcript, fitted to it; a click on the image, or
//! the 1:1 button, shows it at its own pixels, scrolled. Esc or the close
//! button shuts it and gives focus back to where it was, the transcript
//! where it was left.

use std::sync::Arc;

use chasm_model::Attachment;
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, FocusHandle, KeyBinding, MouseButton, ObjectFit,
    RenderImage, ScrollHandle, SharedString, Task, Window, actions, div, img, prelude::*, px,
};

use super::ChatView;
use crate::icons::{Icon, icon};
use crate::style;
use crate::style::Typed as _;

actions!(
    chat,
    [
        /// Closes the image viewer.
        CloseImage,
    ]
);

/// The viewer's key context.
const CONTEXT: &str = "ChatImage";

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseImage, Some(CONTEXT))]);
}

/// The image shown, and how.
pub(super) struct Viewer {
    image: Attachment,
    /// Full-resolution bitmap loaded on demand for the viewer and dropped from
    /// the GPU atlas on close.
    full: Option<Arc<RenderImage>>,
    _load: Option<Task<()>>,
    /// At its own pixels rather than fitted.
    actual: bool,
    focus: FocusHandle,
    /// What had focus when it opened.
    restore: Option<FocusHandle>,
    scroll: ScrollHandle,
}

impl ChatView {
    /// Returns focus to the control below the viewer and frees its atlas entry.
    pub(super) fn dismiss_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(viewer) = self.viewer.take() {
            if let Some(full) = viewer.full {
                cx.drop_image(full, Some(window));
            }
            if let Some(restore) = viewer.restore {
                window.focus(&restore, cx);
            }
        }
    }

    /// Drops any full-resolution lightbox bitmap from every window's GPU sprite
    /// atlas when the chat view itself is released.
    pub(super) fn release_viewer(&mut self, cx: &mut App) {
        if let Some(full) = self.viewer.take().and_then(|v| v.full) {
            // During a window update the current atlas becomes accessible again
            // when the update returns.
            cx.defer(move |cx| cx.drop_image(full, None));
        }
    }

    /// Shows image attachment `image` over the transcript, fitted.
    pub(super) fn open_image(
        &mut self,
        image: Attachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !image.is_image() {
            return;
        }
        self.dismiss_viewer(window, cx);
        let restore = window.focused(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        // The viewer owns its foreground task. Replacing or closing it cancels
        // delivery even if the background decoder has already started.
        let load = super::attachments::images::load(&image, None, cx).map(|read| {
            cx.spawn(async move |this, cx| {
                let full = read.await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(viewer) = &mut this.viewer {
                        viewer.full = full;
                        cx.notify();
                    }
                });
            })
        });
        self.viewer = Some(Viewer {
            image,
            full: None,
            _load: load,
            actual: false,
            focus,
            restore,
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    fn close_image(&mut self, _: &CloseImage, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_viewer(window, cx);
        cx.notify();
    }

    fn toggle_actual(&mut self, cx: &mut Context<Self>) {
        if let Some(viewer) = &mut self.viewer {
            viewer.actual = !viewer.actual;
            viewer.scroll = ScrollHandle::new();
            cx.notify();
        }
    }

    /// The open image, over the transcript.
    pub(super) fn render_viewer(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let viewer = self.viewer.as_ref()?;
        let Attachment::Image {
            width,
            height,
            bytes,
            name,
            ..
        } = &viewer.image
        else {
            return None;
        };
        let source = viewer
            .full
            .clone()
            .or_else(|| super::attachments::images::cached(viewer.image.blob(), cx));
        let (w, h) = (*width.max(&1) as f32, *height.max(&1) as f32);
        let picture = match source {
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(icon(Icon::Image, style::icon::I22).text_color(style::faint()))
                .into_any_element(),
            // Its own pixels, the device's: scrolled where larger than the
            // view.
            Some(source) if viewer.actual => {
                let scale = window.scale_factor();
                div()
                    .id("image-actual")
                    .size_full()
                    .overflow_scroll()
                    .track_scroll(&viewer.scroll)
                    .flex()
                    .items_start()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_actual(cx)))
                    // As large as the image or the view, whichever is
                    // larger: centred in a smaller view's, its start
                    // reachable in a larger one's.
                    .child(
                        div()
                            .flex_none()
                            .min_w_full()
                            .min_h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(img(source).flex_none().w(px(w / scale)).h(px(h / scale))),
                    )
                    .child(chasm_ui::scroll_edges::scroll_edges(&viewer.scroll))
                    .into_any_element()
            }
            // Fitted to the view, never larger than its own pixels.
            Some(source) => {
                let scale = window.scale_factor();
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("image-fit")
                            .relative()
                            .size_full()
                            .max_w(px(w / scale))
                            .max_h(px(h / scale))
                            .cursor_pointer()
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_actual(cx)),
                            )
                            // Out of the flow, so its own size doesn't size
                            // the box it is fitted into.
                            .child(
                                img(source)
                                    .absolute()
                                    .inset_0()
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .into_any_element()
            }
        };
        let title = format!(
            "{} · {width}×{height} · {}",
            name.as_deref().unwrap_or("Image"),
            crate::fmt::bytes(*bytes)
        );
        let button = |id: &'static str| {
            div()
                .id(id)
                .flex_none()
                .h(style::height::H24)
                .min_w(style::height::H24)
                .px(style::space::S6)
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R5)
                .ty(style::ty::CAPTION)
                .text_color(style::muted())
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
        };
        let (zoom, zoom_tip) = match viewer.actual {
            true => ("Fit", "Fit to the window"),
            false => ("1:1", "Show at actual size"),
        };
        let bar = div()
            .flex_none()
            .h(style::height::H32)
            .px(style::space::S10)
            .flex()
            .items_center()
            .gap(style::space::S4)
            .ty(style::ty::CAPTION)
            .text_color(style::muted())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(SharedString::from(title)),
            )
            .child(
                button("image-zoom")
                    .child(zoom)
                    .tooltip_beside(move |_, cx| crate::tooltip::text(zoom_tip, cx))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_actual(cx))),
            )
            .child(
                button("image-close")
                    .child(icon(Icon::X, style::icon::I11).text_color(style::muted()))
                    .tooltip_beside(|_, cx| crate::tooltip::keyed("Close", Some("esc"), cx))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.close_image(&CloseImage, window, cx)
                    })),
            );
        Some(
            div()
                .id("image-viewer")
                .key_context(CONTEXT)
                .track_focus(&viewer.focus)
                .on_action(cx.listener(Self::close_image))
                // Focus back from wherever it went, for esc.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        if let Some(viewer) = &this.viewer {
                            window.focus(&viewer.focus, cx);
                        }
                    }),
                )
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .bg(style::modal_scrim())
                .child(bar)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .px(style::space::S16)
                        .pb(style::space::S16)
                        .child(picture),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use chasm_core::channel::{Channel, ChannelPaths};
    use chasm_model::Attachment;
    use gpui::TestAppContext;

    use super::super::attachments;
    use super::super::find::FindInChat;
    use super::super::tests::{live, mount_split, serve_live};

    fn store_png(paths: &ChannelPaths, w: u32, h: u32, color: [u8; 3]) -> Attachment {
        let mut bytes = Vec::new();
        image::RgbImage::from_pixel(w, h, image::Rgb(color))
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        attachments::import(
            paths,
            attachments::Pending::Image {
                bytes,
                name: Some(format!("{w}x{h}.png")),
            },
        )
        .unwrap()
    }

    fn init_store(cx: &mut gpui::VisualTestContext) -> (tempfile::TempDir, ChannelPaths) {
        let home = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse("dev-viewer").unwrap(), home.path(), 501);
        cx.update(|_, cx| attachments::init(paths.clone(), cx));
        (home, paths)
    }

    #[gpui::test]
    fn esc_closes_the_image_and_gives_focus_back(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, vec![(1, live(1, ""))], 0);
        let chat = &chats[0];
        let composer = chat.read_with(cx, |c, cx| c.composer_focus(cx).unwrap());
        cx.update(|window, cx| window.focus(&composer, cx));
        let image = Attachment::Image {
            blob: "a".repeat(64).parse().unwrap(),
            media_type: "image/png".into(),
            width: 800,
            height: 600,
            bytes: 1,
            name: Some("shot.png".into()),
        };
        chat.update_in(cx, |c, window, cx| c.open_image(image, window, cx));
        cx.run_until_parked();
        assert!(chat.read_with(cx, |c, _| c.viewer.is_some()));
        assert!(!cx.update(|window, _| composer.is_focused(window)));

        chat.update(cx, |c, cx| c.toggle_actual(cx));
        assert!(chat.read_with(cx, |c, _| c.viewer.as_ref().unwrap().actual));

        cx.simulate_keystrokes("escape");
        assert!(chat.read_with(cx, |c, _| c.viewer.is_none()));
        assert!(cx.update(|window, _| composer.is_focused(window)));
    }

    #[gpui::test]
    fn viewer_drops_full_res_atlas_entry_on_replacement_close_and_find(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, vec![(1, live(1, "hello"))], 0);
        let (_home, paths) = init_store(cx);
        let img_a = store_png(&paths, 900, 700, [200, 30, 40]);
        let img_b = store_png(&paths, 1100, 600, [30, 180, 90]);
        let chat = &chats[0];

        chat.update_in(cx, |c, window, cx| c.open_image(img_a.clone(), window, cx));
        cx.run_until_parked();
        let full_a = chat
            .read_with(cx, |c, _| c.viewer.as_ref().and_then(|v| v.full.clone()))
            .expect("full-res A loaded");
        assert_eq!(full_a.size(0), gpui::size(900.into(), 700.into()));
        assert!(cx.update(|window, _| window.has_image_atlas_entry(&full_a)));

        // Replacing with B drops A's full-res entry from the atlas and loads B.
        chat.update_in(cx, |c, window, cx| {
            c.open_image(img_a.clone(), window, cx);
            c.open_image(img_b, window, cx);
        });
        cx.run_until_parked();
        assert!(!cx.update(|window, _| window.has_image_atlas_entry(&full_a)));
        let full_b = chat
            .read_with(cx, |c, _| c.viewer.as_ref().and_then(|v| v.full.clone()))
            .expect("full-res B loaded");
        assert_eq!(full_b.size(0), gpui::size(1100.into(), 600.into()));
        assert!(cx.update(|window, _| window.has_image_atlas_entry(&full_b)));

        // Closing via Esc drops B's full-res entry from the atlas.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(chat.read_with(cx, |c, _| c.viewer.is_none()));
        assert!(!cx.update(|window, _| window.has_image_atlas_entry(&full_b)));

        // Opening find dismisses the viewer and drops its full-res atlas entry.
        chat.update_in(cx, |c, window, cx| c.open_image(img_a, window, cx));
        cx.run_until_parked();
        let full_a2 = chat
            .read_with(cx, |c, _| c.viewer.as_ref().and_then(|v| v.full.clone()))
            .expect("full-res A reloaded");
        assert!(cx.update(|window, _| window.has_image_atlas_entry(&full_a2)));
        chat.update_in(cx, |c, window, cx| c.open_find(&FindInChat, window, cx));
        cx.run_until_parked();
        assert!(chat.read_with(cx, |c, _| c.viewer.is_none()));
        assert!(!cx.update(|window, _| window.has_image_atlas_entry(&full_a2)));
    }

    #[gpui::test]
    fn viewer_drops_full_res_atlas_entry_when_chat_view_is_released(cx: &mut TestAppContext) {
        let (chats, cx) = mount_split(cx);
        serve_live(cx, vec![(1, live(1, "hello"))], 0);
        let (_home, paths) = init_store(cx);
        let img_a = store_png(&paths, 900, 700, [10, 90, 210]);
        let chat = &chats[0];
        cx.run_until_parked();

        chat.update_in(cx, |c, window, cx| c.open_image(img_a, window, cx));
        cx.run_until_parked();
        let full_a = chat
            .read_with(cx, |c, _| c.viewer.as_ref().and_then(|v| v.full.clone()))
            .expect("full-res A loaded");
        assert!(cx.update(|window, _| window.has_image_atlas_entry(&full_a)));

        cx.update(|window, cx| {
            drop(chats);
            window.replace_root(cx, |_, _| gpui::Empty);
        });
        cx.run_until_parked();
        assert!(!cx.update(|window, _| window.has_image_atlas_entry(&full_a)));
    }
}
