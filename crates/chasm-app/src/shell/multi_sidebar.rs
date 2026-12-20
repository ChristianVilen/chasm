//! Unified multi-host sidebar rendered when one or more remote servers are
//! registered.
//!
//! Each host builds and caches its own [`Listed`] section using its own
//! `SidebarModel`, `Workspace` view, folds, worktree order, and sorting. Only
//! non-collapsed hosts contribute body rows and keyboard stops to the shared
//! virtualized [`ListState`].
//!
//! Zero-remote mode continues to render [`super::sidebar_view::SidebarView`]
//! untouched so local-only behavior, spacing, and caching stay identical.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use chasm_config::SidebarSort;
use chasm_model::{SessionId, TerminalId};
use gpui::{
    App, Context, Entity, EntityId, IntoElement, ListAlignment, ListState, Render, Subscription,
    WeakEntity, Window, div, list, prelude::*, px,
};

use super::sidebar_view::{
    DRAG_EDGE, DRAG_STEP, ListKey, Listed, OVERDRAW, ROW_HINT, SidebarInputs, build_listed,
};
use super::{Root, Shell};
use crate::hosts::{HostId, HostRegistry, Hosted, ServerId};
use crate::icons::forget_spin_scope;
use crate::sidebar::focus::{FocusModel, Summary};
use crate::sidebar::hosts::{
    HostAction, HostHeaderState, HostHealth, OnHostAction, WhileAwaySummary, host_header,
    while_away_banner,
};
use crate::sidebar::peek;
use crate::sidebar::{self, Item, ItemKey, Mark};
use crate::style::{self, Typed as _};
use crate::workspace::Selection;

/// Host-qualified key preserving scroll positions across section updates.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum MultiRowKey {
    Header(HostId),
    WhileAway(ServerId),
    Launch(chasm_protocol::LaunchRequestId),
    Item(HostId, ItemKey),
}

/// Shared rendering context for one host section, stored once per host rather
/// than cloned into every flattened row.
struct HostSectionContext {
    host: HostId,
    name: String,
    listing: Rc<super::sidebar_view::Listing>,
    inputs: SidebarInputs,
    health: HostHealth,
    last_synced_ms: Option<i64>,
    peek_hooks: peek::Hooks,
    is_active: bool,
    shortcut_offset: usize,
}

/// One row of the flattened multi-host sidebar list.
enum MultiRow {
    Header(HostHeaderState),
    WhileAway {
        host: HostId,
        summary: WhileAwaySummary,
    },
    Launch(Box<crate::remote_launch::TrackedLaunch>),
    Item {
        section_ix: usize,
        item: Item,
    },
}

/// Pure snapshot of one host section for composition and testing.
#[cfg(test)]
pub(crate) struct HostSectionInput {
    pub host: HostId,
    pub header: HostHeaderState,
    pub while_away: Option<WhileAwaySummary>,
    pub item_keys: Vec<ItemKey>,
}

/// Flattens host sections into `(MultiRowKey, row_index)` omitting bodies of
/// collapsed hosts. Used by unit tests.
#[cfg(test)]
pub(crate) fn flatten_section_keys(
    sections: &[HostSectionInput],
) -> Vec<(MultiRowKey, usize, Option<usize>)> {
    let mut out = Vec::new();
    for (section_ix, section) in sections.iter().enumerate() {
        out.push((MultiRowKey::Header(section.host.clone()), section_ix, None));
        if section.header.collapsed {
            continue;
        }
        if let Some(summary) = &section.while_away {
            out.push((
                MultiRowKey::WhileAway(summary.server_id.clone()),
                section_ix,
                None,
            ));
        }
        for (item_ix, key) in section.item_keys.iter().enumerate() {
            out.push((
                MultiRowKey::Item(section.host.clone(), key.clone()),
                section_ix,
                Some(item_ix),
            ));
        }
    }
    out
}

/// Collects keyboard-navigable stops from non-collapsed hosts in section order.
pub(crate) fn flatten_visible_stops(
    hosts: &[(HostId, bool, Vec<Selection>)],
) -> Vec<Hosted<Selection>> {
    let mut out = Vec::new();
    for (host, collapsed, stops) in hosts {
        if *collapsed {
            continue;
        }
        for &sel in stops {
            out.push(Hosted::new(host.clone(), sel));
        }
    }
    out
}

/// Resolves a 1-based global shortcut number (`1..=9`) to its host and
/// selection across non-collapsed hosts in sidebar order.
pub(crate) fn numbered_visible_line(
    hosts: &[(HostId, bool, Vec<Selection>)],
    number: usize,
) -> Option<Hosted<Selection>> {
    if number == 0 || number > crate::sidebar::focus::SHORTCUTS {
        return None;
    }
    let mut remaining = number - 1;
    for (host, collapsed, shown) in hosts {
        if *collapsed {
            continue;
        }
        if remaining < shown.len() {
            return Some(Hosted::new(host.clone(), shown[remaining]));
        }
        remaining -= shown.len();
    }
    None
}

/// Advances the running global shortcut offset for one host section,
/// returning `(this_section_offset, next_offset)`. Collapsed hosts get `None`
/// and do not advance the sequence.
pub(crate) fn advance_shortcut_offset(
    offset: usize,
    collapsed: bool,
    shown_count: usize,
) -> (Option<usize>, usize) {
    if collapsed {
        (None, offset)
    } else {
        (Some(offset), offset.saturating_add(shown_count))
    }
}

/// What the multi-host sidebar last observed so unchanged frames reuse its
/// cached drawing.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct MultiSidebarStamp {
    pub active_host: HostId,
    pub collapsed: BTreeSet<HostId>,
    pub width: f32,
    pub per_host: Vec<(
        HostId,
        HostHeaderState,
        Option<WhileAwaySummary>,
        SidebarInputs,
    )>,
}

pub(super) struct MultiSidebar {
    root: WeakEntity<Root>,
    scope: EntityId,
    color_revision: crate::style::ColorRevision,
    list: ListState,
    sections: BTreeMap<HostId, Listed>,
    keys: Vec<MultiRowKey>,
    pending_scroll_to_host: Option<HostId>,
    stamp: Option<MultiSidebarStamp>,
    host_subs: BTreeMap<HostId, [Subscription; 2]>,
    _observe: [Subscription; 2],
}

impl MultiSidebar {
    pub fn new(root: &Entity<Root>, cx: &mut Context<Self>) -> Self {
        let registry = HostRegistry::global(cx);
        let observe = [
            cx.observe(&registry, |_, _, cx| cx.notify()),
            cx.observe_global::<chasm_ui::theme::Theme>(|this: &mut Self, cx| {
                if this.color_revision.changed(cx) {
                    cx.notify();
                }
            }),
        ];
        cx.on_release(|this: &mut Self, cx| forget_spin_scope(this.scope, cx))
            .detach();
        let list = ListState::new(0, ListAlignment::Top, px(OVERDRAW));
        let root_for_scroll = root.downgrade();
        list.set_scroll_handler(move |_, _, cx| {
            let _ = root_for_scroll.update(cx, |root, cx| {
                for shell in root.all_shells() {
                    shell.update(cx, |s, cx| {
                        s.peek.update(cx, |peek, cx| peek.dismiss(false, cx));
                        s.worktree_hover.update(cx, |h, cx| h.dismiss(false, cx));
                    });
                }
            });
        });
        Self {
            root: root.downgrade(),
            scope: cx.entity_id(),
            color_revision: crate::style::ColorRevision::current(cx),
            list,
            sections: BTreeMap::new(),
            keys: Vec::new(),
            pending_scroll_to_host: None,
            stamp: None,
            host_subs: BTreeMap::new(),
            _observe: observe,
        }
    }

    /// Keeps per-host `Shell` and `HoverPeek` observations in sync so
    /// updates on inactive hosts and hover peeks redraw the unified sidebar.
    fn sync_host_subs(
        &mut self,
        hosts: Vec<(
            HostId,
            Entity<Shell>,
            Entity<crate::sidebar::peek::HoverPeek>,
        )>,
        cx: &mut Context<Self>,
    ) {
        let alive: BTreeSet<HostId> = hosts.iter().map(|(h, _, _)| h.clone()).collect();
        self.host_subs.retain(|h, _| alive.contains(h));
        for (host_id, shell, peek) in hosts {
            if self.host_subs.contains_key(&host_id) {
                continue;
            }
            let sub_shell = cx.observe(&shell, |_, _, cx| cx.notify());
            let sub_peek = cx.observe(&peek, |_, _, cx| cx.notify());
            self.host_subs.insert(host_id, [sub_shell, sub_peek]);
        }
    }

    pub fn scope(&self) -> EntityId {
        self.scope
    }

    /// Requests that the sidebar scroll so `host`'s header row is visible on
    /// the next render (after the list reflects newly added/switched hosts).
    pub fn scroll_to_host(&mut self, host: HostId, cx: &mut Context<Self>) {
        self.pending_scroll_to_host = Some(host);
        cx.notify();
    }

    pub fn changed(&mut self, stamp: MultiSidebarStamp, cx: &App) -> bool {
        let colors_changed = self.color_revision.changed(cx);
        let stamp_changed = self.stamp.as_ref() != Some(&stamp);
        self.stamp = Some(stamp);
        colors_changed || stamp_changed || self.pending_scroll_to_host.is_some()
    }

    #[allow(clippy::type_complexity)]
    fn rebuild_sections(
        &mut self,
        root: &Root,
        cx: &App,
    ) -> (
        Vec<HostSectionContext>,
        Vec<MultiRow>,
        Vec<MultiRowKey>,
        Summary,
        crate::sidebar::model::Archived,
        bool,
        SidebarSort,
    ) {
        let registry = HostRegistry::global(cx);
        let reg = registry.read(cx);
        let host_ids = reg.host_ids();
        let active_host = root.active_host().clone();
        let mut alive = BTreeSet::new();
        let mut contexts = Vec::with_capacity(host_ids.len());
        let mut rows = Vec::new();
        let mut new_keys = Vec::new();
        let mut total_attention = Summary::default();
        let mut combined_archived = crate::sidebar::model::Archived::default();
        let mut active_focused = false;
        let mut active_sort = SidebarSort::Manual;
        let mut shortcut_offset = 0usize;

        for (ix, host_id) in host_ids.iter().enumerate() {
            let Some(shell_entity) = root.shell_for(host_id) else {
                continue;
            };
            alive.insert(host_id.clone());
            let shell = shell_entity.read(cx);
            let key: ListKey = shell.list_key();
            let listed = match self.sections.get(host_id) {
                Some(existing) if existing.key == key => existing,
                _ => {
                    let built = build_listed(key, shell, cx);
                    self.sections.insert(host_id.clone(), built);
                    self.sections.get(host_id).expect("just inserted")
                }
            };
            let focus: &FocusModel = listed.listing.borrow_dependent();
            total_attention.needs_you += focus.attention.needs_you;
            total_attention.unread += focus.attention.unread;
            let is_active = *host_id == active_host;
            if is_active {
                active_focused = focus.focused;
                active_sort = shell.sidebar_order().sort;
                combined_archived = focus.archived.clone();
            }

            let entry = reg.entry(host_id);
            let status = entry
                .map(|e| e.status(cx))
                .unwrap_or(crate::hosts::HostStatus::Unavailable);
            let last_synced_ms = entry
                .and_then(|e| e.record())
                .and_then(|r| r.last_synced_ms);
            let health = if host_id.is_local() {
                HostHealth::of(&status, None)
            } else {
                HostHealth::of(&status, last_synced_ms)
            };
            let host_name = reg.host_display_name(host_id).to_owned();
            let pending_launches = entry
                .and_then(|e| e.record())
                .map_or(0, |r| r.pending_launches.len());
            let collapsed = root.is_host_collapsed(host_id);
            let header = HostHeaderState {
                host: host_id.clone(),
                name: host_name.clone(),
                health: health.clone(),
                collapsed,
                needs_you: focus.attention.needs_you,
                can_act: shell.hub.read(cx).state().can_act(),
                is_first: ix == 0,
                pending_launches,
            };
            new_keys.push(MultiRowKey::Header(host_id.clone()));
            rows.push(MultiRow::Header(header));
            if collapsed {
                continue;
            }
            if let HostId::Remote(server_id) = host_id
                && let Some(summary) = root.while_away_for(server_id)
            {
                new_keys.push(MultiRowKey::WhileAway(server_id.clone()));
                rows.push(MultiRow::WhileAway {
                    host: host_id.clone(),
                    summary: summary.clone(),
                });
            }
            if let HostId::Remote(server_id) = host_id
                && let Some(coord) = crate::remote_launch::RemoteLaunchCoordinator::try_global(cx)
            {
                for launch in coord.read(cx).launches_for(server_id) {
                    new_keys.push(MultiRowKey::Launch(launch.request_id));
                    rows.push(MultiRow::Launch(Box::new(launch.clone())));
                }
            }
            let inputs = shell.sidebar_inputs(cx);
            let peek = shell.peek.read(cx);
            let peek_hooks = peek::Hooks {
                peek: shell.peek.downgrade(),
                shown: peek.shown().map(|(session, preview)| peek::Shown {
                    session,
                    preview: preview.clone(),
                    branch: peek::branch(focus, session),
                    memory: inputs.peek_memory.clone(),
                }),
                worktree: shell.worktree_hover.downgrade(),
            };
            let section_ix = contexts.len();
            let (section_offset, next_offset) =
                advance_shortcut_offset(shortcut_offset, false, focus.shown().count());
            shortcut_offset = next_offset;
            contexts.push(HostSectionContext {
                host: host_id.clone(),
                name: host_name,
                listing: listed.listing.clone(),
                inputs,
                health,
                last_synced_ms,
                peek_hooks,
                is_active,
                shortcut_offset: section_offset.unwrap_or(0),
            });
            for (item_ix, &item) in listed.items.iter().enumerate() {
                let item_key = listed.keys[item_ix].clone();
                new_keys.push(MultiRowKey::Item(host_id.clone(), item_key));
                rows.push(MultiRow::Item { section_ix, item });
            }
        }
        self.sections.retain(|h, _| alive.contains(h));
        (
            contexts,
            rows,
            new_keys,
            total_attention,
            combined_archived,
            active_focused,
            active_sort,
        )
    }

    fn sync_list(&mut self, new_keys: Vec<MultiRowKey>, cx: &App) {
        let old = &self.keys;
        let head = old
            .iter()
            .zip(&new_keys)
            .take_while(|(a, b)| a == b)
            .count();
        let (old_rest, new_rest) = (&old[head..], &new_keys[head..]);
        let tail = old_rest
            .iter()
            .rev()
            .zip(new_rest.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let top = self.list.logical_scroll_top();
        let kept = (top.item_ix > 0 || top.offset_in_item > px(0.))
            .then(|| old.get(top.item_ix))
            .flatten()
            .and_then(|key| new_keys.iter().position(|k| k == key));
        self.list
            .splice(head..old.len() - tail, new_keys.len() - head - tail);
        if let Some(item_ix) = kept {
            self.list.scroll_to(gpui::ListOffset {
                item_ix,
                offset_in_item: top.offset_in_item,
            });
        }
        self.list = self
            .list
            .clone()
            .with_uniform_item_height(px(ROW_HINT) * chasm_ui::theme::zoom(cx));
        self.keys = new_keys;
        if let Some(target_host) = self.pending_scroll_to_host.take()
            && let Some(ix) = self
                .keys
                .iter()
                .position(|k| *k == MultiRowKey::Header(target_host.clone()))
        {
            self.list.scroll_to_reveal_item(ix);
        }
    }
}

impl Render for MultiSidebar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(root_entity) = self.root.upgrade() else {
            return div().into_any_element();
        };
        let (
            contexts,
            rows,
            new_keys,
            attention,
            archived,
            focused,
            sort,
            top_info,
            width,
            active_shell,
            sub_targets,
        ) = {
            let root = root_entity.read(cx);
            let (contexts, rows, new_keys, attention, archived, focused, sort) =
                self.rebuild_sections(root, cx);
            let active_shell = root.active_shell().clone();
            let shell = active_shell.read(cx);
            let inputs = shell.sidebar_inputs(cx);
            let top_info = (
                inputs.controls,
                (cfg!(debug_assertions) && !shell.paths.channel.as_str().starts_with("demo-"))
                    .then_some(shell.paths.channel.as_str().to_owned()),
                shell.drag.clone(),
                inputs.can_act,
                inputs.profile,
                inputs.actions.undo.clone(),
            );
            let width = inputs.width;
            let sub_targets: Vec<_> = HostRegistry::global(cx)
                .read(cx)
                .host_ids()
                .into_iter()
                .filter_map(|h| {
                    let sh = root.shell_for(&h)?.clone();
                    let pk = sh.read(cx).peek.clone();
                    Some((h, sh, pk))
                })
                .collect();
            (
                contexts,
                rows,
                new_keys,
                attention,
                archived,
                focused,
                sort,
                top_info,
                width,
                active_shell,
                sub_targets,
            )
        };
        self.sync_host_subs(sub_targets, cx);
        let undo_el = Shell::undo_toast(&active_shell.downgrade(), top_info.5.as_ref(), cx);
        self.sync_list(new_keys, cx);
        let contexts = Rc::new(contexts);
        let rows = Rc::new(rows);
        let root_for_host = self.root.clone();
        let on_host_action: OnHostAction = Rc::new(move |action, window, cx| {
            let root = root_for_host.clone();
            window.defer(cx, move |window, cx| {
                let _ = root.update(cx, |root, cx| root.handle_host_action(action, window, cx));
            });
        });
        let root_for_event = self.root.clone();
        let on_global_event: sidebar::OnEvent = Rc::new(move |event, window, cx| {
            let root = root_for_event.clone();
            window.defer(cx, move |window, cx| {
                let _ = root.update(cx, |root, cx| {
                    root.handle_sidebar_global_event(event, window, cx)
                });
            });
        });
        let now_ms = sidebar::now_ms();
        let idle_stop = cx.try_global().copied().unwrap_or_default();
        let root_for_rows = self.root.clone();
        let list_el = sidebar::list_style(list(self.list.clone(), move |ix, window, _| {
            let Some(row) = rows.get(ix) else {
                return div().into_any_element();
            };
            match row {
                MultiRow::Header(state) => {
                    host_header(state, on_host_action.clone()).into_any_element()
                }
                MultiRow::WhileAway { host, summary } => {
                    while_away_banner(host, summary, on_host_action.clone()).into_any_element()
                }
                MultiRow::Launch(launch) => {
                    let status = launch.phase.label(&launch.host_name);
                    let detail = launch
                        .phase
                        .detail()
                        .or(launch.label.as_deref())
                        .or(launch.branch.as_deref())
                        .map(str::to_owned);
                    let color = launch.phase.tone();
                    let mut actions = Vec::new();
                    if matches!(
                        launch.phase,
                        crate::remote_launch::RemoteLaunchPhase::Uncertain { .. }
                    ) {
                        let on_act = on_host_action.clone();
                        let server_id = launch.server_id.clone();
                        let request_id = launch.request_id;
                        actions.push(
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "launch-check-{}",
                                    request_id.0
                                )))
                                .children(crate::dev_control::maybe_target(
                                    || "remote-launch-reconnect-check",
                                ))
                                .cursor_pointer()
                                .px(style::space::S6)
                                .py(style::space::S2)
                                .rounded(style::radius::R4)
                                .border_1()
                                .border_color(style::edge())
                                .bg(style::panel2())
                                .ty(style::ty::CAPTION)
                                .text_color(style::text())
                                .hover(|s| s.bg(style::hover()))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    on_act(
                                        HostAction::ReconnectAndCheckLaunch {
                                            server_id: server_id.clone(),
                                            request_id,
                                        },
                                        window,
                                        cx,
                                    );
                                })
                                .child("Reconnect and check")
                                .into_any_element(),
                        );
                    }
                    if launch.phase.is_in_flight() {
                        let on_act = on_host_action.clone();
                        let server_id = launch.server_id.clone();
                        let request_id = launch.request_id;
                        actions.push(
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "launch-cancel-{}",
                                    request_id.0
                                )))
                                .children(crate::dev_control::maybe_target(
                                    || "remote-launch-cancel",
                                ))
                                .cursor_pointer()
                                .ty(style::ty::CAPTION)
                                .text_color(style::muted())
                                .hover(|s| s.text_color(style::text()))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    on_act(
                                        HostAction::CancelLaunch {
                                            server_id: server_id.clone(),
                                            request_id,
                                        },
                                        window,
                                        cx,
                                    );
                                })
                                .child("Cancel")
                                .into_any_element(),
                        );
                    }
                    if let Some(session) = launch.phase.session() {
                        let on_act = on_host_action.clone();
                        let host = HostId::Remote(launch.server_id.clone());
                        actions.push(
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "launch-open-{}",
                                    launch.request_id.0
                                )))
                                .cursor_pointer()
                                .ty(style::ty::CAPTION)
                                .text_color(style::accent())
                                .hover(|s| s.underline())
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    on_act(
                                        HostAction::OpenWhileAwayTarget {
                                            host: host.clone(),
                                            target: Selection::Agent(session),
                                        },
                                        window,
                                        cx,
                                    );
                                })
                                .child("Open")
                                .into_any_element(),
                        );
                    }
                    if launch.phase.is_terminal() {
                        let on_act = on_host_action.clone();
                        let request_id = launch.request_id;
                        actions.push(
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "launch-dismiss-{}",
                                    request_id.0
                                )))
                                .cursor_pointer()
                                .ty(style::ty::CAPTION)
                                .text_color(style::faint())
                                .hover(|s| s.text_color(style::text()))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    on_act(HostAction::DismissLaunch(request_id), window, cx);
                                })
                                .child("Dismiss")
                                .into_any_element(),
                        );
                    }
                    div()
                        .mx(style::space::S8)
                        .my(style::space::S2)
                        .px(style::space::S8)
                        .py(style::space::S6)
                        .rounded(style::radius::R5)
                        .border_1()
                        .border_color(style::border())
                        .bg(style::panel2())
                        .flex()
                        .flex_col()
                        .gap(style::space::S4)
                        .children(crate::dev_control::maybe_target(|| "remote-launch-status"))
                        .child(
                            div()
                                .ty(style::ty::CAPTION)
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(color)
                                .child(gpui::SharedString::from(status)),
                        )
                        .children(detail.map(|d| {
                            div()
                                .ty(style::ty::CAPTION)
                                .text_color(style::muted())
                                .child(gpui::SharedString::from(d))
                        }))
                        .when(!actions.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(style::space::S8)
                                    .children(actions),
                            )
                        })
                        .into_any_element()
                }
                MultiRow::Item { section_ix, item } => {
                    let Some(ctx) = contexts.get(*section_ix) else {
                        return div().into_any_element();
                    };
                    let inputs = &ctx.inputs;
                    let focus = ctx.listing.borrow_dependent();
                    let mark = |id: TerminalId| {
                        inputs
                            .marks
                            .binary_search_by_key(&id, |&(tid, _)| tid)
                            .map_or(Mark::None, |k| inputs.marks[k].1)
                    };
                    let menu_ctx = |id: SessionId| inputs.actions.menu_ctx(id, inputs.can_act);
                    let offline = !ctx.host.is_local() && ctx.health.is_offline();
                    let cold_msg = (offline && matches!(item, Item::Empty))
                        .then(|| ctx.health.cold_empty_message(&ctx.name));
                    let props = sidebar::Props {
                        host: ctx.host.clone(),
                        offline,
                        frozen_ms: offline.then_some(ctx.last_synced_ms).flatten(),
                        cold_empty_message: cold_msg.as_deref(),
                        loaded: inputs.loaded,
                        selected: ctx.is_active.then_some(inputs.selected).flatten(),
                        chosen: if ctx.is_active { &inputs.chosen } else { &[] },
                        worktree: ctx.is_active.then_some(inputs.worktree.as_ref()).flatten(),
                        can_act: inputs.can_act && !offline,
                        mark: &mark,
                        menu_ctx: &menu_ctx,
                        peek: &ctx.peek_hooks,
                        width: inputs.width,
                        idle_stop,
                        chips: &inputs.chips,
                        ports: &inputs.ports,
                        strays: &inputs.strays,
                        open_key: inputs.open_key.as_deref(),
                        reveal: None,
                        drop: inputs.drop.as_ref(),
                        worktree_drop: inputs.worktree_drop.as_ref(),
                        tab_drop: inputs.tab_drop.as_ref(),
                        ops: &inputs.ops,
                        by_activity: inputs.order.sort == SidebarSort::Activity,
                        renaming: inputs.renaming.as_ref(),
                        shortcut_offset: ctx.shortcut_offset,
                    };
                    let target_host = ctx.host.clone();
                    let root_weak = root_for_rows.clone();
                    let on_row_event: sidebar::OnEvent = Rc::new(move |event, window, cx| {
                        let host = target_host.clone();
                        let root = root_weak.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = root.update(cx, |root, cx| {
                                root.handle_hosted_sidebar_event(host, event, window, cx)
                            });
                        });
                    });
                    sidebar::item(focus, *item, &props, on_row_event, now_ms, window)
                }
            }
        }));
        let scroll = |list: &ListState| {
            let list = list.clone();
            move |at: gpui::Point<gpui::Pixels>, bounds: gpui::Bounds<gpui::Pixels>| {
                if !bounds.contains(&at) {
                    return false;
                }
                let step = if at.y < bounds.top() + px(DRAG_EDGE) {
                    -DRAG_STEP
                } else if at.y > bounds.bottom() - px(DRAG_EDGE) {
                    DRAG_STEP
                } else {
                    return false;
                };
                list.scroll_by(px(step));
                true
            }
        };
        let (projects, worktrees, tabs) =
            (scroll(&self.list), scroll(&self.list), scroll(&self.list));
        let list_wrap = div()
            .id("multi-sidebar-rows")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_drag_move(cx.listener(
                move |_, event: &gpui::DragMoveEvent<sidebar::ProjectDrag>, _, cx| {
                    if projects(event.event.position, event.bounds) {
                        cx.notify();
                    }
                },
            ))
            .on_drag_move(cx.listener(
                move |_, event: &gpui::DragMoveEvent<sidebar::WorktreeDrag>, _, cx| {
                    if worktrees(event.event.position, event.bounds) {
                        cx.notify();
                    }
                },
            ))
            .on_drag_move(cx.listener(
                move |_, event: &gpui::DragMoveEvent<sidebar::TabDrag>, _, cx| {
                    if tabs(event.event.position, event.bounds) {
                        cx.notify();
                    }
                },
            ))
            .child(list_el);
        let top = sidebar::TopRow {
            controls: top_info.0,
            channel: top_info.1.as_deref(),
            drag: &top_info.2,
            can_act: top_info.3,
            profile: top_info.4.as_ref(),
        };
        let sidebar = sidebar::render_multi(
            &attention,
            &archived,
            focused,
            &top,
            list_wrap.into_any_element(),
            undo_el,
            on_global_event,
            width,
            sort,
            cx,
        )
        .child(chasm_ui::scroll_edges::scroll_edges(
            "multi-sidebar-view-edges",
            &self.list,
        ));
        crate::icons::spin_scope(self.scope, sidebar).into_any_element()
    }
}

/// Builds the [`MultiSidebarStamp`] by read-only inspection of `HostRegistry`
/// and every host's `Shell` (safe to call from `Root::render` before any
/// `Shell` is mutably borrowed).
pub(super) fn build_stamp(root: &Root, cx: &App) -> MultiSidebarStamp {
    let registry = HostRegistry::global(cx);
    let reg = registry.read(cx);
    let host_ids = reg.host_ids();
    let mut per_host = Vec::with_capacity(host_ids.len());
    for (ix, host_id) in host_ids.iter().enumerate() {
        let Some(shell_entity) = root.shell_for(host_id) else {
            continue;
        };
        let shell = shell_entity.read(cx);
        let entry = reg.entry(host_id);
        let status = entry
            .map(|e| e.status(cx))
            .unwrap_or(crate::hosts::HostStatus::Unavailable);
        let last_synced_ms = entry
            .and_then(|e| e.record())
            .and_then(|r| r.last_synced_ms);
        let health = if host_id.is_local() {
            HostHealth::of(&status, None)
        } else {
            HostHealth::of(&status, last_synced_ms)
        };
        let pending_launches = entry
            .and_then(|e| e.record())
            .map_or(0, |r| r.pending_launches.len());
        let needs_you = shell
            .model
            .agents()
            .filter(|a| {
                a.needs_attention()
                    && a.effective
                        .as_ref()
                        .is_some_and(|e| e.rank == chasm_protocol::AttentionRank::NeedsYou)
            })
            .count();
        let header = HostHeaderState {
            host: host_id.clone(),
            name: reg.host_display_name(host_id).to_owned(),
            health,
            collapsed: root.is_host_collapsed(host_id),
            needs_you,
            can_act: shell.hub.read(cx).state().can_act(),
            is_first: ix == 0,
            pending_launches,
        };
        let while_away = match host_id {
            HostId::Remote(id) => root.while_away_for(id).cloned(),
            HostId::Local => None,
        };
        per_host.push((
            host_id.clone(),
            header,
            while_away,
            shell.sidebar_inputs(cx),
        ));
    }
    MultiSidebarStamp {
        active_host: root.active_host().clone(),
        collapsed: root.collapsed_hosts().clone(),
        width: root.active_shell().read(cx).sidebar_width,
        per_host,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::ServerId;
    use chasm_protocol::ProjectId;

    fn sid(n: u16) -> SessionId {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn remote(id: &str) -> HostId {
        HostId::Remote(ServerId::parse(id).unwrap())
    }

    fn header(host: HostId, name: &str, collapsed: bool, needs_you: usize) -> HostHeaderState {
        HostHeaderState {
            host,
            name: name.into(),
            health: HostHealth::Connected,
            collapsed,
            needs_you,
            can_act: true,
            is_first: false,
            pending_launches: 0,
        }
    }

    #[test]
    fn collapsing_a_host_omits_its_body_and_preserves_needs_you_count() {
        let srv = remote("srv-build");
        let proj = ProjectId("same-proj".into());
        let sections = vec![
            HostSectionInput {
                host: HostId::Local,
                header: header(HostId::Local, "This Mac", false, 0),
                while_away: None,
                item_keys: vec![ItemKey::Heading(proj.clone())],
            },
            HostSectionInput {
                host: srv.clone(),
                header: header(srv.clone(), "build", true, 3),
                while_away: Some(WhileAwaySummary {
                    server_id: ServerId::parse("srv-build").unwrap(),
                    headline: "2 workers merged".into(),
                    partial_history: false,
                    links: Vec::new(),
                    seen_activity_seqs: Vec::new(),
                    seen_request_causes: Vec::new(),
                }),
                item_keys: vec![ItemKey::Heading(proj)],
            },
        ];
        let flat = flatten_section_keys(&sections);
        assert_eq!(
            flat.iter().map(|(k, _, _)| k).collect::<Vec<_>>(),
            vec![
                &MultiRowKey::Header(HostId::Local),
                &MultiRowKey::Item(
                    HostId::Local,
                    ItemKey::Heading(ProjectId("same-proj".into()))
                ),
                &MultiRowKey::Header(srv),
            ]
        );
        assert_eq!(sections[1].header.needs_you, 3);
    }

    #[test]
    fn identical_project_keys_stay_distinct_across_hosts() {
        let srv = remote("srv-build");
        let proj = ProjectId("same-proj".into());
        let sections = vec![
            HostSectionInput {
                host: HostId::Local,
                header: header(HostId::Local, "This Mac", false, 0),
                while_away: None,
                item_keys: vec![ItemKey::Heading(proj.clone())],
            },
            HostSectionInput {
                host: srv.clone(),
                header: header(srv.clone(), "build", false, 0),
                while_away: None,
                item_keys: vec![ItemKey::Heading(proj.clone())],
            },
        ];
        let keys: Vec<MultiRowKey> = flatten_section_keys(&sections)
            .into_iter()
            .map(|(k, _, _)| k)
            .collect();
        assert_eq!(keys.len(), 4);
        assert_ne!(keys[1], keys[3]);
    }

    #[test]
    fn visible_stops_flatten_across_hosts_skipping_collapsed() {
        let srv_a = remote("srv-a");
        let srv_b = remote("srv-b");
        let hosts = vec![
            (
                HostId::Local,
                false,
                vec![Selection::Agent(sid(1)), Selection::Agent(sid(2))],
            ),
            (srv_a, true, vec![Selection::Agent(sid(3))]),
            (srv_b.clone(), false, vec![Selection::Agent(sid(1))]),
        ];
        let flat = flatten_visible_stops(&hosts);
        assert_eq!(
            flat,
            vec![
                Hosted::new(HostId::Local, Selection::Agent(sid(1))),
                Hosted::new(HostId::Local, Selection::Agent(sid(2))),
                Hosted::new(srv_b, Selection::Agent(sid(1))),
            ]
        );
    }

    #[gpui::test]
    fn single_host_mode_does_not_create_multi_sidebar(cx: &mut gpui::TestAppContext) {
        let (shell, cx) = super::super::sidebar_view::tests::mount(cx);
        cx.run_until_parked();
        let is_multi = cx.update(|_, cx| HostRegistry::global(cx).read(cx).is_multi_host());
        assert!(!is_multi);
        assert!(shell.read_with(cx, |s, _| s.sidebar.is_some()));
    }

    #[test]
    fn global_shortcuts_continue_across_hosts_and_skip_collapsed() {
        let srv_a = remote("srv-a");

        let mut offset = 0usize;
        let (o1, next) = advance_shortcut_offset(offset, false, 2);
        offset = next;
        let (o2, next) = advance_shortcut_offset(offset, false, 3);
        offset = next;
        let (o3, _) = advance_shortcut_offset(offset, false, 5);
        assert_eq!((o1, o2, o3), (Some(0), Some(2), Some(5)));

        // Collapsing the first host resets the next visible host's offset to 0.
        let mut collapsed_offset = 0usize;
        let (c1, next) = advance_shortcut_offset(collapsed_offset, true, 2);
        collapsed_offset = next;
        let (c2, next) = advance_shortcut_offset(collapsed_offset, false, 3);
        collapsed_offset = next;
        let (c3, _) = advance_shortcut_offset(collapsed_offset, false, 5);
        assert_eq!((c1, c2, c3), (None, Some(0), Some(3)));

        let hosts = vec![
            (HostId::Local, false, vec![Selection::Agent(sid(1))]),
            (
                srv_a.clone(),
                false,
                vec![Selection::Agent(sid(2)), Selection::Agent(sid(3))],
            ),
        ];
        assert_eq!(
            numbered_visible_line(&hosts, 1),
            Some(Hosted::new(HostId::Local, Selection::Agent(sid(1))))
        );
        assert_eq!(
            numbered_visible_line(&hosts, 2),
            Some(Hosted::new(srv_a.clone(), Selection::Agent(sid(2))))
        );
        assert_eq!(
            numbered_visible_line(&hosts, 3),
            Some(Hosted::new(srv_a.clone(), Selection::Agent(sid(3))))
        );
        assert_eq!(numbered_visible_line(&hosts, 4), None);

        let hosts_collapsed = vec![
            (HostId::Local, true, vec![Selection::Agent(sid(1))]),
            (
                srv_a.clone(),
                false,
                vec![Selection::Agent(sid(2)), Selection::Agent(sid(3))],
            ),
        ];
        assert_eq!(
            numbered_visible_line(&hosts_collapsed, 1),
            Some(Hosted::new(srv_a, Selection::Agent(sid(2))))
        );
    }
}
