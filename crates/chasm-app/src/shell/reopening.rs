//! A window opens where the last one was: on the machine it showed, with
//! the page beside its chat ([`crate::last_place`]).
//!
//! A server may take a while to connect, or not be reached at all. The
//! window waits for it for [`PATIENCE`], then shows this machine, and goes
//! back to the server once it is there unless the user did something
//! meanwhile. What the user opened over the server's empty page stays
//! until it is closed.

use std::time::Duration;

use gpui::{AnyElement, App, Context, Subscription, Task, Window, div, prelude::*};

use super::{Root, Selection, Shell};
use crate::hosts::{HostId, HostRegistry, HostStatus};
use crate::last_place::{self, Page, Place};

/// How long a window waits for the server it showed last.
const PATIENCE: Duration = Duration::from_secs(3);

/// The server the window is about to show again.
pub(super) struct Reopening {
    host: HostId,
    /// The wait is over: this machine shows meanwhile, or does once what
    /// the user opened closes.
    gave_up: bool,
    /// The user pressed a key or clicked: the window doesn't go back to the
    /// server by itself.
    touched: bool,
    _patience: Task<()>,
    _keys: Subscription,
}

/// The machine a new window shows, and the page to open there.
pub(super) fn place(cx: &App) -> (HostId, Option<Page>) {
    let last = last_place::get(cx);
    if last.at(&HostId::Local) {
        return (HostId::Local, last.page);
    }
    let registry = HostRegistry::global(cx).read(cx);
    let host = registry.host_ids().into_iter().find(|id| last.at(id));
    let connects = |id: &HostId| {
        let record = registry.entry(id).and_then(|e| e.record());
        record.is_some_and(|r| !r.explicitly_disconnected)
    };
    match host.filter(connects) {
        Some(host) => (host, last.page),
        None => (HostId::Local, None),
    }
}

impl Root {
    /// Waits for the server the window opened on, if it isn't connected.
    pub(super) fn begin_reopening(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.active_host.clone();
        if host.is_local() {
            return;
        }
        self.reopening = Some(Reopening {
            host,
            gave_up: false,
            touched: false,
            _patience: cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                let _ = this.update_in(cx, |this, window, cx| this.show_this_machine(window, cx));
            }),
            _keys: cx.observe_keystrokes(|this, _, _, _| this.touch_reopening()),
        });
        self.follow_reopening(window, cx);
    }

    /// Looks again at the server the window waits for.
    pub(super) fn follow_reopening(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reopening) = &self.reopening else {
            return;
        };
        let host = reopening.host.clone();
        let registry = HostRegistry::global(cx).read(cx);
        let Some(entry) = registry.entry(&host) else {
            self.reopening = None;
            return;
        };
        let failed = match entry.status(cx) {
            HostStatus::Ready => {
                self.reopening = None;
                self.activate_host(host, window, cx);
                return;
            }
            HostStatus::Connecting | HostStatus::Synchronizing => false,
            // Before the first attempt it isn't connected either.
            HostStatus::Unavailable => {
                let handle = entry.handle();
                handle.hub().read(cx).state().error().is_some()
            }
            _ => true,
        };
        if failed {
            self.show_this_machine(window, cx);
        }
    }

    /// The user did something. This machine still shows if the server
    /// doesn't come, as there is nothing on its page to stay for.
    fn touch_reopening(&mut self) {
        if let Some(reopening) = &mut self.reopening {
            reopening.touched = true;
            if self.active_host != reopening.host {
                self.reopening = None;
            }
        }
    }

    /// Gives up waiting for the server.
    fn show_this_machine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reopening) = &mut self.reopening {
            reopening.gave_up = true;
            self.leave_empty_page(window, cx);
        }
    }

    /// Goes from the server given up on to this machine, unless the user has
    /// something open there.
    pub(super) fn leave_empty_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_it = |r: &mut Reopening| r.gave_up && r.host == self.active_host;
        if self.active_shell().read(cx).has_something_open() {
            return;
        }
        // Going to a machine ends the wait otherwise.
        if let Some(reopening) = self.reopening.take_if(on_it) {
            self.activate_host(HostId::Local, window, cx);
            self.reopening = Some(reopening).filter(|r| !r.touched);
        }
    }

    /// `content`, and a click anywhere in it keeps the user on this machine
    /// once it shows.
    pub(super) fn watch_clicks(&self, content: AnyElement, cx: &Context<Self>) -> AnyElement {
        if self.reopening.is_none() {
            return content;
        }
        div()
            .size_full()
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.touch_reopening()))
            .child(content)
            .into_any_element()
    }

    /// Keeps what the window shows for the next one: of the machine and its
    /// page what the last one did, while it is still to show that.
    pub(super) fn keep_place(&self, cx: &mut Context<Self>) {
        let place = match self.reopening {
            Some(_) => last_place::get(cx),
            None => {
                let page = self.active_shell().read(cx).page_beside_chat(cx);
                Place::new(&self.active_host, page)
            }
        };
        last_place::set(place.folding(&self.collapsed_hosts), cx);
    }
}

impl Shell {
    /// Whether the user has something open over the tabs, or in their place.
    fn has_something_open(&self) -> bool {
        self.holds_focus() || self.renaming.is_some() || self.page_open()
    }

    /// The page open beside the chat shown, under a page of the app's too,
    /// or the one to open there once the chat shows.
    fn page_beside_chat(&self, cx: &App) -> Option<Page> {
        let session = match self.selected() {
            Some(Selection::Agent(id)) => Some(id),
            _ => self.browser_owner,
        };
        let waiting = self.page_to_open.as_ref();
        if let Some(page) = waiting.filter(|p| session.is_none_or(|id| id == p.session)) {
            return Some(page.clone());
        }
        self.open_page(session?, cx)
    }

    /// Opens the page the last window had beside this chat, once it shows.
    /// The chat keeps the keyboard.
    pub(super) fn reopen_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.selected().and_then(Selection::agent);
        let Some(page) = (self.page_to_open).take_if(|page| {
            shown == Some(page.session) && self.loaded && self.all.agent(page.session).is_some()
        }) else {
            return;
        };
        if self.browsers.contains_key(&page.session) {
            return;
        }
        let open = chasm_protocol::OpenBrowser {
            session: page.session,
            split: Some(page.split),
            url: page.url,
            call: None,
        };
        self.request_browser(&open, window, cx);
    }
}
