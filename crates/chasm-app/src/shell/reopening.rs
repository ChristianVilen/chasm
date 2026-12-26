//! A window opens where the last one was: on the machine it showed, with
//! the page beside its chat ([`crate::last_place`]).
//!
//! A server may take a while to connect, or not be reached at all. The
//! window waits for it for [`PATIENCE`], then shows this machine, and goes
//! back to the server once it is there unless the user did something
//! meanwhile.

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
    /// This machine shows meanwhile.
    gave_up: bool,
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
            _patience: cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                let _ = this.update_in(cx, |this, window, cx| this.show_this_machine(window, cx));
            }),
            _keys: cx.observe_keystrokes(|this, _, _, _| this.reopening = None),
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

    fn show_this_machine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Going to a machine ends the wait otherwise.
        if let Some(mut reopening) = self.reopening.take_if(|r| !r.gave_up) {
            self.activate_host(HostId::Local, window, cx);
            reopening.gave_up = true;
            self.reopening = Some(reopening);
        }
    }

    /// `content`, and a click anywhere in it keeps the user where they are.
    pub(super) fn watch_clicks(&self, content: AnyElement, cx: &Context<Self>) -> AnyElement {
        if self.reopening.is_none() {
            return content;
        }
        div()
            .size_full()
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.reopening = None))
            .child(content)
            .into_any_element()
    }

    /// Keeps what the window shows for the next one, except while it is
    /// still to show what the last one did.
    pub(super) fn keep_place(&self, cx: &mut Context<Self>) {
        if self.reopening.is_none() {
            let page = self.active_shell().read(cx).page_beside_chat(cx);
            last_place::set(Place::new(&self.active_host, page), cx);
        }
    }
}

impl Shell {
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
