//! A session's conversation: its `Timeline` in a bottom-aligned virtual
//! list, and beside it what its `Live` topic says is waiting or running.
//!
//! Topic changes only mark the view dirty. The next render projects the
//! rows ([`model`]), diffs them against the shown ones and applies the
//! splices to the list before it lays out, so the list's items never
//! change between a frame's paint and the scroll events that frame
//! handles. The list follows the tail while it is scrolled to the bottom;
//! once the user scrolls up it stays on the row it shows.

pub mod composer;
mod dock;
mod markdown;
pub mod model;
mod rows;

use std::collections::HashMap;
use std::rc::Rc;

use chasm_client::{TimelineView, View};
use chasm_editor::Editor;
use chasm_markup_view::MarkupStyle;
use chasm_model::{ItemId, RequestId, ScopeId, SessionId, TurnState};
use chasm_protocol::{LiveSnapshot, Topic};
use gpui::{
    App, Context, Entity, Focusable, FollowMode, ListAlignment, ListOffset, ListState, Render,
    Subscription, Window, div, list, prelude::*, px,
};

use crate::actions::Actions;
use crate::style;
use crate::sync::{Lease, SyncHub};
use markdown::MarkdownCache;
use model::{ChatModel, Row, RowKey, diff};

/// Items of a scope subscribed at first; older ones load as the list
/// scrolls up to them.
const TAIL: u32 = 150;

pub struct ChatView {
    session: SessionId,
    hub: Entity<SyncHub>,
    actions: Entity<Actions>,
    /// The composer's text.
    editor: Entity<Editor>,
    /// Options picked on open questions, until answered.
    picks: HashMap<RequestId, dock::Picks>,
    live: Held,
    /// The main scope and each expanded subagent's.
    scopes: HashMap<ScopeId, Held>,
    model: ChatModel,
    /// What the list shows, row for row.
    rows: Vec<Row>,
    list: ListState,
    /// A topic or the user changed what the rows should be.
    dirty: bool,
    markdown: MarkdownCache,
    markup: Rc<MarkupStyle>,
    /// For the block of a message that is still streaming.
    markup_plain: Rc<MarkupStyle>,
}

/// A held topic, and the view's observation of it.
struct Held {
    lease: Lease,
    _observe: Subscription,
}

impl ChatView {
    pub fn new(session: SessionId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        let actions = Actions::global(cx);
        cx.observe(&actions, |this, _, cx| {
            this.sync_editor(cx);
            cx.notify();
        })
        .detach();
        // Repainted when it can act again.
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        // Marked seen when the window becomes active again.
        cx.observe_window_activation(window, |_, _, cx| cx.notify())
            .detach();
        let lease = hub.update(cx, |hub, cx| hub.acquire(Topic::Live { session }, cx));
        let live = Held {
            _observe: cx.observe(lease.cell(), |this, _, cx| this.live_changed(cx)),
            lease,
        };
        let editor = Self::new_editor(session, &actions, window, cx);
        let main = Self::hold(&hub, timeline(session, ScopeId::Main {}), cx);
        let list = ListState::new(0, ListAlignment::Bottom, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        let mut view = Self {
            session,
            hub,
            actions,
            editor,
            picks: HashMap::new(),
            live,
            scopes: HashMap::from([(ScopeId::Main {}, main)]),
            model: ChatModel::default(),
            rows: Vec::new(),
            list,
            dirty: true,
            markdown: MarkdownCache::default(),
            markup: Rc::new(style::chat_markup(true)),
            markup_plain: Rc::new(style::chat_markup(false)),
        };
        // A topic another view holds or that lingers already has its view.
        view.live_changed(cx);
        view
    }

    /// The session's `Live` view, if it arrived.
    fn live_snapshot(&self, cx: &App) -> Option<Box<LiveSnapshot>> {
        self.live_ref(cx).cloned().map(Box::new)
    }

    /// The session's `Live` view, borrowed for rendering.
    fn live_ref<'a>(&self, cx: &'a App) -> Option<&'a LiveSnapshot> {
        match self.hub.read(cx).view(&self.live.lease)? {
            (View::Live(live), _) => live.as_deref(),
            _ => None,
        }
    }

    /// The composer's focus.
    pub fn composer_focus(&self, cx: &App) -> gpui::FocusHandle {
        self.editor.read(cx).focus_handle(cx)
    }

    fn live_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(live) = self.live_snapshot(cx) {
            let session = self.session;
            self.actions
                .update(cx, |a, cx| a.live_draft(session, &live.draft, cx));
        }
        // The dock and composer follow `Live`.
        cx.notify();
    }

    /// Drops the pending prompts `Live` and the transcript have taken over,
    /// and marks the session seen once its latest turn is over while the
    /// window is active.
    fn reconcile(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(live) = self.live_snapshot(cx) else {
            return;
        };
        let hub = self.hub.clone();
        let echoed: Vec<_> = {
            let hub = hub.read(cx);
            let view = self.view(hub, &ScopeId::Main {});
            self.actions
                .read(cx)
                .prompts
                .shown(self.session, None)
                .map(|p| p.id)
                .filter(|id| view.is_some_and(|v| v.get(&ItemId::for_action(*id)).is_some()))
                .collect()
        };
        self.prune_picks(&live.state.open_requests);
        let session = self.session;
        let seen = match (&live.state.turn, live.state.last_turn) {
            (TurnState::Idle {}, Some(turn)) if window.is_window_active() => Some(turn),
            _ => None,
        };
        self.actions.update(cx, |a, cx| {
            a.prompts
                .reconcile(session, &live, |id| echoed.contains(&id));
            if let Some(turn) = seen {
                a.mark_seen(session, turn, cx);
            }
        });
    }

    pub fn session(&self) -> SessionId {
        self.session
    }

    fn hold(hub: &Entity<SyncHub>, topic: Topic, cx: &mut Context<Self>) -> Held {
        let lease = hub.update(cx, |hub, cx| hub.acquire(topic, cx));
        let observe = cx.observe(lease.cell(), |this, _, cx| this.invalidate(cx));
        Held {
            lease,
            _observe: observe,
        }
    }

    fn invalidate(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        cx.notify();
    }

    /// Opens or closes a row's details.
    fn toggle(&mut self, key: RowKey, cx: &mut Context<Self>) {
        self.model.toggle(key);
        self.invalidate(cx);
    }

    fn view<'a>(&self, hub: &'a SyncHub, scope: &ScopeId) -> Option<&'a TimelineView> {
        match hub.view(&self.scopes.get(scope)?.lease)? {
            (View::Timeline(view), _) => Some(view),
            _ => None,
        }
    }

    /// Brings the rows and the list up to date with the topics.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.project_holding(cx);

        // A reader at the main scope's "earlier messages" row keeps the
        // content below it where it is once the page arrives above it.
        let top = self.list.logical_scroll_top();
        let below_older = match self.rows.get(top.item_ix) {
            Some(Row {
                key: RowKey::Older(_),
                ..
            }) if !self.list.is_following_tail() => self.rows.get(top.item_ix + 1).map(|r| {
                let shown = self
                    .list
                    .bounds_for_item(top.item_ix)
                    .map_or(px(0.), |b| b.size.height - top.offset_in_item);
                (r.key.clone(), shown)
            }),
            _ => None,
        };
        let patch = diff(&self.rows, &rows);
        for splice in &patch.splices {
            self.list.splice(splice.old.clone(), splice.count);
        }
        for range in &patch.remeasure {
            self.list.remeasure_items(range.clone());
        }
        if let Some((key, shown)) = below_older
            && let Some(ix) = rows.iter().position(|r| r.key == key)
            && ix > 0
            && !matches!(rows[ix - 1].key, RowKey::Older(_))
        {
            self.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
            // The rows above are measured by this frame's layout; the
            // next frame moves back down by the part of the "earlier
            // messages" row that was in view.
            if shown > px(0.) {
                cx.on_next_frame(window, move |this, _, cx| {
                    this.list.scroll_by(-shown);
                    cx.notify();
                });
            }
        }
        self.rows = rows;
    }

    /// The rows to show, holding the scope of every open subagent and
    /// letting go of the rest. A scope still lingering after it was let go
    /// has its view already, so it shows in the same projection.
    fn project_holding(&mut self, cx: &mut Context<Self>) -> Vec<Row> {
        loop {
            let hub = self.hub.clone();
            let hub_ref = hub.read(cx);
            let views: HashMap<&ScopeId, &TimelineView> = self
                .scopes
                .keys()
                .filter_map(|s| Some((s, self.view(hub_ref, s)?)))
                .collect();
            let rows = self.model.project(|s| views.get(s).copied());
            let wanted = self.model.open_scopes(|s| views.get(s).copied());
            drop(views);

            self.scopes
                .retain(|scope, _| *scope == ScopeId::Main {} || wanted.contains(scope));
            let mut warm = false;
            for scope in wanted {
                if !self.scopes.contains_key(&scope) {
                    let held = Self::hold(&self.hub, timeline(self.session, scope.clone()), cx);
                    self.scopes.insert(scope.clone(), held);
                    warm |= self.view(self.hub.read(cx), &scope).is_some();
                }
            }
            if !warm {
                return rows;
            }
        }
    }

    /// Asks for the page above a scope's shown rows.
    fn load_older(&mut self, scope: &ScopeId, cx: &mut Context<Self>) {
        if let Some(held) = self.scopes.get(scope) {
            self.hub.update(cx, |hub, _| hub.load_older(&held.lease));
        }
    }

    /// Asks for the main scope's page above its shown rows if the row
    /// standing for it is in view.
    fn load_older_in_view(&mut self, cx: &mut Context<Self>) {
        let Some(Row {
            key: RowKey::Older(ScopeId::Main {}),
            ..
        }) = self.rows.first()
        else {
            return;
        };
        // All rows fit, so the first is in view, wherever the list's
        // scroll top says it is.
        let fits = self.list.max_offset_for_scrollbar().y <= px(0.);
        let in_view = self.list.item_is_above_viewport(0) == Some(false)
            && self.list.item_is_below_viewport(0) == Some(false);
        if fits || in_view {
            self.load_older(&ScopeId::Main {}, cx);
        }
    }
}

fn timeline(session: SessionId, scope: ScopeId) -> Topic {
    Topic::Timeline {
        session,
        scope,
        tail: TAIL,
    }
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dirty {
            self.dirty = false;
            self.sync(window, cx);
        }
        self.reconcile(window, cx);
        let transcript = list(
            self.list.clone(),
            cx.processor(|this, ix: usize, window, cx| this.render_row(ix, window, cx)),
        )
        .size_full()
        .pt(px(20.))
        .pb(px(24.));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(transcript))
            .children(self.dock(cx))
            .child(self.composer(cx))
    }
}
