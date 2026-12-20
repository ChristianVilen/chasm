//! The ⌘K palette: every harness's past sessions, searched as you type.
//!
//! Each keystroke asks chasmd ([`FetchReq::SearchHistory`]); only the
//! latest request's answer is shown. A row names the session's title, its
//! harness, where it ran (the project and branch of the worktree that
//! holds it, else its path), when it was last active and the message that
//! matched. Choosing one ends the palette; the shell continues the session
//! ([`Continue`]).

use std::rc::Rc;

use chasm_editor::{Editor, EditorEvent};
use chasm_protocol::{FetchBody, FetchError, FetchId, FetchReq, Harness, HistoryHit, WorktreeRef};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, MouseButton,
    ScrollHandle, SharedString, Subscription, Task, Window, div, prelude::*, px,
};

use crate::chooser::{self, Confirm, Dismiss, Next, Previous, key_hint, query_style};
use crate::harness;
use crate::history_hit;
use crate::icons::Icon;
use crate::sidebar::{self, SidebarModel};
use crate::style::Typed as _;
use crate::style::{self, Pressable as _};
use crate::sync::{Fetched, SyncHub};

/// Hits asked for per search.
const LIMIT: u32 = 50;
/// The height the list keeps while loading before it has shown results,
/// about five rows.
const LOADING_HEIGHT: f32 = 230.;
/// The panel's width when the window has room, in rems.
const PANEL_WIDTH: f32 = 820.;
/// Below this panel width, a row's second line leaves the harness's name
/// off so the path has the room, in rems.
const NARROW_BELOW: f32 = 600.;
/// How often an open palette asks again while the index is being built.
const REFRESH: std::time::Duration = std::time::Duration::from_secs(2);

/// How a chosen session continues.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Continue {
    /// Chasm runs it: show that session.
    Show(chasm_model::SessionId),
    /// An archived chasm session ran it: restore that session, which shows
    /// its conversation, then show it.
    Restore(chasm_model::SessionId),
    /// A new chasm session resuming `harness`'s session `native_id` in
    /// `cwd`, which shows the conversation so far.
    Session {
        harness: Harness,
        native_id: String,
        cwd: String,
    },
}

/// The listed worktree holding `path`: the deepest whose directory is it
/// or contains it; a folder project's folder holds only itself.
pub fn worktree_holding(model: &SidebarModel, path: &str) -> Option<(WorktreeRef, String, String)> {
    model
        .projects
        .iter()
        .flat_map(|p| p.worktrees.iter().map(move |w| (p, w)))
        .filter(|(_, w)| {
            path == w.path
                || !w.folder
                    && path
                        .strip_prefix(w.path.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
        })
        .max_by_key(|(_, w)| w.path.len())
        .map(|(p, w)| {
            (
                WorktreeRef {
                    project: p.id.clone(),
                    path: w.path.clone(),
                },
                p.name.clone(),
                w.label.clone(),
            )
        })
}

/// How `hit` continues.
pub fn continuation(hit: &HistoryHit) -> Result<Continue, String> {
    if let Some(session) = hit.session {
        return Ok(Continue::Show(session));
    }
    if let Some(session) = hit.archived {
        return Ok(Continue::Restore(session));
    }
    let cwd = hit.cwd.clone().ok_or_else(|| {
        format!(
            "{} didn't record where this session ran.",
            harness::short_name(hit.harness)
        )
    })?;
    Ok(Continue::Session {
        harness: hit.harness,
        native_id: hit.native_id.clone(),
        cwd,
    })
}

/// Where a hit ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ran {
    /// In a listed worktree: `project › branch`, with the directory inside
    /// it when it isn't its root.
    Worktree(String),
    /// Outside every listed worktree: its path, with the home as `~`.
    Path(String),
}

/// Where `cwd` is, if known.
pub fn ran(model: &SidebarModel, cwd: Option<&str>) -> Option<Ran> {
    let cwd = cwd?;
    Some(match worktree_holding(model, cwd) {
        Some((worktree, project, branch)) => Ran::Worktree(
            match cwd
                .strip_prefix(worktree.path.as_str())
                .filter(|r| !r.is_empty())
            {
                Some(rest) => format!("{project} › {branch} · {}", rest.trim_start_matches('/')),
                None => format!("{project} › {branch}"),
            },
        ),
        None => Ran::Path(crate::paths::tilde(cwd)),
    })
}

/// Where a hit ran, in full: [`Ran`] as one string, empty when unknown.
pub fn place(model: &SidebarModel, cwd: Option<&str>) -> String {
    match ran(model, cwd) {
        Some(Ran::Worktree(text) | Ran::Path(text)) => text,
        None => String::new(),
    }
}

/// What Enter does with `hit`, as the palette's footer says it: the
/// precedence of [`continuation`], after one whose directory is `gone`,
/// which opens for reading.
fn enter_verb(hit: &HistoryHit, gone: bool) -> &'static str {
    if gone {
        "open conversation"
    } else if hit.session.is_some() {
        "switch to it"
    } else if hit.archived.is_some() {
        "restore"
    } else {
        "continue"
    }
}

/// The results to keep beside the transcript when a session can't start.
pub struct SearchResults {
    pub query: String,
    pub hits: Vec<HistoryHit>,
    pub everywhere: bool,
    pub selected: HistoryHit,
}

pub fn missing_directory(hit: &HistoryHit) -> bool {
    hit.session.is_none()
        && hit.archived.is_none()
        && hit
            .cwd
            .as_deref()
            .is_some_and(|cwd| !std::path::Path::new(cwd).is_dir())
}

/// A search hit tagged with its owning host for cross-host search results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostedSearchHit {
    pub host: crate::hosts::HostId,
    pub host_name: String,
    pub hit: HistoryHit,
}

/// Returns the host badge label for a search result row when multiple hosts
/// are registered or the result belongs to a remote server.
pub fn host_badge_label(
    host: &crate::hosts::HostId,
    host_name: &str,
    multi_host: bool,
) -> Option<String> {
    if multi_host || !host.is_local() {
        Some(host_name.to_owned())
    } else {
        None
    }
}

/// Merges search hits from multiple hosts in descending recency order with a
/// deterministic `(host, native_id)` tie-breaker.
pub fn merge_hosted_hits(mut hits: Vec<HostedSearchHit>) -> Vec<HostedSearchHit> {
    hits.sort_by(|a, b| {
        b.hit
            .last_ms
            .cmp(&a.hit.last_ms)
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.hit.native_id.cmp(&b.hit.native_id))
    });
    hits
}

pub enum SearchEvent {
    Chose(Box<HistoryHit>, Option<&'static str>),
    ChoseHosted(Box<HostedSearchHit>, Option<&'static str>),
    Dismissed(Option<&'static str>),
}

/// Sends a fetch and returns its ID.
type FetchFn = Box<dyn Fn(FetchReq, &mut Context<SearchPalette>) -> FetchId>;

/// One extra registered host queried alongside the active host during
/// multi-host search.
#[derive(Clone)]
pub struct SearchSource {
    pub host: crate::hosts::HostId,
    pub host_name: String,
    pub hub: Entity<SyncHub>,
}

pub struct SearchPalette {
    fetch: FetchFn,
    /// Owning host of the primary search source.
    host: crate::hosts::HostId,
    /// Display label for the owning host when multiple hosts exist.
    host_label: Option<String>,
    /// Additional registered hosts queried in parallel in multi-host mode.
    extra_sources: Vec<SearchSource>,
    /// Query generation counter so out-of-order cross-host replies are dropped.
    generation: u64,
    /// Cached hits keyed by source host for the current generation.
    hosted_hits: std::collections::BTreeMap<crate::hosts::HostId, Vec<HostedSearchHit>>,
    /// Merged ordered list of hits for the current generation (multi-host only).
    merged_hosts: Vec<(crate::hosts::HostId, String)>,
    /// Where each hit ran, worked out from the sidebar's rows of every
    /// profile when it opened.
    model: Rc<SidebarModel>,
    /// The profile whose sessions it searches; `None` without profiles.
    profile: Option<String>,
    /// It searches every profile's sessions.
    everywhere: bool,
    query: Entity<Editor>,
    /// The search whose answer shows next.
    req: Option<FetchId>,
    hits: Vec<HistoryHit>,
    /// Which of `hits` ran in a directory that is gone
    /// ([`missing_directory`]), looked up as their answer came.
    gone: Vec<bool>,
    /// `hits` answer the query as it is, not an earlier one.
    current: bool,
    /// Enter pressed before the query's answer came, with the key that
    /// chose: the first hit of that answer is chosen when it does.
    pending: Option<&'static str>,
    /// Asks again while the index is still being built.
    refresh: Option<Task<()>>,
    /// The index is still reading the history.
    indexing: bool,
    /// Why the last search failed.
    error: Option<String>,
    /// A search has been answered.
    answered: bool,
    selected: usize,
    scroll: ScrollHandle,
    /// The height the list had when it last showed results, which it keeps
    /// while the next answer is awaited.
    settled: Option<gpui::Pixels>,
    focus: FocusHandle,
    now_ms: i64,
    _edits: Subscription,
}

impl EventEmitter<SearchEvent> for SearchPalette {}

impl Focusable for SearchPalette {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SearchPalette {
    pub fn new_with_sources(
        hub: Entity<SyncHub>,
        model: Rc<SidebarModel>,
        profile: Option<String>,
        extra_sources: Vec<SearchSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| chasm_ui::theme::editor("", |_| query_style(), cx));
        let edits = cx.subscribe(&query, |this, _, event, cx| {
            if matches!(event, EditorEvent::Edited) {
                this.search(cx);
            }
        });
        window.focus(&query.read(cx).focus_handle(cx), cx);
        let host = hub.read(cx).host().clone();
        let host_label = crate::hosts::HostRegistry::try_global(cx).and_then(|reg| {
            let reg = reg.read(cx);
            host_badge_label(
                &host,
                reg.host_display_name(&host),
                reg.is_multi_host() || !extra_sources.is_empty(),
            )
        });
        let mut this = Self {
            fetch: Box::new(move |what, cx| {
                let me = cx.weak_entity();
                hub.update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched))
            }),
            host,
            host_label,
            extra_sources,
            generation: 0,
            hosted_hits: std::collections::BTreeMap::new(),
            merged_hosts: Vec::new(),
            model,
            profile,
            everywhere: false,
            query,
            req: None,
            hits: Vec::new(),
            gone: Vec::new(),
            current: false,
            pending: None,
            refresh: None,
            indexing: false,
            error: None,
            answered: false,
            selected: 0,
            scroll: ScrollHandle::new(),
            settled: None,
            focus: cx.focus_handle(),
            now_ms: sidebar::now_ms(),
            _edits: edits,
        };
        // Opens on the latest sessions (single fan-out including extra_sources).
        this.search(cx);
        this
    }

    /// What the empty query says it searches.
    fn placeholder(&self) -> SharedString {
        let shown = (self.profile.as_deref())
            .filter(|_| !self.everywhere)
            .and_then(|p| self.model.profile(p));
        match shown {
            Some(p) => format!("Search {}'s past sessions", p.label).into(),
            None => "Search every agent's past sessions".into(),
        }
    }

    /// Keeps the hit as drawn even if a newer answer has since arrived,
    /// filtered strictly to the owning host when handing results to a
    /// single-host History view.
    pub fn results(&self, selected: &HistoryHit, cx: &App) -> SearchResults {
        let hits = if self.merged_hosts.is_empty() {
            self.hits.clone()
        } else {
            self.hits
                .iter()
                .zip(&self.merged_hosts)
                .filter(|(_, (host, _))| host == &self.host)
                .map(|(hit, _)| hit.clone())
                .collect()
        };
        SearchResults {
            query: self.query.read(cx).text().to_owned(),
            hits,
            everywhere: self.everywhere,
            selected: selected.clone(),
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.ask(cx);
        self.current = false;
        self.pending = None;
        self.refresh = None;
    }

    /// Asks for the query's hits; while `current`, the answer refreshes
    /// those shown, keeping the selected hit.
    fn ask(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let query_gen = self.generation;
        let query = self.query.read(cx).text().to_owned();
        self.hosted_hits.clear();
        self.req = Some((self.fetch)(
            FetchReq::SearchHistory {
                profile: self.profile.clone().filter(|_| !self.everywhere),
                query: query.clone(),
                limit: LIMIT,
            },
            cx,
        ));
        for source in &self.extra_sources {
            if !source.hub.read(cx).state().connected() {
                continue;
            }
            let req = FetchReq::SearchHistory {
                profile: None,
                query: query.clone(),
                limit: LIMIT,
            };
            let host = source.host.clone();
            let host_name = source.host_name.clone();
            let me = cx.weak_entity();
            source.hub.update(cx, |hub, _| {
                hub.fetch_then(req, me, move |this, _, body, cx| {
                    this.fetched_extra(query_gen, host, host_name, body, cx);
                });
            });
        }
    }

    fn fetched_extra(
        &mut self,
        query_gen: u64,
        host: crate::hosts::HostId,
        host_name: String,
        body: Result<FetchBody, FetchError>,
        cx: &mut Context<Self>,
    ) {
        if query_gen != self.generation {
            return;
        }
        if let Ok(FetchBody::SearchHistory { hits, .. }) = body {
            let kept = self.selected_identity();
            self.hosted_hits.insert(
                host.clone(),
                hits.into_iter()
                    .map(|hit| HostedSearchHit {
                        host: host.clone(),
                        host_name: host_name.clone(),
                        hit,
                    })
                    .collect(),
            );
            self.rebuild_merged();
            self.restore_selected(kept);
            self.answered = true;
            self.current = true;
            cx.notify();
        }
    }

    fn selected_identity(&self) -> Option<(crate::hosts::HostId, Harness, String)> {
        let hit = self.hits.get(self.selected)?;
        let host = self
            .merged_hosts
            .get(self.selected)
            .map(|(h, _)| h.clone())
            .unwrap_or_else(|| self.host.clone());
        Some((host, hit.harness, hit.native_id.clone()))
    }

    fn restore_selected(&mut self, kept: Option<(crate::hosts::HostId, Harness, String)>) {
        if let Some((host, harness, native_id)) = kept
            && let Some(pos) = self.hits.iter().enumerate().position(|(i, h)| {
                let row_host = self
                    .merged_hosts
                    .get(i)
                    .map(|(rh, _)| rh)
                    .unwrap_or(&self.host);
                row_host == &host && h.harness == harness && h.native_id == native_id
            })
        {
            self.selected = pos;
        } else if self.hits.is_empty() {
            self.selected = 0;
        } else {
            self.selected = self.selected.min(self.hits.len() - 1);
        }
    }

    fn rebuild_merged(&mut self) {
        if self.extra_sources.is_empty() {
            self.merged_hosts.clear();
            return;
        }
        let all: Vec<HostedSearchHit> = self.hosted_hits.values().flatten().cloned().collect();
        let merged = merge_hosted_hits(all);
        self.merged_hosts = merged
            .iter()
            .map(|h| (h.host.clone(), h.host_name.clone()))
            .collect();
        // Never check remote paths against the viewer's local filesystem.
        self.gone = merged
            .iter()
            .map(|h| h.host.is_local() && missing_directory(&h.hit))
            .collect();
        self.hits = merged.into_iter().map(|h| h.hit).collect();
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        if Some(fetched.req) != self.req {
            return;
        }
        let kept = match self.current {
            true => self
                .hits
                .get(self.selected)
                .map(|h| (h.harness, h.native_id.clone())),
            false => None,
        };
        match &fetched.body {
            Ok(FetchBody::SearchHistory { hits, indexing }) => {
                if self.extra_sources.is_empty() {
                    self.hits = hits.clone();
                    self.gone = hits.iter().map(missing_directory).collect();
                    self.merged_hosts.clear();
                } else {
                    let host_name = self.host_label.clone().unwrap_or_default();
                    self.hosted_hits.insert(
                        self.host.clone(),
                        hits.iter()
                            .cloned()
                            .map(|hit| HostedSearchHit {
                                host: self.host.clone(),
                                host_name: host_name.clone(),
                                hit,
                            })
                            .collect(),
                    );
                    self.rebuild_merged();
                }
                self.indexing = *indexing;
                self.error = None;
            }
            // A later search is on its way.
            Err(FetchError::Superseded {}) => return,
            Ok(other) => self.error = Some(format!("unexpected answer {other:?}")),
            Err(FetchError::NotFound {}) => self.error = Some("chasmd can't search".into()),
            Err(FetchError::Unsupported {}) => {
                self.error = Some("chasmd doesn't support searching".into())
            }
            Err(FetchError::InvalidInput { message }) | Err(FetchError::Internal { message }) => {
                self.error = Some(message.clone())
            }
        }
        if self.error.is_some() {
            self.hits.clear();
            self.gone.clear();
        }
        self.current = true;
        self.answered = true;
        self.now_ms = sidebar::now_ms();
        let at = kept.and_then(|(harness, id)| {
            (self.hits.iter()).position(|h| h.harness == harness && h.native_id == id)
        });
        self.selected = at.unwrap_or(0);
        self.scroll.scroll_to_item(self.selected);
        if let Some(key) = self.pending.take() {
            self.choose(0, Some(key), cx);
        }
        // What the index has read since shows without another key.
        if self.indexing && self.error.is_none() {
            self.refresh = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REFRESH).await;
                let _ = this.update(cx, |this, cx| this.ask(cx));
            }));
        }
        cx.notify();
    }

    /// Chooses the selected hit, or the first of the query's answer once
    /// it comes: never one an earlier query found.
    fn confirm(&mut self, key: &'static str, cx: &mut Context<Self>) {
        match self.current {
            true => self.choose(self.selected, Some(key), cx),
            false => self.pending = Some(key),
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.hits.len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + by).rem_euclid(n as isize) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn choose(&mut self, at: usize, key: Option<&'static str>, cx: &mut Context<Self>) {
        if let Some(hit) = self.hits.get(at) {
            if let Some((host, host_name)) = self.merged_hosts.get(at) {
                cx.emit(SearchEvent::ChoseHosted(
                    Box::new(HostedSearchHit {
                        host: host.clone(),
                        host_name: host_name.clone(),
                        hit: hit.clone(),
                    }),
                    key,
                ));
            } else if let Some(host_name) = &self.host_label {
                cx.emit(SearchEvent::ChoseHosted(
                    Box::new(HostedSearchHit {
                        host: self.host.clone(),
                        host_name: host_name.clone(),
                        hit: hit.clone(),
                    }),
                    key,
                ));
            } else {
                cx.emit(SearchEvent::Chose(Box::new(hit.clone()), key));
            }
        }
    }

    /// A row; `narrow` leaves the harness's name off its second line, which
    /// the mark and the snippet's speaker already say.
    fn row(
        &self,
        at: usize,
        hit: &HistoryHit,
        narrow: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let selected = at == self.selected;
        let place = ran(&self.model, hit.cwd.as_deref());
        let gone = self.gone.get(at) == Some(&true);
        let row_host = self.merged_hosts.get(at).cloned().or_else(|| {
            self.host_label
                .clone()
                .map(|name| (self.host.clone(), name))
        });
        div()
            .id(("search-row", at))
            // Previous hits stay painted while the next query is in flight.
            .when(self.current && !self.indexing && selected, |d| {
                d.children(crate::dev_control::maybe_target(|| {
                    format!("search-selected-{}", self.query.read(cx).text())
                }))
            })
            .flex_none()
            .px(style::r(12.))
            .py(style::r(7.))
            .flex()
            .items_start()
            .gap(style::r(10.))
            .rounded(style::radius::R7)
            .cursor_pointer()
            .when(selected, |d| d.bg(style::sel()))
            .when(!selected, |d| d.tinted_with(style::hover(), style::sel()))
            // The hit as drawn, whatever answer has come since.
            .on_mouse_down(MouseButton::Left, {
                let hit = Box::new(hit.clone());
                let row_host = row_host.clone();
                cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    if let Some((host, host_name)) = &row_host {
                        cx.emit(SearchEvent::ChoseHosted(
                            Box::new(HostedSearchHit {
                                host: host.clone(),
                                host_name: host_name.clone(),
                                hit: (*hit).clone(),
                            }),
                            None,
                        ));
                    } else {
                        cx.emit(SearchEvent::Chose(hit.clone(), None));
                    }
                })
            })
            .child(
                div()
                    .flex_none()
                    .pt(style::r(2.))
                    .w(style::r(16.))
                    .flex()
                    .justify_center()
                    .child(crate::harness::mark(
                        hit.harness,
                        style::icon::I13,
                        style::faint(),
                        1.,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(style::r(2.))
                    .child(history_hit::title(hit, cx))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(style::r(6.))
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .when(!narrow, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_color(style::muted())
                                        .child(harness::short_name(hit.harness)),
                                )
                            })
                            .when_some(place, |d, place| {
                                d.when(!narrow, |d| d.child("·"))
                                    .child(history_hit::place_line(&place, gone, cx))
                            })
                            .when(hit.session.is_some(), |d| {
                                d.child("·").child(history_hit::open_in_chasm())
                            })
                            .when_some(row_host, |d, (host, label)| {
                                d.child("·").child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if host.is_local() {
                                            style::muted()
                                        } else {
                                            style::accent()
                                        })
                                        .child(SharedString::from(label)),
                                )
                            })
                            .when_some(
                                crate::switcher::mark(
                                    &self.model,
                                    self.profile.as_deref(),
                                    hit.profile.as_deref(),
                                ),
                                |d, mark| d.child("·").child(mark),
                            ),
                    )
                    .children(history_hit::snippet(hit)),
            )
            .child(history_hit::age_column(
                hit,
                sidebar::ago(hit.last_ms, self.now_ms),
            ))
    }
}

/// When a session was last active, as the recent sessions are grouped:
/// in the last day, week or month, or before.
pub fn period(last_ms: i64, now_ms: i64) -> &'static str {
    const DAY: i64 = 86_400_000;
    match now_ms - last_ms {
        ago if ago < DAY => "Today",
        ago if ago < 7 * DAY => "This week",
        ago if ago < 30 * DAY => "This month",
        _ => "Older",
    }
}

/// A heading over the palette's list, or over a group of its rows.
fn section(text: &str) -> gpui::Div {
    div()
        .flex_none()
        .px(style::r(10.))
        .pt(style::r(8.))
        .pb(style::r(4.))
        .ty(style::ty::CAPTION)
        .font_weight(FontWeight::MEDIUM)
        .text_color(style::muted())
        .child(SharedString::from(text.to_owned()))
}

impl Render for SearchPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let typed = !self.query.read(cx).text().trim().is_empty();
        let query_ready = crate::dev_control::targets_enabled()
            && self.query.read(cx).focus_handle(cx).is_focused(window);
        // Untyped, the recent sessions are grouped by when they were
        // active. A row and its group's heading are one item, so the list
        // scrolls to a row by its place.
        let grouped = !typed && !self.indexing;
        // The panel is as wide as the window allows, as `modal_shell`
        // sizes it.
        let panel_w = style::r(PANEL_WIDTH)
            .to_pixels(window.rem_size())
            .min(window.viewport_size().width - px(48.));
        let narrow = panel_w < style::r(NARROW_BELOW).to_pixels(window.rem_size());
        let rows: Vec<_> = (self.hits.iter().enumerate())
            .map(|(at, hit)| {
                let here = period(hit.last_ms, self.now_ms);
                let first = at
                    .checked_sub(1)
                    .is_none_or(|p| period(self.hits[p].last_ms, self.now_ms) != here);
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .when(grouped && first, |d| d.child(section(here)))
                    .child(self.row(at, hit, narrow, cx))
            })
            .collect();
        if self.answered && self.error.is_none() && !rows.is_empty() {
            // As the last frame laid it out.
            let height = self.scroll.bounds().size.height;
            if height > px(0.) {
                self.settled = Some(height);
            }
        }
        let loading = !self.answered && self.error.is_none();
        let status = match (&self.error, self.answered, rows.is_empty()) {
            (Some(e), ..) => Some(format!("Search failed: {e}")),
            (None, false, _) => None,
            (None, true, true) if self.indexing => {
                Some("Reading the history for the first time…".to_owned())
            }
            (None, true, true) if typed => Some("No session matches.".to_owned()),
            (None, true, true) => Some("No past sessions found.".to_owned()),
            _ => None,
        };
        let heading = match (typed, self.indexing) {
            (_, true) => {
                Some("Still reading the history; older sessions may be missing".to_owned())
            }
            (true, false) => {
                let n = self.hits.len();
                let noun = if n == 1 { "session" } else { "sessions" };
                Some(format!("{n} {noun} · best matches first"))
            }
            // The groups head the list.
            (false, false) if !rows.is_empty() => None,
            (false, false) => Some("Recent sessions".to_owned()),
        };
        let gone = self.gone.get(self.selected) == Some(&true);
        let verb = (self.hits.get(self.selected)).map_or("continue", |hit| enter_verb(hit, gone));
        let max_h = window.viewport_size().height * 0.6;
        let placeholder = self.placeholder();
        self.query
            .update(cx, |e, _| e.sync_placeholder(placeholder));
        let query_field = div()
            .relative()
            .child(self.query.clone())
            .when(query_ready, |d| {
                d.children(crate::dev_control::maybe_target(|| "search-query"))
            })
            .into_any_element();
        let trailing = self.profile.is_some().then(|| {
            let this = cx.entity().downgrade();
            crate::switcher::all_profiles_toggle(
                "search-all-profiles",
                self.everywhere,
                move |window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        let query = this.query.read(cx).focus_handle(cx);
                        window.focus(&query, cx);
                        this.everywhere = !this.everywhere;
                        this.search(cx);
                        cx.notify();
                    });
                },
            )
            .into_any_element()
        });
        crate::sheet::modal_shell(
            crate::sheet::ModalShell {
                backdrop_id: "search-backdrop".into(),
                panel_id: "search".into(),
                key_context: chooser::KEY_CONTEXT,
                focus: &self.focus,
                width: style::r(PANEL_WIDTH),
                align: crate::sheet::ModalAlign::Top(0.11),
                clip: true,
                stop_panel_click: true,
            },
            window,
            |panel| {
                panel
                    .child(crate::sheet::picker_header(
                        Icon::Search,
                        query_field,
                        trailing,
                    ))
                    .child(
                        div()
                            .flex_none()
                            .px(style::r(6.))
                            .border_t_1()
                            .border_color(style::border())
                            .children(heading.as_deref().map(section)),
                    )
                    .child(
                        div()
                            .id("search-list")
                            .track_scroll(&self.scroll)
                            .max_h(max_h)
                            // Loading doesn't collapse the panel to one line.
                            .when(loading, |d| {
                                d.min_h(self.settled.unwrap_or(px(LOADING_HEIGHT)).min(max_h))
                            })
                            .overflow_y_scroll()
                            .px(style::r(6.))
                            .pb(style::r(6.))
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .children(status.map(|s| {
                                div()
                                    .px(style::r(14.))
                                    .py(style::r(18.))
                                    .ty(style::ty::LABEL)
                                    .text_color(style::faint())
                                    .child(SharedString::from(s))
                            }))
                            .when(loading, |d| {
                                d.child(chasm_ui::fade::after_loading_delay(
                                    "search-loading",
                                    div()
                                        .px(style::r(14.))
                                        .py(style::r(18.))
                                        .ty(style::ty::LABEL)
                                        .child(crate::chat::ui::shimmer("Searching…")),
                                ))
                            })
                            .children(rows)
                            .child(chasm_ui::scroll_edges::scroll_edges(
                                "search-edges",
                                &self.scroll,
                            )),
                    )
                    .child(
                        crate::sheet::picker_footer()
                            .child(key_hint(&["↑", "↓"], "choose"))
                            .child(key_hint(&["↵"], verb))
                            .when(gone && !narrow, |d| {
                                d.child(div().min_w_0().truncate().child("Its folder is gone"))
                            })
                            .child(div().flex_1())
                            .child(key_hint(&["esc"], "close")),
                    )
                    .into_any_element()
            },
        )
        .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
        .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm("enter", cx)))
        .on_action(
            cx.listener(|_, _: &Dismiss, _, cx| cx.emit(SearchEvent::Dismissed(Some("escape")))),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| cx.emit(SearchEvent::Dismissed(None))),
        )
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn recent_sessions_group_by_day_week_and_month() {
        const DAY: i64 = 86_400_000;
        let now = 100 * DAY;
        let ago = |ms: i64| super::period(now - ms, now);
        assert_eq!(ago(0), "Today");
        assert_eq!(ago(DAY - 1), "Today");
        assert_eq!(ago(DAY), "This week");
        assert_eq!(ago(7 * DAY - 1), "This week");
        assert_eq!(ago(7 * DAY), "This month");
        assert_eq!(ago(30 * DAY), "Older");
    }

    use chasm_protocol::{HistorySnippet, ProjectId, ProjectRow, Row as IndexRow, WorktreeRow};

    use super::*;

    fn model() -> SidebarModel {
        let worktree = |path: &str, branch: &str, main: bool| {
            IndexRow::Worktree(WorktreeRow {
                project: ProjectId("p".into()),
                path: path.into(),
                branch: Some(branch.into()),
                head: None,
                main,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                pr: None,
                issue: None,
            })
        };
        let rows = [
            IndexRow::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                profile: None,
                id: ProjectId("p".into()),
                name: "acme".into(),
                renamed: None,
                root: "/code/acme".into(),
                common_git_dir: Some("/code/acme/.git".into()),
                kind: Default::default(),
                last_harness: None,
                icon: None,
                images: Vec::new(),
                github: None,
            }),
            worktree("/code/acme", "main", true),
            worktree("/code/acme/.worktrees/login", "feat-login", false),
        ];
        SidebarModel::build_placed(&rows)
    }

    fn hit(cwd: Option<&str>, harness: Harness) -> HistoryHit {
        HistoryHit {
            profile: None,
            counts: None,
            harness,
            native_id: "n".into(),
            title: "t".into(),
            title_matches: Vec::new(),
            missing: Vec::new(),
            cwd: cwd.map(Into::into),
            last_ms: 0,
            snippet: Some(HistorySnippet {
                user: true,
                text: "x".into(),
                matches: Vec::new(),
                message: None,
                find: Vec::new(),
            }),
            session: None,
            path: String::new(),
            resume_command: String::new(),
            no_fork: None,
            archived: None,
        }
    }

    #[test]
    fn the_deepest_listed_worktree_holds_a_directory() {
        let m = model();
        let holder = |p: &str| worktree_holding(&m, p).map(|(w, _, b)| (w.path, b));
        assert_eq!(
            holder("/code/acme"),
            Some(("/code/acme".into(), "main".into()))
        );
        assert_eq!(
            holder("/code/acme/.worktrees/login/src"),
            Some(("/code/acme/.worktrees/login".into(), "feat-login".into()))
        );
        assert_eq!(holder("/code/acmex"), None);
        assert_eq!(place(&m, Some("/code/acme/src")), "acme › main · src");
        assert_eq!(
            place(&m, Some("/code/acme/.worktrees/login")),
            "acme › feat-login"
        );
        assert_eq!(place(&m, Some("/elsewhere")), "/elsewhere");
        assert_eq!(place(&m, None), "");
    }

    #[test]
    fn search_place_uses_custom_project_display_name() {
        let mut rows = vec![
            IndexRow::Project(ProjectRow {
                former: Vec::new(),
                worktrees_unread: false,
                muted: false,
                env_hint_hidden: false,
                images_unread: false,
                profile: None,
                id: ProjectId("p".into()),
                name: "master".into(),
                renamed: Some("billing".into()),
                root: "/code/billing/master".into(),
                common_git_dir: Some("/code/billing/master/.git".into()),
                kind: Default::default(),
                last_harness: None,
                icon: None,
                images: Vec::new(),
                github: None,
            }),
            IndexRow::Worktree(WorktreeRow {
                project: ProjectId("p".into()),
                path: "/code/billing/master".into(),
                branch: Some("master".into()),
                head: None,
                main: true,
                base: None,
                locked: false,
                prunable: false,
                diff: None,
                uncommitted: None,
                commits: 0,
                committed_ms: None,
                created_ms: None,
                pr: None,
                issue: None,
            }),
        ];
        let m = SidebarModel::build(&rows);
        assert_eq!(
            place(&m, Some("/code/billing/master/src")),
            "billing › master · src"
        );
        rows.clear();
    }

    #[test]
    fn a_hit_continues_in_its_chasm_session_or_a_new_one() {
        let mut shown = hit(Some("/code/acme"), Harness::Pi);
        let session: chasm_model::SessionId = "01JEB6R2A1B2C3D4E5F6G7H8J9".parse().unwrap();
        shown.session = Some(session);
        assert_eq!(continuation(&shown), Ok(Continue::Show(session)));
        // An archived session of Chasm's restores, whatever else the hit says.
        for harness in [Harness::Pi, Harness::Claude, Harness::Codex, Harness::Agy] {
            let mut archived = hit(None, harness);
            archived.archived = Some(session);
            assert_eq!(continuation(&archived), Ok(Continue::Restore(session)));
        }
        // One shown wins over an archived one.
        shown.archived = Some(session);
        assert_eq!(continuation(&shown), Ok(Continue::Show(session)));

        // Any harness's past session resumes in a new chasm session of its
        // own, in the directory it ran in, even one outside every worktree.
        for harness in [Harness::Pi, Harness::Claude, Harness::Codex, Harness::Agy] {
            assert_eq!(
                continuation(&hit(Some("/tmp/x"), harness)),
                Ok(Continue::Session {
                    harness,
                    native_id: "n".into(),
                    cwd: "/tmp/x".into(),
                })
            );
        }
        assert_eq!(
            continuation(&hit(None, Harness::Pi)),
            Err("Pi didn't record where this session ran.".to_owned())
        );
    }

    #[test]
    fn host_badges_only_show_in_multi_host_or_remote_mode_and_merge_orders_deterministically() {
        use crate::hosts::{HostId, ServerId};
        assert_eq!(host_badge_label(&HostId::Local, "This Mac", false), None);
        assert_eq!(
            host_badge_label(&HostId::Local, "This Mac", true).as_deref(),
            Some("This Mac")
        );
        let remote = HostId::Remote(ServerId::parse("srv-1").unwrap());
        assert_eq!(
            host_badge_label(&remote, "build", false).as_deref(),
            Some("build")
        );

        let mut h_local = hit(Some("/code/a"), Harness::Claude);
        h_local.last_ms = 200;
        h_local.native_id = "same".into();
        let mut h_remote_same = hit(Some("/code/a"), Harness::Claude);
        h_remote_same.last_ms = 200;
        h_remote_same.native_id = "same".into();
        let mut h_remote_newer = hit(Some("/code/b"), Harness::Claude);
        h_remote_newer.last_ms = 300;
        h_remote_newer.native_id = "newer".into();

        let merged = merge_hosted_hits(vec![
            HostedSearchHit {
                host: remote.clone(),
                host_name: "build".into(),
                hit: h_remote_same,
            },
            HostedSearchHit {
                host: HostId::Local,
                host_name: "This Mac".into(),
                hit: h_local,
            },
            HostedSearchHit {
                host: remote.clone(),
                host_name: "build".into(),
                hit: h_remote_newer,
            },
        ]);
        assert_eq!(merged[0].hit.native_id, "newer");
        assert_eq!(merged[1].host, HostId::Local);
        assert_eq!(merged[2].host, remote);
    }
}
