//! The images tool calls showed the agent, as previews under the calls'
//! rows. chasmd says each image's size with its call, so a preview's box
//! has its place before anything is read, and hands out a file holding the
//! image once a row that shows it is drawn. A server's is copied here. The
//! file is read as the images of replies are; a click opens it in the image
//! viewer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chasm_model::ItemId;
use chasm_protocol::{FetchBody, FetchError, FetchReq};
use gpui::{
    AnyElement, App, Context, Div, MouseButton, RenderImage, Stateful, Task, WeakEntity, Window,
    div, prelude::*,
};

use super::ChatView;
use super::attachments::{MediaRead, MediaReadQueue, cropped, images::local, thumbnail_size};
use super::model::{Row, RowKey, images};
use super::viewer::{ImageHost as _, Shot};
use crate::hosts::HostId;
use crate::icons::{Icon, icon};
use crate::server_files::{For, ServerFiles, Want};
use crate::style;

/// How often chasmd is asked for a file that isn't there when it is read:
/// it drops the files it can make again.
const TRIES: u8 = 3;

/// The files of the images drawn, by call and index in its result.
#[derive(Default)]
pub(super) struct ToolImages {
    files: HashMap<(ItemId, usize), ImageFile>,
}

struct ImageFile {
    state: FileState,
    tries: u8,
}

#[derive(Clone)]
enum FileState {
    Asked,
    At(PathBuf),
    Gone,
}

impl ToolImages {
    pub fn retain(&mut self, keep: impl Fn(&ItemId) -> bool) {
        self.files.retain(|(id, _), _| keep(id));
    }

    /// The file of image `index` of call `id`, once chasmd gave it.
    pub fn file(&self, id: &ItemId, index: usize) -> Option<&Path> {
        match &self.files.get(&(id.clone(), index))?.state {
            FileState::At(path) => Some(path),
            FileState::Asked | FileState::Gone => None,
        }
    }
}

/// An image file decoded to the size of a preview.
#[derive(Clone)]
struct Thumb(Arc<RenderImage>);

impl MediaRead for Thumb {
    const KEY: &'static str = "tool-image";
    const BUDGET: Option<usize> = Some(48 * 1024 * 1024);

    fn spawn(path: PathBuf, cx: &App) -> Task<Option<Self>> {
        let svg = cx.svg_renderer();
        // The largest preview on a display of two pixels per point.
        cx.background_spawn(async move {
            local::read(&path, Some((480, 320)), &svg).map(|read| Thumb(read.image))
        })
    }

    fn decoded_bytes(&self) -> usize {
        self.0.as_bytes(0).map_or(0, <[u8]>::len)
    }

    fn drop_images(self, cx: &mut App) {
        cx.drop_image(self.0, None);
    }
}

/// The picture of the file at `path` in a box of `w`×`h` design pixels. It
/// asks the chat about its row, so it draws once the chat has made the row.
#[derive(IntoElement)]
struct Preview {
    path: PathBuf,
    chat: WeakEntity<ChatView>,
    ix: usize,
    w: f32,
    h: f32,
}

impl RenderOnce for Preview {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let media = MediaReadQueue::<Thumb>::load(self.path, self.chat, self.ix, window, cx);
        match media.read {
            Some(Thumb(image)) => cropped(image, self.w, self.h, style::radius::R7),
            None => empty_box(self.w, self.h, media.failed),
        }
    }
}

/// The room of an image not read yet, or, `gone`, one that can't be.
fn empty_box(w: f32, h: f32, gone: bool) -> Div {
    div()
        .w(style::r(w))
        .h(style::r(h))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R7)
        .bg(style::panel2())
        .when(gone, |d| {
            let side = style::r((w.min(h) * 0.6).min(16.));
            d.child(icon(Icon::Image, side).text_color(style::faint()))
        })
}

/// The decoded bytes the previews on screen keep.
pub(super) fn decoded_bytes(cx: &App) -> usize {
    MediaReadQueue::<Thumb>::decoded_bytes(cx)
}

impl ChatView {
    /// The previews under `row`, drawn as item `ix` of its list, side by
    /// side.
    pub(super) fn image_strip(
        &mut self,
        row: &Row,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if row.images.is_empty() {
            return None;
        }
        let (RowKey::Item(scope, _) | RowKey::Run(scope, _) | RowKey::Live(scope, _)) = &row.key
        else {
            return None;
        };
        let hub = self.hub.clone();
        let shown: Vec<(ItemId, usize, (u32, u32))> = {
            let view = self.view(hub.read(cx), scope)?;
            (row.images.iter().filter_map(|id| view.get(id)))
                .flat_map(|call| {
                    (images(call).iter().enumerate())
                        .map(|(index, image)| (call.item.id.clone(), index, image.size))
                })
                .filter_map(|(id, index, size)| Some((id, index, size?)))
                .collect()
        };
        if shown.is_empty() {
            return None;
        }
        let previews: Vec<AnyElement> = (shown.into_iter().enumerate())
            .map(|(nth, (id, index, size))| {
                let preview = self.image_preview(id, index, size, ix, cx);
                (preview.debug_selector(move || format!("tool-image-{nth}"))).into_any_element()
            })
            .collect();
        Some(
            div()
                .debug_selector(|| "tool-images".to_owned())
                .flex()
                .flex_wrap()
                .items_start()
                .gap(style::space::S6)
                .mt(style::space::S6)
                .children(previews)
                .into_any_element(),
        )
    }

    fn image_preview(
        &mut self,
        id: ItemId,
        index: usize,
        size: (u32, u32),
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (w, h) = thumbnail_size(size.0, size.1);
        let state = self.image_file(&id, index, cx);
        let content = match &state {
            FileState::At(path) => Preview {
                path: path.clone(),
                chat: cx.entity().downgrade(),
                ix,
                w,
                h,
            }
            .into_any_element(),
            FileState::Asked => empty_box(w, h, false).into_any_element(),
            FileState::Gone => empty_box(w, h, true).into_any_element(),
        };
        let file = match state {
            FileState::At(path) => Some(path),
            FileState::Asked | FileState::Gone => None,
        };
        div()
            .id(gpui::ElementId::Name(
                format!("tool-image-{id}-{index}").into(),
            ))
            .flex_none()
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .when_some(file, |d, path| {
                let named = path.clone();
                d.role(gpui::Role::Button)
                    .aria_label("Open image")
                    .cursor_pointer()
                    .hover(|s| s.border_color(style::edge()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.dragged(cx) {
                            this.open_shot(Shot::File(vec![path.clone()]), window, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            // Not also the transcript's menu for selected text.
                            cx.stop_propagation();
                            let source = crate::file_actions::ImageSource::Tool;
                            this.ask_image_menu(named.clone(), source, event.position, cx);
                        }),
                    )
            })
            .child(content)
    }

    /// Where image `index` of call `id` is, asking chasmd for it the first
    /// time and once its file is gone.
    fn image_file(&mut self, id: &ItemId, index: usize, cx: &mut Context<Self>) -> FileState {
        let key = (id.clone(), index);
        let tries = match self.tool_images.files.get(&key) {
            None => 0,
            Some(file) => match &file.state {
                FileState::At(path) if !path.is_file() && file.tries < TRIES => file.tries,
                state => return state.clone(),
            },
        };
        let asked = ImageFile {
            state: FileState::Asked,
            tries: tries + 1,
        };
        self.tool_images.files.insert(key.clone(), asked);
        let what = FetchReq::ToolImage {
            session: self.session,
            item: id.clone(),
            index: index as u32,
        };
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.fetch_then(what, me, move |chat: &mut Self, _, body, cx| {
                let host = chat.host_id(cx);
                if let Ok(FetchBody::ToolImage { path }) = &body
                    && !host.is_local()
                {
                    return chat.copy_image(key, &host, &path.to_string_lossy(), cx);
                }
                let Some(file) = chat.tool_images.files.get_mut(&key) else {
                    return;
                };
                file.state = match body {
                    Ok(FetchBody::ToolImage { path }) => FileState::At(path),
                    Ok(_) | Err(FetchError::NotFound {}) => FileState::Gone,
                    // Not connected, say: the next draw asks again.
                    Err(_) => {
                        chat.tool_images.files.remove(&key);
                        return;
                    }
                };
                cx.notify();
            })
        });
        FileState::Asked
    }

    /// Reads the image `key`, which is at `path` on the server `host`.
    fn copy_image(
        &mut self,
        key: (ItemId, usize),
        host: &HostId,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let files = ServerFiles::global(cx);
        let copy = files.update(cx, |files, cx| {
            files.fetch(host, path, Want::Whole, For::Preview, cx)
        });
        cx.spawn(async move |chat, cx| {
            let copy = copy.await;
            let _ = chat.update(cx, |chat, cx| {
                let Some(file) = chat.tool_images.files.get_mut(&key) else {
                    return;
                };
                file.state = match copy {
                    Ok(copy) => FileState::At(copy.path),
                    Err(e) if e.sure => FileState::Gone,
                    // The next draw asks again.
                    Err(_) => {
                        chat.tool_images.files.remove(&key);
                        return;
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }
}
