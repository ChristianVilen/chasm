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
    HostAbove, HostAction, HostHeaderState, HostHealth, OnHostAction, WhileAwaySummary,
    card_action, host_card, host_header, while_away_banner,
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
    rest: sidebar::Rest,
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

/// Descriptor for one host section consumed by [`flatten_section_keys`] so
/// production rendering and unit tests share one flattening implementation.
pub(super) struct FlattenedSection<'a> {
    pub host: &'a HostId,
    pub collapsed: bool,
    pub while_away: Option<&'a WhileAwaySummary>,
    pub launches: &'a [chasm_protocol::LaunchRequestId],
    pub item_keys: &'a [ItemKey],
}

/// Flattens host sections into `(key, section_ix, item_ix)` omitting body rows
/// of collapsed hosts.
pub(super) fn flatten_section_keys(
    sections: &[FlattenedSection<'_>],
) -> Vec<(MultiRowKey, usize, Option<usize>)> {
    let mut out = Vec::new();
    for (section_ix, section) in sections.iter().enumerate() {
        out.push((MultiRowKey::Header(section.host.clone()), section_ix, None));
        if section.collapsed {
            continue;
        }
        if let Some(summary) = section.while_away {
            out.push((
                MultiRowKey::WhileAway(summary.server_id.clone()),
                section_ix,
                None,
            ));
        }
        for &req_id in section.launches {
            out.push((MultiRowKey::Launch(req_id), section_ix, None));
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

/// Per-host portion of [`MultiSidebarStamp`] avoiding an O(agents) attention
/// recount before rendering.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct HostStamp {
    pub host: HostId,
    pub shell_id: EntityId,
    pub name: String,
    pub health: HostHealth,
    pub collapsed: bool,
    pub can_act: bool,
    pub is_first: bool,
    pub pending_launches: usize,
    pub while_away: Option<WhileAwaySummary>,
    pub inputs: SidebarInputs,
}

/// What the multi-host sidebar last observed so unchanged frames reuse its
/// cached drawing.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct MultiSidebarStamp {
    pub active_host: HostId,
    pub collapsed: BTreeSet<HostId>,
    pub width: f32,
    pub launch_rev: u64,
    pub recovery_rev: u64,
    pub per_host: Vec<HostStamp>,
}

/// Cached listing and entity subscriptions for one host, invalidated whenever
/// either the owning `Shell` or `HoverPeek` entity is replaced under the same
/// `HostId`.
struct SectionCache {
    shell_id: EntityId,
    peek_id: EntityId,
    listed: Listed,
    _subs: [Subscription; 2],
}

pub(super) struct MultiSidebar {
    root: WeakEntity<Root>,
    scope: EntityId,
    color_revision: crate::style::ColorRevision,
    list: ListState,
    sections: BTreeMap<HostId, SectionCache>,
    keys: Vec<MultiRowKey>,
    pending_scroll_to_host: Option<HostId>,
    stamp: Option<MultiSidebarStamp>,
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
            _observe: observe,
        }
    }

    /// Ensures the cached section and entity subscriptions for `host_id` match
    /// the current `(shell_id, peek_id)` pair. Recreates both when a host is
    /// replaced even if the new shell starts with the same `ListKey`.
    fn sync_section_cache(
        &mut self,
        host_id: &HostId,
        shell_entity: &Entity<Shell>,
        peek_entity: &Entity<crate::sidebar::peek::HoverPeek>,
        key: ListKey,
        cx: &mut Context<Self>,
    ) {
        let shell_id = shell_entity.entity_id();
        let peek_id = peek_entity.entity_id();
        let valid = self.sections.get(host_id).is_some_and(|existing| {
            existing.shell_id == shell_id
                && existing.peek_id == peek_id
                && existing.listed.key == key
        });
        if valid {
            return;
        }
        let listed = build_listed(key, shell_entity.read(cx), cx);
        let subs = match self.sections.get(host_id) {
            Some(existing) if existing.shell_id == shell_id && existing.peek_id == peek_id => {
                // Entity identities unchanged; reuse existing subscriptions.
                self.sections.get_mut(host_id).expect("checked").listed = listed;
                return;
            }
            _ => [
                cx.observe(shell_entity, |_, _, cx| cx.notify()),
                cx.observe(peek_entity, |_, _, cx| cx.notify()),
            ],
        };
        self.sections.insert(
            host_id.clone(),
            SectionCache {
                shell_id,
                peek_id,
                listed,
                _subs: subs,
            },
        );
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
        root_entity: &Entity<Root>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (
        Vec<HostSectionContext>,
        Vec<MultiRow>,
        Vec<MultiRowKey>,
        Summary,
        crate::sidebar::model::Archived,
        bool,
        SidebarSort,
    ) {
        let (host_ids, active_host, targets): (
            Vec<HostId>,
            HostId,
            Vec<(
                HostId,
                Entity<Shell>,
                Entity<crate::sidebar::peek::HoverPeek>,
                ListKey,
            )>,
        ) = {
            let root = root_entity.read(cx);
            let reg = HostRegistry::global(cx).read(cx);
            let host_ids = reg.host_ids();
            let active_host = root.active_host().clone();
            let targets = host_ids
                .iter()
                .filter_map(|host_id| {
                    let shell_entity = root.shell_for(host_id)?.clone();
                    let (peek_entity, key) = {
                        let sh = shell_entity.read(cx);
                        (sh.peek.clone(), sh.list_key(cx))
                    };
                    Some((host_id.clone(), shell_entity, peek_entity, key))
                })
                .collect();
            (host_ids, active_host, targets)
        };

        let alive: BTreeSet<HostId> = targets.iter().map(|(h, _, _, _)| h.clone()).collect();
        for (host_id, shell_entity, peek_entity, key) in &targets {
            shell_entity.update(cx, |s, cx| {
                let model = s.ghost().map_or(&s.model, |g| &g.model).clone();
                s.project_icons.refresh(&model, s.sidebar_rev, window, cx);
            });
            self.sync_section_cache(host_id, shell_entity, peek_entity, key.clone(), cx);
        }
        self.sections.retain(|h, _| alive.contains(h));

        let root = root_entity.read(cx);
        let reg = HostRegistry::global(cx).read(cx);
        let mut contexts = Vec::with_capacity(host_ids.len());
        let mut headers = Vec::with_capacity(host_ids.len());
        let mut while_aways: Vec<Option<WhileAwaySummary>> = Vec::with_capacity(host_ids.len());
        let mut launch_lists: Vec<Vec<crate::remote_launch::TrackedLaunch>> =
            Vec::with_capacity(host_ids.len());
        let mut launch_id_lists: Vec<Vec<chasm_protocol::LaunchRequestId>> =
            Vec::with_capacity(host_ids.len());
        let mut section_hosts = Vec::with_capacity(host_ids.len());
        let mut section_collapsed = Vec::with_capacity(host_ids.len());
        let mut section_item_keys: Vec<&[ItemKey]> = Vec::with_capacity(host_ids.len());
        let mut section_items: Vec<&[Item]> = Vec::with_capacity(host_ids.len());
        let mut section_ctx_ix: Vec<Option<usize>> = Vec::with_capacity(host_ids.len());
        let mut total_attention = Summary::default();
        let mut combined_archived = crate::sidebar::model::Archived::default();
        let mut active_focused = false;
        let mut active_sort = SidebarSort::Manual;
        let mut shortcut_offset = 0usize;

        for host_id in &host_ids {
            let Some(shell_entity) = root.shell_for(host_id) else {
                continue;
            };
            let Some(cache) = self.sections.get(host_id) else {
                continue;
            };
            let shell = shell_entity.read(cx);
            let listed = &cache.listed;
            let focus: &FocusModel = listed.listing.borrow_dependent();
            total_attention.needs_you += focus.attention.needs_you;
            total_attention.unread += focus.attention.unread;
            let is_active = *host_id == active_host;
            // The button's menu lists every machine's.
            if is_active && !focus.archived.is_empty() || combined_archived.is_empty() {
                combined_archived = focus.archived.clone();
            }
            if is_active {
                active_focused = focus.focused;
                active_sort = shell.sidebar_order().sort;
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
            let health = match entry {
                Some(entry) if !host_id.is_local() => health.with_update(entry.remote_update()),
                _ => health,
            };
            let host_name = reg.host_display_name(host_id).to_owned();
            let pending_launches = entry
                .and_then(|e| e.record())
                .map_or(0, |r| r.pending_launches.len());
            let collapsed = root.is_host_collapsed(host_id);
            headers.push(HostHeaderState {
                host: host_id.clone(),
                name: host_name.clone(),
                health: health.clone(),
                collapsed,
                needs_you: focus.attention.needs_you,
                can_act: shell.hub.read(cx).state().can_act(),
                above: match section_collapsed.last() {
                    None => HostAbove::Nothing,
                    Some(true) => HostAbove::Bar,
                    Some(false) => HostAbove::Rows,
                },
                pending_launches,
            });
            section_hosts.push(host_id.clone());
            section_collapsed.push(collapsed);

            if collapsed {
                while_aways.push(None);
                launch_lists.push(Vec::new());
                launch_id_lists.push(Vec::new());
                section_item_keys.push(&[]);
                section_items.push(&[]);
                section_ctx_ix.push(None);
                continue;
            }
            let while_away = match host_id {
                HostId::Remote(server_id) => root.while_away_for(server_id).cloned(),
                HostId::Local => None,
            };
            let launches: Vec<crate::remote_launch::TrackedLaunch> = match host_id {
                HostId::Remote(server_id) => {
                    crate::remote_launch::RemoteLaunchCoordinator::try_global(cx)
                        .map(|coord| {
                            coord
                                .read(cx)
                                .launches_for(server_id)
                                .into_iter()
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default()
                }
                HostId::Local => Vec::new(),
            };
            let launch_ids: Vec<chasm_protocol::LaunchRequestId> =
                launches.iter().map(|l| l.request_id).collect();
            while_aways.push(while_away);
            launch_lists.push(launches);
            launch_id_lists.push(launch_ids);

            let inputs = shell.sidebar_inputs(cx);
            let peek = shell.peek.read(cx);
            let peek_hooks = peek::Hooks {
                peek: shell.peek.downgrade(),
                shown: peek.shown().map(|(session, preview)| peek::Shown {
                    session,
                    preview: preview.clone(),
                    branch: peek::branch(focus, session),
                    memory: inputs.peek_memory.clone(),
                    sender: shell.prompt_sender(preview, cx),
                }),
                worktree: shell.worktree_hover.downgrade(),
                carded: {
                    let shell = shell_entity.downgrade();
                    Rc::new(move |worktree, cx| {
                        (shell.upgrade()).is_some_and(|s| s.read(cx).worktree_carded(worktree, cx))
                    })
                },
                worker_carded: {
                    let shell = shell_entity.downgrade();
                    Rc::new(move |session, cx| {
                        (shell.upgrade()).is_some_and(|s| s.read(cx).worker_carded(session, cx))
                    })
                },
            };
            let ctx_ix = contexts.len();
            let (section_offset, next_offset) =
                advance_shortcut_offset(shortcut_offset, false, focus.shown().count());
            shortcut_offset = next_offset;
            contexts.push(HostSectionContext {
                host: host_id.clone(),
                name: host_name,
                listing: listed.listing.clone(),
                rest: shell.sidebar_rest(cx),
                inputs,
                health,
                last_synced_ms,
                peek_hooks,
                is_active,
                shortcut_offset: section_offset.unwrap_or(0),
            });
            section_ctx_ix.push(Some(ctx_ix));
            section_item_keys.push(&listed.keys);
            section_items.push(&listed.items);
        }

        let flat_inputs: Vec<FlattenedSection<'_>> = (0..section_hosts.len())
            .map(|i| FlattenedSection {
                host: &section_hosts[i],
                collapsed: section_collapsed[i],
                while_away: while_aways[i].as_ref(),
                launches: &launch_id_lists[i],
                item_keys: section_item_keys[i],
            })
            .collect();
        let flat = flatten_section_keys(&flat_inputs);
        let mut new_keys = Vec::with_capacity(flat.len());
        let mut rows = Vec::with_capacity(flat.len());
        for (key, sec_ix, item_ix) in flat {
            match &key {
                MultiRowKey::Header(_) => rows.push(MultiRow::Header(headers[sec_ix].clone())),
                MultiRowKey::WhileAway(_) => {
                    if let Some(summary) = &while_aways[sec_ix] {
                        rows.push(MultiRow::WhileAway {
                            host: section_hosts[sec_ix].clone(),
                            summary: summary.clone(),
                        });
                    }
                }
                MultiRowKey::Launch(req_id) => {
                    if let Some(launch) = launch_lists[sec_ix]
                        .iter()
                        .find(|l| l.request_id == *req_id)
                    {
                        rows.push(MultiRow::Launch(Box::new(launch.clone())));
                    }
                }
                MultiRowKey::Item(_, _) => {
                    if let (Some(ctx_ix), Some(item_ix)) = (section_ctx_ix[sec_ix], item_ix) {
                        rows.push(MultiRow::Item {
                            section_ix: ctx_ix,
                            item: section_items[sec_ix][item_ix],
                        });
                    }
                }
            }
            new_keys.push(key);
        }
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(root_entity) = self.root.upgrade() else {
            return div().into_any_element();
        };
        let (contexts, rows, new_keys, attention, archived, focused, sort) =
            self.rebuild_sections(&root_entity, window, cx);
        let (top_info, active_shell) = {
            let root = root_entity.read(cx);
            let active_shell = root.active_shell().clone();
            let shell = active_shell.read(cx);
            let inputs = shell.sidebar_inputs(cx);
            let top_info = (
                inputs.controls,
                shell.drag.clone(),
                inputs.can_act,
                inputs.profile,
                inputs.actions.undo.clone(),
                inputs.width,
                shell.sidebar_rest(cx),
            );
            (top_info, active_shell)
        };
        let width = top_info.5;
        let undo_el = Shell::undo_toast(&active_shell.downgrade(), top_info.4.as_ref(), cx);
        self.sync_list(new_keys, cx);
        if top_info.6.fades() || contexts.iter().any(|ctx| ctx.rest.fades()) {
            window.request_animation_frame();
        }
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
        // A host's bar reaches both sides of the sidebar; the other rows are
        // inset as in the list of a single host.
        let inset = |row: gpui::AnyElement| {
            div()
                .w_full()
                .flex()
                .flex_col()
                .px(style::r(8.))
                .child(row)
                .into_any_element()
        };
        let list_el = sidebar::list_style(list(self.list.clone(), move |ix, window, cx| {
            let Some(row) = rows.get(ix) else {
                return div().into_any_element();
            };
            match row {
                MultiRow::Header(state) => {
                    host_header(state, width, on_host_action.clone(), window, cx).into_any_element()
                }
                MultiRow::WhileAway { host, summary } => inset(
                    while_away_banner(host, summary, on_host_action.clone()).into_any_element(),
                ),
                MultiRow::Launch(launch) => {
                    let status = launch.phase.label(&launch.host_name);
                    let detail = launch
                        .phase
                        .detail()
                        .or(launch.label.as_deref())
                        .or(launch.branch.as_deref())
                        .map(str::to_owned);
                    let color = launch.phase.tone();
                    let request_id = launch.request_id;
                    let mut actions = Vec::new();
                    if matches!(
                        launch.phase,
                        crate::remote_launch::RemoteLaunchPhase::Uncertain { .. }
                    ) {
                        let on_act = on_host_action.clone();
                        let server_id = launch.server_id.clone();
                        actions.push(
                            card_action(
                                format!("launch-check-{}", request_id.0).into(),
                                "Reconnect and check",
                                true,
                            )
                            .children(crate::dev_control::maybe_target(
                                || "remote-launch-reconnect-check",
                            ))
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
                            .into_any_element(),
                        );
                    }
                    if let Some(session) = launch.phase.session() {
                        let on_act = on_host_action.clone();
                        let host = HostId::Remote(launch.server_id.clone());
                        actions.push(
                            card_action(
                                format!("launch-open-{}", request_id.0).into(),
                                "Open",
                                true,
                            )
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
                            .into_any_element(),
                        );
                    }
                    if launch.phase.is_in_flight() {
                        let on_act = on_host_action.clone();
                        let server_id = launch.server_id.clone();
                        actions.push(
                            card_action(
                                format!("launch-cancel-{}", request_id.0).into(),
                                "Cancel",
                                false,
                            )
                            .children(crate::dev_control::maybe_target(|| "remote-launch-cancel"))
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
                            .into_any_element(),
                        );
                    }
                    if launch.phase.is_terminal() {
                        let on_act = on_host_action.clone();
                        actions.push(
                            card_action(
                                format!("launch-dismiss-{}", request_id.0).into(),
                                "Dismiss",
                                false,
                            )
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                on_act(HostAction::DismissLaunch(request_id), window, cx);
                            })
                            .into_any_element(),
                        );
                    }
                    let card = host_card()
                        .children(crate::dev_control::maybe_target(|| "remote-launch-status"))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(style::r(7.))
                                .child(
                                    div()
                                        .flex_none()
                                        .size(style::r(6.))
                                        .rounded_full()
                                        .bg(color),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .ty(style::ty::LABEL)
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(style::text())
                                        .child(gpui::SharedString::from(status)),
                                ),
                        )
                        .children(detail.map(|d| {
                            div()
                                .pl(style::r(13.))
                                .ty(style::ty::CAPTION)
                                .text_color(style::muted())
                                .child(gpui::SharedString::from(d))
                        }))
                        .when(!actions.is_empty(), |d| {
                            d.child(
                                div()
                                    .pl(style::r(9.))
                                    .pt(style::r(2.))
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(style::r(4.))
                                    .children(actions),
                            )
                        });
                    inset(card.into_any_element())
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
                        in_host_section: true,
                        loaded: inputs.loaded,
                        selected: ctx.is_active.then_some(inputs.selected).flatten(),
                        chosen: if ctx.is_active { &inputs.chosen } else { &[] },
                        chosen_worktrees: if ctx.is_active {
                            &inputs.chosen_worktrees
                        } else {
                            &[]
                        },
                        worktree: ctx.is_active.then_some(inputs.worktree.as_ref()).flatten(),
                        can_act: inputs.can_act && !offline,
                        lists_current: inputs.lists_current && !offline,
                        mark: &mark,
                        menu_ctx: &menu_ctx,
                        peek: &ctx.peek_hooks,
                        width: inputs.width,
                        idle_stop,
                        chips: &inputs.chips,
                        ports: &inputs.ports,
                        server: inputs.server.as_ref(),
                        strays: &inputs.strays,
                        open_key: inputs.open_key.as_deref(),
                        reveal: None,
                        drop: inputs.drop.as_ref(),
                        worktree_drop: inputs.worktree_drop.as_ref(),
                        tab_drop: inputs.tab_drop.as_ref(),
                        ops: &inputs.ops,
                        landed: &inputs.landed,
                        still: inputs.still,
                        by_activity: inputs.order.sort == SidebarSort::Activity,
                        icons: inputs.icons.as_ref(),
                        hide_chevrons: inputs.hide_chevrons,
                        renaming: inputs.renaming.as_ref(),
                        github_open: ctx
                            .is_active
                            .then_some(inputs.github_open.as_ref())
                            .flatten(),
                        shortcut_offset: ctx.shortcut_offset,
                        swap: None,
                        tone: match inputs.ghost {
                            true => sidebar::Tone::STALE,
                            false => sidebar::Tone::LIVE,
                        },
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
                    let row = sidebar::item(focus, *item, &props, on_row_event, now_ms, window);
                    // Dimmed while they are the last run's.
                    inset(ctx.rest.of_rows().wrap(div().w_full().child(row)))
                }
            }
        }))
        .px_0()
        .pt_0();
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
            drag: &top_info.1,
            can_act: top_info.2,
            profile: top_info.3.as_ref(),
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
            top_info.6,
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
    let launch_rev = crate::remote_launch::RemoteLaunchCoordinator::try_global(cx)
        .map_or(0, |c| c.read(cx).revision());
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
        let health = match entry {
            Some(entry) if !host_id.is_local() => health.with_update(entry.remote_update()),
            _ => health,
        };
        let pending_launches = entry
            .and_then(|e| e.record())
            .map_or(0, |r| r.pending_launches.len());
        let while_away = match host_id {
            HostId::Remote(id) => root.while_away_for(id).cloned(),
            HostId::Local => None,
        };
        per_host.push(HostStamp {
            host: host_id.clone(),
            shell_id: shell_entity.entity_id(),
            name: reg.host_display_name(host_id).to_owned(),
            health,
            collapsed: root.is_host_collapsed(host_id),
            can_act: shell.hub.read(cx).state().can_act(),
            is_first: ix == 0,
            pending_launches,
            while_away,
            inputs: shell.sidebar_inputs(cx),
        });
    }
    MultiSidebarStamp {
        active_host: root.active_host().clone(),
        collapsed: root.collapsed_hosts().clone(),
        width: root.active_shell().read(cx).sidebar_width,
        launch_rev,
        recovery_rev: root.recovery_rev(),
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

    #[gpui::test]
    fn a_line_parts_hosts_but_those_folded_in_a_row(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let registry = cx.update(HostRegistry::init_offline);
        registry.update(cx, |r, cx| {
            let id = ServerId::parse("srv").unwrap();
            let record =
                crate::hosts::ServerRecord::new(id, "build-box", "dev@build", "store", "stable");
            r.attach_remote_offline(record, cx).unwrap();
        });
        let paths = chasm_core::channel::ChannelPaths::new(
            chasm_core::channel::Channel::parse("test").unwrap(),
            dir.path(),
            u32::MAX,
        );
        let (root, cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
        cx.run_until_parked();
        let width = root.read_with(cx, |r, cx| r.active_shell().read(cx).sidebar_width);
        let mac = cx.debug_bounds("host-header-local").unwrap();
        let server = cx.debug_bounds("host-header-remote:srv").unwrap();
        for bar in [mac, server] {
            assert_eq!(bar.left(), px(0.));
            // Inside the sidebar's border.
            assert_eq!(bar.right(), px(width - 1.));
        }
        assert!(cx.debug_bounds("host-line-local").is_none());

        // With the first folded, then both, then the second alone.
        let (first, second) = ("host-header-local", "host-header-remote:srv");
        for (clicked, line) in [(first, true), (second, false), (first, true)] {
            let at = cx.debug_bounds(clicked).unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
            let mac = cx.debug_bounds("host-header-local").unwrap();
            let server = cx.debug_bounds("host-header-remote:srv").unwrap();
            let parted = cx.debug_bounds("host-line-remote:srv");
            assert_eq!(parted.is_some(), line);
            match parted {
                Some(line) => {
                    assert!(mac.bottom() < line.top() && line.bottom() < server.top());
                }
                None => assert_eq!(server.top(), mac.bottom()),
            }
        }
    }

    #[gpui::test]
    fn a_chat_s_spinners_turn_beside_the_sidebar_of_several_hosts(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let registry = cx.update(|cx| {
            chasm_editor::init(cx);
            crate::chat::composer::init(cx);
            let registry = HostRegistry::init_offline(cx);
            crate::actions::Actions::init(cx);
            registry
        });
        registry.update(cx, |r, cx| {
            let id = ServerId::parse("srv").unwrap();
            let record =
                crate::hosts::ServerRecord::new(id, "build-box", "dev@build", "store", "stable");
            r.attach_remote_offline(record, cx).unwrap();
        });
        let paths = chasm_core::channel::ChannelPaths::new(
            chasm_core::channel::Channel::parse("test").unwrap(),
            dir.path(),
            u32::MAX,
        );
        let (root, cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
        let shell = root.read_with(cx, |r, _| r.active_shell().clone());
        shell.update(cx, |shell, cx| {
            shell.loose = Some(Selection::Agent(sid(1)));
            cx.notify();
        });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            let (sidebar, spinners) = root.multi_sidebar.as_ref().unwrap();
            let drawn = spinners.read(cx).scopes();
            let shell = root.active_shell();
            let chats = shell.read(cx).visible_chats();
            assert_eq!(chats.len(), 1);
            for scope in [sidebar.read(cx).scope(), shell.entity_id(), chats[0]] {
                assert!(drawn.contains(&scope));
            }
        });
    }

    #[test]
    fn collapsing_a_host_omits_its_body_and_launch_rows() {
        let srv = remote("srv-build");
        let proj = ProjectId("same-proj".into());
        let local_items = [ItemKey::Heading(proj.clone())];
        let remote_items = [ItemKey::Heading(proj)];
        let while_away = WhileAwaySummary {
            server_id: ServerId::parse("srv-build").unwrap(),
            headline: "2 workers merged".into(),
            partial_history: false,
            links: Vec::new(),
            seen_activity_seqs: Vec::new(),
            seen_request_causes: Vec::new(),
        };
        let launch_id = chasm_protocol::LaunchRequestId(chasm_client::new_action_id());
        let sections = [
            FlattenedSection {
                host: &HostId::Local,
                collapsed: false,
                while_away: None,
                launches: &[],
                item_keys: &local_items,
            },
            FlattenedSection {
                host: &srv,
                collapsed: true,
                while_away: Some(&while_away),
                launches: &[launch_id],
                item_keys: &remote_items,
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
    }

    #[test]
    fn identical_project_keys_stay_distinct_across_hosts() {
        let srv = remote("srv-build");
        let proj = ProjectId("same-proj".into());
        let items = [ItemKey::Heading(proj)];
        let sections = [
            FlattenedSection {
                host: &HostId::Local,
                collapsed: false,
                while_away: None,
                launches: &[],
                item_keys: &items,
            },
            FlattenedSection {
                host: &srv,
                collapsed: false,
                while_away: None,
                launches: &[],
                item_keys: &items,
            },
        ];
        let keys: Vec<MultiRowKey> = flatten_section_keys(&sections)
            .into_iter()
            .map(|(k, _, _)| k)
            .collect();
        assert_eq!(keys.len(), 4);
        assert_ne!(keys[1], keys[3]);
    }

    #[gpui::test]
    fn replacing_host_under_same_id_and_revision_rebuilds_cache_and_subs(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let srv_id = ServerId::parse("srv-swap").unwrap();
        let remote_host = HostId::Remote(srv_id.clone());
        let reg = cx.update(HostRegistry::init_offline);
        let rec = crate::hosts::ServerRecord::new(
            srv_id.clone(),
            "build",
            "dev@build",
            "store-old",
            "stable",
        );
        reg.update(cx, |r, cx| {
            r.attach_remote_offline(rec, cx).unwrap();
        });
        let paths = chasm_core::channel::ChannelPaths::new(
            chasm_core::channel::Channel::parse("test").unwrap(),
            dir.path(),
            u32::MAX,
        );
        let (root, cx) = cx.add_window_view(|window, cx| Root::new(paths, window, cx));
        let ms = cx.update(|_, cx| cx.new(|cx| MultiSidebar::new(&root, cx)));

        // Capture old shell/peek entity IDs and list key, then populate cache.
        let (old_shell, old_peek, key) = root.read_with(cx, |r, cx| {
            let sh = r.shell_for(&remote_host).unwrap().clone();
            let pk = sh.read(cx).peek.clone();
            let k = sh.read(cx).list_key(cx);
            (sh, pk, k)
        });
        let old_shell_id = old_shell.entity_id();
        let old_peek_id = old_peek.entity_id();
        ms.update(cx, |ms, cx| {
            ms.sync_section_cache(&remote_host, &old_shell, &old_peek, key.clone(), cx);
            assert_eq!(
                ms.sections.get(&remote_host).unwrap().shell_id,
                old_shell_id
            );
            assert_eq!(ms.sections.get(&remote_host).unwrap().peek_id, old_peek_id);
        });

        // Re-pair host under the exact same HostId and initial revision.
        reg.update(cx, |r, cx| {
            r.re_pair_remote_force(&srv_id, "store-new".into(), None, cx)
                .unwrap();
        });
        cx.run_until_parked();
        let (new_shell, new_peek) = root.read_with(cx, |r, cx| {
            let sh = r.shell_for(&remote_host).unwrap().clone();
            let pk = sh.read(cx).peek.clone();
            (sh, pk)
        });
        assert_ne!(new_shell.entity_id(), old_shell_id);
        assert_ne!(new_peek.entity_id(), old_peek_id);

        // Syncing must replace the cached section & subscriptions even when
        // passed the exact same ListKey as the old shell.
        ms.update(cx, |ms, cx| {
            ms.sync_section_cache(&remote_host, &new_shell, &new_peek, key, cx);
            let cached = ms.sections.get(&remote_host).unwrap();
            assert_eq!(cached.shell_id, new_shell.entity_id());
            assert_eq!(cached.peek_id, new_peek.entity_id());
        });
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
