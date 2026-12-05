//! A session's conversation: its `Timeline` in a bottom-aligned virtual
//! list, and beside it what its `Live` topic says is waiting or running.
//!
//! Topic changes only mark the view dirty. The next render projects the
//! rows ([`model`]), diffs them against the shown ones and applies the
//! splices to the list before it lays out, so the list's items never
//! change between a frame's paint and the scroll events that frame
//! handles. The list follows the tail while it is scrolled to the bottom;
//! once the user scrolls up it stays on the row it shows.
//!
//! The host sets each chat's [`Mode`]: only the active one has a composer
//! and request controls, takes focus when asked and marks its session seen.
//! Constructing a chat never moves focus.

mod activation;
pub mod composer;
mod dock;
mod markdown;
pub mod model;
mod rows;
mod tasks;
mod ui;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use chasm_client::{TimelineView, View};
use chasm_editor::Editor;
use chasm_markup_view::MarkupStyle;
use chasm_model::{ItemId, RequestId, ScopeId, SessionId};
use chasm_protocol::{LiveSnapshot, Topic};
use chasm_ui::selectable::{self, Scroller, TextSelection};
use gpui::{
    App, Context, Entity, EventEmitter, Focusable, FollowMode, ListAlignment, ListOffset,
    ListState, MouseButton, MouseDownEvent, Render, ScrollHandle, Subscription, Window, div, list,
    prelude::*, px,
};

use crate::actions::Actions;
use crate::style;
use crate::sync::{Lease, SyncHub};
use markdown::MarkdownCache;
use model::{ChatModel, Row, RowKey, diff};

pub use activation::Mode;

/// Items of a scope subscribed at first; older ones load as the list
/// scrolls up to them.
const TAIL: u32 = 150;

pub struct ChatView {
    session: SessionId,
    mode: Mode,
    hub: Entity<SyncHub>,
    actions: Entity<Actions>,
    /// The composer's text.
    editor: Entity<Editor>,
    /// Options picked on open questions, until answered.
    picks: HashMap<RequestId, dock::Picks>,
    /// The task dock above the composer.
    tasks: tasks::TaskDock,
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
    /// Where each open tool card's wells are scrolled to.
    wells: HashMap<(RowKey, rows::Well), ScrollHandle>,
    /// The transcript's selected text. Its paragraphs are keyed by row,
    /// so rows moving forget it.
    selection: Entity<TextSelection>,
}

/// A read-only chat was clicked: its host may make it the active one.
pub struct FocusRequested;

impl EventEmitter<FocusRequested> for ChatView {}

/// How tall the transcript's fade above the composer is.
const FADE: gpui::Pixels = px(20.);

/// A held topic, and the view's observation of it.
struct Held {
    lease: Lease,
    _observe: Subscription,
}

impl ChatView {
    /// A chat in `mode`. It leaves focus where it is.
    pub fn new(
        session: SessionId,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hub = SyncHub::global(cx);
        let actions = Actions::global(cx);
        cx.observe(&actions, |this, _, cx| {
            // A read-only chat shows no editor; it catches up once shown.
            if this.mode != Mode::ReadOnly {
                this.sync_editor(cx);
            }
            cx.notify();
        })
        .detach();
        // A chat closed while typed into saves its draft now.
        cx.on_release(|this, cx| {
            if this.mode == Mode::Active {
                let session = this.session;
                this.actions.update(cx, |a, cx| a.flush(session, cx));
            }
        })
        .detach();
        // Repainted when it can act again.
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        // Marked seen when the window becomes active, or shows, again.
        cx.observe_window_activation(window, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_visibility(window, |_, _, _, cx| cx.notify())
            .detach();
        let lease = hub.update(cx, |hub, cx| hub.acquire(Topic::Live { session }, cx));
        let live = Held {
            _observe: cx.observe(lease.cell(), |this, _, cx| this.live_changed(cx)),
            lease,
        };
        let editor = Self::new_editor(session, mode, &actions, window, cx);
        let main = Self::hold(&hub, timeline(session, ScopeId::Main {}), cx);
        let list = ListState::new(0, ListAlignment::Bottom, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        let selection = cx.new(|cx| {
            let mut selection = TextSelection::new(cx);
            selection.set_scroller(Some(Scroller::List(list.clone())));
            selection
        });
        // Its highlight is painted from the selection, which changes
        // without the chat otherwise drawing again.
        cx.observe(&selection, |_, _, cx| cx.notify()).detach();
        let mut view = Self {
            session,
            mode,
            hub,
            actions,
            editor,
            picks: HashMap::new(),
            tasks: tasks::TaskDock::default(),
            live,
            scopes: HashMap::from([(ScopeId::Main {}, main)]),
            model: ChatModel::default(),
            rows: Vec::new(),
            list,
            dirty: true,
            markdown: MarkdownCache::default(),
            markup: Rc::new(style::chat_markup(true)),
            markup_plain: Rc::new(style::chat_markup(false)),
            wells: HashMap::new(),
            selection,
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

    /// The composer's focus, while the chat is active.
    pub fn composer_focus(&self, cx: &App) -> Option<gpui::FocusHandle> {
        (self.mode == Mode::Active).then(|| self.editor.read(cx).focus_handle(cx))
    }

    /// The transcript has focus, for its selected text's keys.
    pub fn transcript_focused(&self, window: &Window, cx: &App) -> bool {
        self.selection.focus_handle(cx).is_focused(window)
    }

    /// Changes what the chat lets the user do. The transcript stays as it
    /// is; a composer that stops being typed into has its draft saved now.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        if self.mode.flushes_to(mode) {
            let session = self.session;
            self.actions.update(cx, |a, cx| a.flush(session, cx));
        }
        if self.mode == Mode::ReadOnly {
            self.sync_editor(cx);
        }
        self.mode = mode;
        self.editor.update(cx, |editor, cx| {
            editor.set_read_only(mode != Mode::Active, cx)
        });
        cx.notify();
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
    /// chat is active in the key window.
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
        let seen = self.mode.seen_turn(
            window.is_window_active() && window.is_visible(),
            &live.state.turn,
            live.state.last_turn,
        );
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
        // A card opened again starts where a new one does.
        self.wells.retain(|(k, _), _| *k != key);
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
        let old_len = self.rows.len();
        if patch
            .splices
            .iter()
            .any(|s| s.count != s.old.len() && s.old.end < old_len)
        {
            self.selection.update(cx, |s, cx| s.reset(cx));
        }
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
        // Wells go with their cards: a collapsed run or subagent takes its
        // calls' cards, and their scroll positions, with it.
        let open: HashSet<&RowKey> = self
            .rows
            .iter()
            .map(|r| &r.key)
            .filter(|k| self.model.is_open(k))
            .collect();
        self.wells.retain(|(k, _), _| open.contains(k));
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
        .pt(style::space::S16 + style::space::S8)
        .pb(px(32.));
        // The transcript fades out above the composer instead of being cut
        // by it (`.composer::before`).
        let fade_background = gpui::linear_gradient(
            180.,
            gpui::linear_color_stop(style::alpha(style::bg(), 0.), 0.),
            gpui::linear_color_stop(style::bg(), 1.),
        );
        let fade = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(FADE)
            .bg(fade_background);
        // An inactive chat recedes (`.apv .conv`).
        let opacity = if self.mode == Mode::ReadOnly { 0.7 } else { 1. };
        let pane = div().flex_1().min_h_0().flex().flex_col().child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(
                    crate::icons::ink_frame(
                        opacity,
                        selectable::area(&self.selection, cx)
                            .size_full()
                            .child(transcript),
                    )
                    .fade_bottom(FADE, fade_background),
                )
                .child(fade),
        );
        match self.mode {
            Mode::Active => pane
                .children(self.dock(cx))
                .child(self.composer(window, cx)),
            // Shown as it was, but nothing under the overlay takes a click.
            Mode::Suspended => pane.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .capture_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .children(self.dock(cx))
                    .child(self.composer(window, cx)),
            ),
            // A click anywhere asks for focus and goes on to what it hit.
            Mode::ReadOnly => pane
                .capture_any_mouse_down(cx.listener(|_, event: &MouseDownEvent, _, cx| {
                    if event.button == MouseButton::Left {
                        cx.emit(FocusRequested);
                    }
                }))
                .child(self.composer_preview(cx)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use gpui::{FocusHandle, TestAppContext, VisualTestContext};

    use super::*;
    use crate::actions::draft::SAVE_DELAY;

    /// Two chats side by side under a host holding focus, as a split
    /// would mount them.
    struct Host {
        focus: FocusHandle,
        left: Entity<ChatView>,
        right: Entity<ChatView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .child(self.left.clone())
                .child(self.right.clone())
        }
    }

    fn session(n: u8) -> SessionId {
        format!("{:026}", n).parse().unwrap()
    }

    fn mount(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(|cx| {
            chasm_editor::init(cx);
            composer::init(cx);
            SyncHub::init_offline(cx);
            Actions::init(cx);
        });
        cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            let left = cx.new(|cx| ChatView::new(session(1), Mode::Active, window, cx));
            let right = cx.new(|cx| ChatView::new(session(2), Mode::ReadOnly, window, cx));
            assert!(focus.is_focused(window), "a new chat took focus");
            Host { focus, left, right }
        })
    }

    #[gpui::test]
    fn construction_leaves_focus_where_it_is(cx: &mut TestAppContext) {
        let (host, cx) = mount(cx);
        cx.run_until_parked();
        cx.update(|window, cx| {
            let host = host.read(cx);
            assert!(host.focus.is_focused(window));
            assert!(host.left.read(cx).composer_focus(cx).is_some());
            assert!(host.right.read(cx).composer_focus(cx).is_none());
        });
    }

    #[gpui::test]
    fn leaving_active_saves_the_draft_now(cx: &mut TestAppContext) {
        let (host, cx) = mount(cx);
        let (left, right) = cx.update(|_, cx| {
            let host = host.read(cx);
            (host.left.clone(), host.right.clone())
        });
        let due = |cx: &mut VisualTestContext, s: SessionId| {
            cx.update(|_, cx| Actions::global(cx).read(cx).draft(s).and_then(|d| d.due()))
        };
        // Not saved early: due a full delay after the edits, however long
        // the test takes to get here.
        let later = Instant::now() + SAVE_DELAY;
        cx.update(|_, cx| {
            Actions::global(cx).update(cx, |a, cx| {
                // chasmd's drafts, which edits are saved against.
                let empty = chasm_protocol::Draft {
                    rev: chasm_protocol::DraftRev(1),
                    text: String::new(),
                };
                a.live_draft(session(1), &empty, cx);
                a.live_draft(session(2), &empty, cx);
                a.edited(session(1), "left draft", cx);
                a.edited(session(2), "right draft", cx);
            })
        });
        assert!(due(cx, session(1)).is_some_and(|d| d >= later));

        // Passive changes save nothing early.
        right.update(cx, |chat, cx| chat.set_mode(Mode::Suspended, cx));
        right.update(cx, |chat, cx| chat.set_mode(Mode::ReadOnly, cx));
        assert!(due(cx, session(2)).is_some_and(|d| d >= later));

        // Switching which chat is active saves the one left behind.
        left.update(cx, |chat, cx| chat.set_mode(Mode::ReadOnly, cx));
        right.update(cx, |chat, cx| chat.set_mode(Mode::Active, cx));
        assert!(due(cx, session(1)).is_some_and(|d| d <= Instant::now()));
        assert!(due(cx, session(2)).is_some_and(|d| d >= later));
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(
                host.read(cx).focus.is_focused(window),
                "a mode change moved focus"
            );
            assert!(left.read(cx).composer_focus(cx).is_none());
            assert!(right.read(cx).composer_focus(cx).is_some());
            assert!(left.read(cx).editor.read(cx).is_read_only());
            assert!(!right.read(cx).editor.read(cx).is_read_only());
            // Both drafts are kept.
            let actions = Actions::global(cx);
            let actions = actions.read(cx);
            assert_eq!(actions.draft(session(1)).unwrap().text(), "left draft");
            assert_eq!(actions.draft(session(2)).unwrap().text(), "right draft");
        });
    }

    #[gpui::test]
    fn closing_an_active_chat_saves_its_draft_now(cx: &mut TestAppContext) {
        let (_host, cx) = mount(cx);
        let later = Instant::now() + SAVE_DELAY;
        let chat = cx.update(|window, cx| {
            Actions::global(cx).update(cx, |a, cx| {
                let empty = chasm_protocol::Draft {
                    rev: chasm_protocol::DraftRev(1),
                    text: String::new(),
                };
                a.live_draft(session(3), &empty, cx);
                a.edited(session(3), "typed then closed", cx);
            });
            cx.new(|cx| ChatView::new(session(3), Mode::Active, window, cx))
        });
        let due = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                Actions::global(cx)
                    .read(cx)
                    .draft(session(3))
                    .and_then(|d| d.due())
            })
        };
        assert!(due(cx).is_some_and(|d| d >= later));
        // The host lets go of the active chat without changing its mode.
        drop(chat);
        // Dropped entities are released once an update ends.
        cx.update(|_, _| {});
        assert!(due(cx).is_some_and(|d| d <= Instant::now()));
    }
}
