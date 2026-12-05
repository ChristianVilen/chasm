//! A session's conversation: its `Timeline` in a bottom-aligned virtual
//! list, and beside it what its `Live` topic says is waiting or running.
//!
//! Topic changes only mark the view dirty. The next render projects the
//! rows ([`model`]), diffs them against the shown ones and applies the
//! splices to the list before it lays out, so the list's items never
//! change between a frame's paint and the scroll events that frame
//! handles. The list follows the tail while it is scrolled to the bottom;
//! once the user scrolls up it stays on the row it shows.

mod dock;
mod markdown;
pub mod model;
mod rows;

use std::collections::HashMap;
use std::rc::Rc;

use chasm_client::{TimelineView, View};
use chasm_markup_view::MarkupStyle;
use chasm_model::{ScopeId, SessionId};
use chasm_protocol::Topic;
use gpui::{
    Context, Entity, FollowMode, ListAlignment, ListOffset, ListState, Render, Subscription,
    Window, div, list, prelude::*, px,
};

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
    pub fn new(session: SessionId, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::global(cx);
        // Only the dock reads it, at render.
        let lease = hub.update(cx, |hub, cx| hub.acquire(Topic::Live { session }, cx));
        let live = Held {
            _observe: cx.observe(lease.cell(), |_, _, cx| cx.notify()),
            lease,
        };
        let main = Self::hold(&hub, timeline(session, ScopeId::Main {}), cx);
        let list = ListState::new(0, ListAlignment::Bottom, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            session,
            hub,
            live,
            scopes: HashMap::from([(ScopeId::Main {}, main)]),
            model: ChatModel::default(),
            rows: Vec::new(),
            list,
            dirty: true,
            markdown: MarkdownCache::default(),
            markup: Rc::new(style::chat_markup(true)),
            markup_plain: Rc::new(style::chat_markup(false)),
        }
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
    }
}
