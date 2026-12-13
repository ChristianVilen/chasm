//! A local browser beside the initiating session. Only the page itself is
//! native. Selection, editing and sending all belong to GPUI.
mod capture;
mod native;
#[cfg(test)]
mod tests;
mod view;

use super::*;
use crate::actions::Busy;
use crate::chat::attachments::{self, Pending};
use capture::{Crop, Frame};
use chasm_protocol::SendMode;
use chasm_protocol::layout::Direction;
use gpui::{Bounds, EventEmitter, Size};
use native::Host;
use std::cell::Cell;

type Rect = Bounds<Pixels>;

actions!(browser, [OpenAddress]);

/// The status of a page on its way, here and from `WebView.m`: the
/// address's ring turns for it, where any other status is a line of
/// trouble under the toolbar.
const LOADING: &str = "Loading…";

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "enter",
        OpenAddress,
        Some("BrowserAddress > Editor"),
    )]);
}

impl Shell {
    fn create_browser(
        &mut self,
        id: SessionId,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Entity<Browser> {
        let browser = cx.new(|cx| Browser::new(id, window, cx));
        cx.subscribe(&browser, move |shell, _, _: &Close, cx| {
            shell.browsers.remove(&id);
            shell.focus_selected = true;
            cx.notify();
        })
        .detach();
        self.browsers.insert(id, browser.clone());
        browser
    }

    /// A request can reveal a split without switching chats, taking
    /// the keyboard, closing a diff or toggling an open pane off.
    pub(super) fn request_browser(
        &mut self,
        open: &chasm_protocol::OpenBrowser,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let browser = self
            .browsers
            .get(&open.session)
            .cloned()
            .unwrap_or_else(|| self.create_browser(open.session, window, cx));
        browser.update(cx, |b, cx| b.request(open.url.clone(), open.split, cx));
        cx.notify();
    }

    pub(super) fn open_browser(
        &mut self,
        id: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let replacing_changes = self.shown_changes().is_some();
        self.close_changes(cx);
        if let Some(browser) = self.browsers.get(&id) {
            self.focus_selected = browser.update(cx, |b, cx| {
                b.collapsed = !replacing_changes && !b.collapsed;
                if !b.collapsed {
                    b.focus(window, cx)
                }
                b.collapsed
            });
        } else {
            let browser = self.create_browser(id, window, cx);
            browser.update(cx, |b, cx| b.focus(window, cx));
            self.focus_selected = false;
        }
        cx.notify();
    }

    /// Whether `id`'s browser is open beside its chat.
    pub(super) fn browser_open(&self, id: SessionId, cx: &App) -> bool {
        (self.browsers.get(&id)).is_some_and(|browser| !browser.read(cx).collapsed)
    }

    pub(super) fn browser_split(
        &mut self,
        pane: AnyElement,
        toasts: Option<Div>,
        resources: bool,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<Div>) {
        if self.browsers.is_empty() {
            return (pane, toasts);
        }
        if self.index_current(cx) {
            self.browsers.retain(|id, _| self.all.agent(*id).is_some());
        }
        let owner = match self.selected() {
            Some(Selection::Agent(id)) => {
                self.browser_owner = Some(id);
                Some(id)
            }
            // A terminal can share the tab with the browser's chat.
            Some(Selection::Terminal(_)) if self.loose.is_none() => {
                self.tab.as_ref().and_then(|tab| {
                    self.browser_owner.filter(|&owner| {
                        tab.visible()
                            .iter()
                            .any(|(_, b)| Selection::from(b).agent() == Some(owner))
                    })
                })
            }
            _ => None,
        }
        .filter(|_| self.history.is_none() && self.shown_changes().is_none());
        let covered = self.sidebar_covered()
            || resources
            || self.peek.read(cx).shown().is_some()
            || self
                .slots
                .values()
                .filter_map(|s| s.chat.as_ref())
                .chain(&self.loose_chat)
                .any(|c| c.read(cx).viewer_open());
        let mut shown = None;
        for (&id, browser) in &self.browsers {
            let b = browser.read(cx);
            let visible = owner == Some(id) && !b.collapsed;
            if !visible || covered {
                b.host.hide()
            }
            b.covered.set(covered || !visible);
            if visible {
                shown = Some(browser.clone())
            }
        }
        let Some(browser) = shown else {
            return (pane, toasts);
        };
        let row = self.all.agent(browser.read(cx).owner);
        let title = sidebar::model::agent_name(row);
        let worktree = row.and_then(|r| r.worktree.as_ref());
        browser.update(cx, |b, cx| {
            b.title = title;
            b.worktree = worktree.cloned();
            if !covered && let Some(url) = b.pending.take() {
                b.navigate(url.as_str(), cx);
            }
        });
        // Toasts belong above GPUI content. A native child would obscure them.
        let chat = div().relative().flex().child(pane).children(toasts);
        let split =
            split_layout(browser.read(cx).split, chat, div().child(browser)).into_any_element();
        (split, None)
    }
}

fn split_layout(direction: Direction, chat: Div, browser: Div) -> Div {
    let split = div().flex().flex_1().min_w_0().min_h_0().h_full();
    let chat = chat.flex_1().min_w_0().min_h_0();
    let browser = browser.flex_none().border_color(style::border());
    let share = relative(0.45);
    match direction {
        Direction::Right => split.child(chat).child(browser.w(share).border_l_1()),
        Direction::Left => split.child(browser.w(share).border_r_1()).child(chat),
        Direction::Down => split
            .flex_col()
            .child(chat)
            .child(browser.h(share).border_t_1()),
        Direction::Up => split
            .flex_col()
            .child(browser.h(share).border_b_1())
            .child(chat),
    }
}

struct Close;
impl EventEmitter<Close> for Browser {}

enum Mode {
    Address,
    Live,
    Capturing,
    Frozen {
        frame: Frame,
        size: Size<Pixels>,
        drag: Option<(Point<Pixels>, Point<Pixels>)>,
        crop: Option<Crop>,
    },
}

#[derive(PartialEq)]
enum Delivery {
    Idle,
    Encoding,
    Sending(ActionId),
}

pub(super) struct Browser {
    owner: SessionId,
    split: Direction,
    title: String,
    worktree: Option<WorktreeRef>,
    host: Rc<Host>,
    collapsed: bool,
    covered: Cell<bool>,
    bounds: Rc<Cell<Rect>>,
    address: Entity<Editor>,
    /// The page's address as the toolbar shows it, once one was opened.
    page: Option<String>,
    /// An agent's destination waits for the owning chat to be visible.
    pending: Option<chasm_protocol::BrowserUrl>,
    editor: Entity<Editor>,
    focus: FocusHandle,
    mode: Mode,
    epoch: u64,
    status: Option<String>,
    error: Option<String>,
    delivery: Delivery,
}

/// A field's editor, `rows` tall: the note's in the UI font, the
/// address's in the chrome's mono, as paths are.
fn editor(rows: usize, mono: bool, cx: &mut App) -> Entity<Editor> {
    cx.new(|cx| {
        chasm_ui::theme::editor(
            "",
            move |_| {
                let role = if mono { style::ty::CODE } else { style::ty::UI };
                let field = chasm_ui::theme::Palette::dark().inline_editor_style(role);
                chasm_editor::EditorStyle {
                    grow_rows: Some((rows, rows)),
                    font: gpui::Font {
                        features: role.features(),
                        ..gpui::font(role.family())
                    },
                    ..field
                }
            },
            cx,
        )
    })
}

/// `url` as the toolbar shows it: without the scheme nearly every local
/// page has, or a path that is only the root's slash.
fn shown_address(url: &str) -> String {
    let url = url.trim();
    let shown = match url.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("http://") => &url[7..],
        _ => url,
    };
    match shown.strip_suffix('/') {
        Some(host) if !host.contains('/') => host.to_owned(),
        _ => shown.to_owned(),
    }
}

impl Browser {
    fn new(owner: SessionId, window: &Window, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::bounded(1);
        let host = Host::new(tx);
        cx.spawn(async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                if this
                    .update(cx, |b, cx| {
                        // A page that finished loading may have moved on
                        // from the address typed.
                        if message.is_none()
                            && let Some(url) = b.host.url()
                        {
                            b.page = Some(shown_address(&url));
                        }
                        b.status = message;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.subscribe_in(
            &SyncHub::global(cx),
            window,
            |b, _, acked: &Acked, window, cx| {
                if b.delivery != Delivery::Sending(acked.id) {
                    return;
                }
                b.delivery = Delivery::Idle;
                match &acked.result {
                    ActResult::Done { .. } => {
                        if b.editor.focus_handle(cx).is_focused(window) {
                            window.focus(&b.focus, cx);
                        }
                        b.resume(cx)
                    }
                    ActResult::Rejected { reason } => b.failed(describe(reason).to_string(), cx),
                }
            },
        )
        .detach();
        cx.on_release(|b, cx| {
            b.host.hide();
            b.discard(cx)
        })
        .detach();
        Self {
            owner,
            split: Direction::Right,
            title: String::new(),
            worktree: None,
            host,
            collapsed: false,
            covered: Cell::new(false),
            bounds: Default::default(),
            address: editor(1, true, cx),
            page: None,
            pending: None,
            editor: editor(3, false, cx),
            focus: cx.focus_handle(),
            mode: Mode::Address,
            epoch: 0,
            status: None,
            error: None,
            delivery: Delivery::Idle,
        }
    }

    pub(super) fn return_focus(&self) {
        self.host.return_focus()
    }

    fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = match self.mode {
            Mode::Address => self.address.focus_handle(cx),
            Mode::Frozen { crop: Some(_), .. } => self.editor.focus_handle(cx),
            _ => self.focus.clone(),
        };
        window.focus(&handle, cx);
    }

    fn discard(&mut self, cx: &mut App) {
        if let Mode::Frozen { frame, crop, .. } = std::mem::replace(&mut self.mode, Mode::Live) {
            // A window being updated rejoins the app's window list after dispatch.
            cx.defer(move |cx| {
                cx.drop_image(frame.image, None);
                if let Some(crop) = crop {
                    cx.drop_image(crop.image, None);
                }
            });
        }
    }

    fn resume(&mut self, cx: &mut Context<Self>) {
        if self.delivery != Delivery::Idle {
            return;
        }
        self.epoch += 1;
        self.discard(cx);
        self.error = None;
        self.editor.update(cx, |e, cx| {
            e.set_read_only(false, cx);
            e.set_text("", cx)
        });
        cx.notify();
    }

    fn request(
        &mut self,
        url: Option<chasm_protocol::BrowserUrl>,
        split: Option<Direction>,
        cx: &mut Context<Self>,
    ) {
        self.collapsed = false;
        // The frozen image and the annotation use the original viewport.
        if let Some(split) = split
            && matches!(self.mode, Mode::Live | Mode::Address)
        {
            self.split = split;
        }
        // A request must never replace a note, a capture or an address
        // the user is editing. Repeating the current URL keeps page state.
        if let Some(url) = url
            && (matches!(self.mode, Mode::Live)
                || (matches!(self.mode, Mode::Address) && self.address.read(cx).text().is_empty()))
        {
            self.pending =
                (self.page.as_deref() != Some(&shown_address(url.as_str()))).then_some(url);
        }
        cx.notify();
    }

    fn load(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate(url, cx);
        if matches!(self.mode, Mode::Live) {
            self.focus(window, cx);
        }
    }

    fn navigate(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Some(address) = native::address(url) {
            let shown = shown_address(url);
            self.address.update(cx, |e, cx| e.set_text(&shown, cx));
            self.page = Some(shown);
            self.mode = Mode::Live;
            self.status = Some(LOADING.into());
            self.error = None;
            self.host.load(Some(&address));
        } else {
            self.error = Some("Enter a localhost or loopback HTTP(S) URL.".into());
        }
        cx.notify();
    }

    /// Puts the page aside for the address field, holding the page's
    /// address selected, so typing replaces it.
    fn edit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.host.hide();
        self.mode = Mode::Address;
        self.error = None;
        let page = self.page.clone().unwrap_or_default();
        self.address.update(cx, |e, cx| {
            e.set_text(&page, cx);
            e.select_range(0..page.len(), cx)
        });
        self.focus(window, cx);
        cx.notify();
    }

    fn freeze(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mode = Mode::Capturing;
        self.focus(window, cx);
        let epoch = self.epoch;
        let size = self.bounds.get().size;
        let rx = self.host.freeze();
        cx.spawn(async move |this, cx| {
            let frame = rx.recv().await.ok().flatten();
            let _ = this.update(cx, |b, cx| {
                if epoch != b.epoch {
                    return;
                }
                if let Some(frame) =
                    frame.filter(|_| size == b.bounds.get().size && !b.covered.get())
                {
                    b.host.hide();
                    b.error = None;
                    b.mode = Mode::Frozen {
                        frame,
                        size,
                        drag: None,
                        crop: None,
                    };
                } else {
                    b.mode = Mode::Live;
                    b.error = Some("Capture failed or page changed. Try Annotate again.".into());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn failed(&mut self, reason: String, cx: &mut Context<Self>) {
        self.error = Some(format!("Not sent. {reason}"));
        self.delivery = Delivery::Idle;
        self.editor.update(cx, |e, cx| e.set_read_only(false, cx));
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let Mode::Frozen {
            crop: Some(crop), ..
        } = &self.mode
        else {
            return;
        };
        if self.delivery != Delivery::Idle || self.editor.read(cx).is_composing() {
            return;
        }
        let comment = self.editor.read(cx).text();
        if comment.trim().is_empty() {
            self.error = Some("Write a comment first.".into());
            cx.notify();
            return;
        }
        if !SyncHub::global(cx).read(cx).state().can_act() {
            return self.failed("Try again when connected.".into(), cx);
        }
        let Some(paths) = attachments::paths(cx) else {
            return self.failed("Image storage unavailable.".into(), cx);
        };
        let prompt = chasm_model::browser_note::prompt(comment, &crop.layout);
        let image = crop.image.clone();
        self.error = None;
        self.delivery = Delivery::Encoding;
        self.editor.update(cx, |e, cx| e.set_read_only(true, cx));
        cx.notify();
        let task = cx.background_spawn(async move {
            let bytes = capture::png(&image)?;
            attachments::import(
                &paths,
                Pending::Image {
                    bytes,
                    name: Some("browser-note.png".into()),
                },
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |b, cx| {
                let attachment = match result {
                    Ok(a) => a,
                    Err(error) => return b.failed(error, cx),
                };
                let id = Actions::global(cx).update(cx, |a, cx| {
                    a.send_prompt(
                        Busy::BrowserNote(b.owner),
                        prompt,
                        vec![attachment],
                        SendMode::Queue,
                        cx,
                    )
                });
                match id {
                    Some(id) => b.delivery = Delivery::Sending(id),
                    None => b.failed("Try again when connected.".into(), cx),
                }
            });
        })
        .detach();
    }
}
