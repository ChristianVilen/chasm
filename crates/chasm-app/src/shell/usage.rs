//! The usage page in the main area, and opening the chats it lists.

use chasm_model::SessionMention;
use chasm_protocol::{FetchBody, FetchId, FetchReq, Harness};
use gpui::{Context, Entity, Focusable as _, Subscription, Window, prelude::*};

use super::Shell;
use crate::hosts::HostRegistry;
use crate::search::SearchResults;
use crate::sync::Fetched;
use crate::usage::{Machine, UsageEvent, UsagePage, figures::ChatKey};

pub(super) struct Open {
    pub view: Entity<UsagePage>,
    /// The session outside chasm that History shows once it is found.
    asked: Option<FetchId>,
    _events: Subscription,
}

impl Shell {
    /// Shows the usage page, at `tab`'s if one is given, or gives it the
    /// keys if it shows.
    pub(super) fn open_usage(
        &mut self,
        tab: Option<Harness>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal_open() {
            return;
        }
        self.traversal = None;
        self.commit_rename(cx);
        if let Some(open) = &self.usage {
            if let Some(tab) = tab {
                open.view.update(cx, |page, cx| page.show(tab, cx));
            }
            return window.focus(&open.view.focus_handle(cx), cx);
        }
        self.settings = None;
        self.history = None;
        self.diagnostics = None;
        self.archive = None;
        let (hub, model) = (self.hub.clone(), self.all.clone());
        let profile = self.usage_profile();
        let machine = self.usage_machine(cx);
        let view = cx.new(|cx| {
            let mut page = UsagePage::new(hub, model, profile, tab, cx);
            page.set_machine(machine, cx);
            page
        });
        let events = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &UsageEvent, _, cx| match event {
                UsageEvent::Open(chat) => this.open_used(chat, cx),
                UsageEvent::Close => this.close_page(cx),
            },
        );
        window.focus(&view.focus_handle(cx), cx);
        self.usage = Some(Open {
            view,
            asked: None,
            _events: events,
        });
        self.refresh_status(cx);
        cx.notify();
    }

    /// The profile whose use the page shows; `None` without profiles.
    fn usage_profile(&self) -> Option<String> {
        self.profile.clone().filter(|_| self.all.multi())
    }

    /// This shell's machine, whose use the page shows; `None` while the
    /// window has no other.
    fn usage_machine(&self, cx: &gpui::App) -> Option<Machine> {
        let host = self.host.id();
        if self.peers.others(host).is_empty() {
            return None;
        }
        let registry = HostRegistry::try_global(cx)?.read(cx);
        Some(Machine {
            name: registry.host_display_name(host).to_owned().into(),
            connected: self.hub.read(cx).state().connected(),
        })
    }

    /// Has the page tell its machine from the window's others.
    pub(super) fn usage_machine_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &self.usage {
            let machine = self.usage_machine(cx);
            (open.view).update(cx, |page, cx| page.set_machine(machine, cx));
        }
    }

    /// Has the page follow the index and the profile shown.
    pub(super) fn usage_model_changed(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.usage else {
            return;
        };
        let (hub, model, profile) = (&self.hub, self.all.clone(), self.usage_profile());
        (open.view).update(cx, |page, cx| page.set_model(hub, model, profile, cx));
    }

    fn open_used(&mut self, chat: &ChatKey, cx: &mut Context<Self>) {
        match chat {
            ChatKey::Chasm(session) => {
                let mention = SessionMention {
                    session: *session,
                    turn: None,
                };
                self.uncover_panes(cx);
                if let Err(why) = self.show_session_link(mention, cx) {
                    self.hint(why, cx);
                }
            }
            // They have no link.
            ChatKey::Together(_) => {}
            ChatKey::Outside(harness, native_id) => {
                let me = cx.weak_entity();
                let what = FetchReq::HistorySession {
                    harness: *harness,
                    native_id: native_id.clone(),
                };
                let req = (self.hub).update(cx, |hub, _| {
                    hub.fetch_to(what, me, Self::used_session_found)
                });
                if let Some(open) = &mut self.usage {
                    open.asked = Some(req);
                }
            }
        }
    }

    fn used_session_found(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Some(open) = &mut self.usage else {
            return;
        };
        if open.asked.take_if(|req| *req == fetched.req).is_none() {
            return;
        }
        let Ok(FetchBody::HistorySession { hit }) = &fetched.body else {
            return self.hint("That session isn't in the history.", cx);
        };
        let hit = (**hit).clone();
        self.history_wanted = Some(SearchResults {
            query: String::new(),
            hits: vec![self.host.id().bind(hit.clone())],
            everywhere: false,
            selected: hit,
        });
        cx.notify();
    }

    /// Shows History at the session asked for, once nothing covers the
    /// window.
    pub(super) fn open_wanted_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_wanted.is_none() || self.modal_open() {
            return;
        }
        let results = self.history_wanted.take();
        self.show_history(results, window, cx);
        if let Some(open) = &self.history {
            open.view.update(cx, |view, _| view.found());
        }
    }
}
