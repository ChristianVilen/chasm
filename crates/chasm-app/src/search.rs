//! The ⌘K palette: every harness's past sessions, searched as you type.
//!
//! Each keystroke asks chasmd ([`FetchReq::SearchHistory`]); only the
//! latest request's answer is shown. A row names the session's title, its
//! harness, where it ran (the project and branch of the worktree that
//! holds it, else its path), when it was last active and the message that
//! matched. Choosing one ends the palette; the shell continues the session
//! ([`Continue`]).

use std::collections::BTreeMap;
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
use crate::hosts::{HostId, Hosted};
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

/// Canonical host-qualified search result row. `directory_missing` is
/// computed once when a local host response arrives and is always `false` for
/// remote hits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRow {
    pub target: Hosted<HistoryHit>,
    pub host_name: SharedString,
    pub directory_missing: bool,
}

impl SearchRow {
    fn from_hit(
        host: HostId,
        host_name: SharedString,
        hit: HistoryHit,
        check_missing: impl Fn(&HistoryHit) -> bool,
    ) -> Self {
        let directory_missing = host.is_local() && check_missing(&hit);
        Self {
            target: Hosted::new(host, hit),
            host_name,
            directory_missing,
        }
    }

    fn identity(&self) -> (HostId, Harness, String) {
        (
            self.target.host.clone(),
            self.target.value.harness,
            self.target.value.native_id.clone(),
        )
    }
}

/// Per-source state collected for one search query generation.
#[derive(Clone, Debug, Default)]
struct SourceState {
    host_name: SharedString,
    rows: Vec<SearchRow>,
    indexing: bool,
    error: Option<String>,
    answered: bool,
}

/// Pure accumulator applying one host's response to `sources`, returning
/// `false` if `query_gen != current_gen` or the error is `Superseded`.
fn apply_source_response(
    current_gen: u64,
    query_gen: u64,
    host: &HostId,
    default_host_name: &str,
    response: Result<FetchBody, FetchError>,
    sources: &mut BTreeMap<HostId, SourceState>,
    check_missing: impl Fn(&HistoryHit) -> bool,
) -> bool {
    if query_gen != current_gen {
        return false;
    }
    if matches!(response, Err(FetchError::Superseded {})) {
        return false;
    }
    let state = sources.entry(host.clone()).or_insert_with(|| SourceState {
        host_name: SharedString::from(default_host_name.to_owned()),
        ..SourceState::default()
    });
    if state.host_name.is_empty() && !default_host_name.is_empty() {
        state.host_name = SharedString::from(default_host_name.to_owned());
    }
    match response {
        Ok(FetchBody::SearchHistory { hits, indexing }) => {
            let host_name = state.host_name.clone();
            state.rows = hits
                .into_iter()
                .map(|hit| {
                    SearchRow::from_hit(host.clone(), host_name.clone(), hit, &check_missing)
                })
                .collect();
            state.indexing = indexing;
            state.error = None;
        }
        Ok(other) => {
            state.rows.clear();
            state.indexing = false;
            state.error = Some(format!("unexpected answer {other:?}"));
        }
        Err(FetchError::NotFound {}) => {
            state.rows.clear();
            state.indexing = false;
            state.error = Some("chasmd can't search".into());
        }
        Err(FetchError::Unsupported {}) => {
            state.rows.clear();
            state.indexing = false;
            state.error = Some("chasmd doesn't support searching".into());
        }
        Err(FetchError::InvalidInput { message }) | Err(FetchError::Internal { message }) => {
            state.rows.clear();
            state.indexing = false;
            state.error = Some(message);
        }
        Err(FetchError::Superseded {}) => unreachable!("handled above"),
    }
    state.answered = true;
    true
}

/// Merges canonical [`SearchRow`]s from all sources in descending recency
/// order with a deterministic `(host, native_id)` tie-breaker without touching
/// the filesystem.
fn merge_search_rows(sources: &BTreeMap<HostId, SourceState>) -> Vec<SearchRow> {
    let mut rows: Vec<SearchRow> = sources
        .values()
        .flat_map(|s| s.rows.iter().cloned())
        .collect();
    rows.sort_by(|a, b| {
        b.target
            .value
            .last_ms
            .cmp(&a.target.value.last_ms)
            .then_with(|| a.target.host.cmp(&b.target.host))
            .then_with(|| a.target.value.native_id.cmp(&b.target.value.native_id))
    });
    rows
}

/// Summarizes merged error/indexing/answered state without letting one failed
/// host erase valid rows returned by another host.
fn summarize_sources(
    primary: &HostId,
    sources: &BTreeMap<HostId, SourceState>,
    rows: &[SearchRow],
) -> (bool, bool, Option<String>) {
    let indexing = sources.values().any(|s| s.indexing);
    let answered = sources.values().any(|s| s.answered);
    let error = if rows.is_empty() {
        sources
            .get(primary)
            .and_then(|s| s.error.clone())
            .or_else(|| sources.values().find_map(|s| s.error.clone()))
    } else {
        None
    };
    (indexing, answered, error)
}

/// A search hit tagged with its owning host for cross-host search results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostedSearchHit {
    pub host: HostId,
    pub host_name: String,
    pub hit: HistoryHit,
}

/// Returns the host badge label for a search result row when multiple hosts
/// are registered or the result belongs to a remote server.
pub fn host_badge_label(host: &HostId, host_name: &str, multi_host: bool) -> Option<String> {
    if multi_host || !host.is_local() {
        Some(host_name.to_owned())
    } else {
        None
    }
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
    pub host: HostId,
    pub host_name: String,
    pub hub: Entity<SyncHub>,
}

pub struct SearchPalette {
    fetch: FetchFn,
    /// Owning host of the primary search source.
    host: HostId,
    /// Display label for the owning host when multiple hosts exist.
    host_label: Option<String>,
    /// Additional registered hosts queried in parallel in multi-host mode.
    extra_sources: Vec<SearchSource>,
    /// Query generation counter so out-of-order cross-host replies are dropped.
    generation: u64,
    /// Per-source state for the current query generation.
    sources: BTreeMap<HostId, SourceState>,
    /// Canonical merged, host-qualified rows for the current generation.
    rows: Vec<SearchRow>,
    /// Where each hit ran, worked out from the sidebar's rows of every
    /// profile when it opened.
    model: Rc<SidebarModel>,
    /// The profile whose sessions it searches; `None` without profiles.
    profile: Option<String>,
    /// It searches every profile's sessions.
    everywhere: bool,
    query: Entity<Editor>,
    /// The primary search whose answer shows next.
    req: Option<FetchId>,
    /// `rows` answer the query as it is, not an earlier one.
    current: bool,
    /// Enter pressed before the query's answer came, with the key that
    /// chose: the first hit of that answer is chosen when it does.
    pending: Option<&'static str>,
    /// Asks again while the index is still being built.
    refresh: Option<Task<()>>,
    /// Any source's index is still reading the history.
    indexing: bool,
    /// Error shown when no host returned valid rows.
    error: Option<String>,
    /// At least one source has answered.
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
            sources: BTreeMap::new(),
            rows: Vec::new(),
            model,
            profile,
            everywhere: false,
            query,
            req: None,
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
        let hits = self
            .rows
            .iter()
            .filter(|row| row.target.host == self.host)
            .map(|row| row.target.value.clone())
            .collect();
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

    fn host_name_for(&self, host: &HostId) -> SharedString {
        if host == &self.host {
            return SharedString::from(self.host_label.clone().unwrap_or_default());
        }
        self.extra_sources
            .iter()
            .find(|s| &s.host == host)
            .map(|s| SharedString::from(s.host_name.clone()))
            .unwrap_or_default()
    }

    /// Asks for the query's hits; while `current`, the answer refreshes
    /// those shown, keeping the selected hit.
    fn ask(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let query_gen = self.generation;
        let query = self.query.read(cx).text().to_owned();
        self.sources.clear();
        self.sources.insert(
            self.host.clone(),
            SourceState {
                host_name: self.host_name_for(&self.host),
                ..SourceState::default()
            },
        );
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
            self.sources.insert(
                source.host.clone(),
                SourceState {
                    host_name: SharedString::from(source.host_name.clone()),
                    ..SourceState::default()
                },
            );
            let req = FetchReq::SearchHistory {
                profile: None,
                query: query.clone(),
                limit: LIMIT,
            };
            let host = source.host.clone();
            let me = cx.weak_entity();
            source.hub.update(cx, |hub, _| {
                hub.fetch_then(req, me, move |this, _, body, cx| {
                    this.apply_response(query_gen, host, body, cx);
                });
            });
        }
    }

    fn selected_identity(&self) -> Option<(HostId, Harness, String)> {
        self.rows.get(self.selected).map(SearchRow::identity)
    }

    fn restore_selected(&mut self, kept: Option<(HostId, Harness, String)>) {
        if let Some((host, harness, native_id)) = kept
            && let Some(pos) = self.rows.iter().position(|row| {
                row.target.host == host
                    && row.target.value.harness == harness
                    && row.target.value.native_id == native_id
            })
        {
            self.selected = pos;
        } else if self.rows.is_empty() {
            self.selected = 0;
        } else {
            self.selected = self.selected.min(self.rows.len() - 1);
        }
    }

    fn apply_response(
        &mut self,
        query_gen: u64,
        host: HostId,
        response: Result<FetchBody, FetchError>,
        cx: &mut Context<Self>,
    ) {
        let kept = self.current.then(|| self.selected_identity()).flatten();
        let default_name = self.host_name_for(&host).to_string();
        if !apply_source_response(
            self.generation,
            query_gen,
            &host,
            &default_name,
            response,
            &mut self.sources,
            missing_directory,
        ) {
            return;
        }
        self.rows = if self.extra_sources.is_empty() {
            self.sources
                .get(&self.host)
                .map(|s| s.rows.clone())
                .unwrap_or_default()
        } else {
            merge_search_rows(&self.sources)
        };
        let (indexing, answered, error) = summarize_sources(&self.host, &self.sources, &self.rows);
        self.indexing = indexing;
        self.answered = answered;
        self.error = error;
        self.current = true;
        self.now_ms = sidebar::now_ms();
        self.restore_selected(kept);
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

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        if Some(fetched.req) != self.req {
            return;
        }
        let query_gen = self.generation;
        let host = self.host.clone();
        self.apply_response(query_gen, host, fetched.body.clone(), cx);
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
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + by).rem_euclid(n as isize) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn emit_choice(&self, row: &SearchRow, key: Option<&'static str>, cx: &mut Context<Self>) {
        let show_host = !self.extra_sources.is_empty()
            || self.host_label.is_some()
            || !row.target.host.is_local();
        if show_host {
            cx.emit(SearchEvent::ChoseHosted(
                Box::new(HostedSearchHit {
                    host: row.target.host.clone(),
                    host_name: row.host_name.to_string(),
                    hit: row.target.value.clone(),
                }),
                key,
            ));
        } else {
            cx.emit(SearchEvent::Chose(Box::new(row.target.value.clone()), key));
        }
    }

    fn choose(&mut self, at: usize, key: Option<&'static str>, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(at) {
            self.emit_choice(row, key, cx);
        }
    }

    /// A row; `narrow` leaves the harness's name off its second line, which
    /// the mark and the snippet's speaker already say.
    fn row(
        &self,
        at: usize,
        row: &SearchRow,
        narrow: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let hit = &row.target.value;
        let selected = at == self.selected;
        let place = ran(&self.model, hit.cwd.as_deref());
        let gone = row.directory_missing;
        let badge = (!self.extra_sources.is_empty()
            || self.host_label.is_some()
            || !row.target.host.is_local())
        .then(|| (row.target.host.clone(), row.host_name.clone()));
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
                let chosen = row.clone();
                let show_host = badge.is_some();
                cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    if show_host {
                        cx.emit(SearchEvent::ChoseHosted(
                            Box::new(HostedSearchHit {
                                host: chosen.target.host.clone(),
                                host_name: chosen.host_name.to_string(),
                                hit: chosen.target.value.clone(),
                            }),
                            None,
                        ));
                    } else {
                        cx.emit(SearchEvent::Chose(
                            Box::new(chosen.target.value.clone()),
                            None,
                        ));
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
                    .child(history_hit::title(hit, &row.target.host, cx))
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
                            .when_some(badge, |d, (host, label)| {
                                d.child("·").child(
                                    div()
                                        .flex_none()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if host.is_local() {
                                            style::muted()
                                        } else {
                                            style::accent()
                                        })
                                        .child(label),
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
        let rows: Vec<_> = (self.rows.iter().enumerate())
            .map(|(at, row)| {
                let here = period(row.target.value.last_ms, self.now_ms);
                let first = at
                    .checked_sub(1)
                    .is_none_or(|p| period(self.rows[p].target.value.last_ms, self.now_ms) != here);
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .when(grouped && first, |d| d.child(section(here)))
                    .child(self.row(at, row, narrow, cx))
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
                let n = self.rows.len();
                let noun = if n == 1 { "session" } else { "sessions" };
                Some(format!("{n} {noun} · best matches first"))
            }
            // The groups head the list.
            (false, false) if !rows.is_empty() => None,
            (false, false) => Some("Recent sessions".to_owned()),
        };
        let gone = self
            .rows
            .get(self.selected)
            .is_some_and(|r| r.directory_missing);
        let verb = self
            .rows
            .get(self.selected)
            .map_or("continue", |row| enter_verb(&row.target.value, gone));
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
                in_place: false,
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

        let mut sources = BTreeMap::new();
        assert!(apply_source_response(
            1,
            1,
            &remote,
            "build",
            Ok(FetchBody::SearchHistory {
                hits: vec![h_remote_same, h_remote_newer],
                indexing: false,
            }),
            &mut sources,
            |_| true,
        ));
        assert!(apply_source_response(
            1,
            1,
            &HostId::Local,
            "This Mac",
            Ok(FetchBody::SearchHistory {
                hits: vec![h_local],
                indexing: false,
            }),
            &mut sources,
            |_| false,
        ));
        let merged = merge_search_rows(&sources);
        assert_eq!(merged[0].target.value.native_id, "newer");
        assert!(
            !merged[0].directory_missing,
            "remote hits never stat local fs"
        );
        assert_eq!(merged[1].target.host, HostId::Local);
        assert_eq!(merged[2].target.host, remote);
    }

    #[test]
    fn search_response_order_permutations_keep_host_selection_and_error_isolation() {
        use crate::hosts::ServerId;
        use std::cell::Cell;

        let remote = HostId::Remote(ServerId::parse("srv-build").unwrap());
        let local = HostId::Local;
        let mut h_local = hit(Some("/local/only"), Harness::Claude);
        h_local.native_id = "dup-id".into();
        h_local.last_ms = 200;
        let mut h_remote = hit(Some("/remote/only"), Harness::Claude);
        h_remote.native_id = "dup-id".into();
        h_remote.last_ms = 200;

        // Duplicate native IDs across hosts keep exact (HostId, Harness, native_id)
        // regardless of arrival order, and missing_directory runs only once for
        // local hits (never for remote hits or on merge).
        for local_first in [true, false] {
            let calls = Cell::new(0usize);
            let mut sources = BTreeMap::new();
            let check = |_: &HistoryHit| {
                calls.set(calls.get() + 1);
                true
            };
            let order = if local_first {
                vec![
                    (local.clone(), "This Mac", h_local.clone()),
                    (remote.clone(), "build", h_remote.clone()),
                ]
            } else {
                vec![
                    (remote.clone(), "build", h_remote.clone()),
                    (local.clone(), "This Mac", h_local.clone()),
                ]
            };
            let mut kept: Option<(HostId, Harness, String)> = None;
            for (host, name, h) in order {
                assert!(apply_source_response(
                    3,
                    3,
                    &host,
                    name,
                    Ok(FetchBody::SearchHistory {
                        hits: vec![h],
                        indexing: false,
                    }),
                    &mut sources,
                    check,
                ));
                let rows = merge_search_rows(&sources);
                if kept.is_none()
                    && let Some(r) = rows.iter().find(|r| r.target.host == remote)
                {
                    kept = Some(r.identity());
                }
                if let Some((kh, kharn, kid)) = &kept {
                    let pos = rows
                        .iter()
                        .position(|r| {
                            &r.target.host == kh
                                && &r.target.value.harness == kharn
                                && &r.target.value.native_id == kid
                        })
                        .expect("remote identity must remain addressable");
                    assert_eq!(rows[pos].target.host, remote);
                }
            }
            assert_eq!(
                calls.get(),
                1,
                "missing_directory must run once for local only"
            );
            let final_rows = merge_search_rows(&sources);
            assert_eq!(final_rows.len(), 2);
            assert_eq!(final_rows[0].target.host, local);
            assert!(final_rows[0].directory_missing);
            assert_eq!(final_rows[1].target.host, remote);
            assert!(!final_rows[1].directory_missing);
        }

        // Failed primary does NOT clear valid remote results.
        let mut sources = BTreeMap::new();
        assert!(apply_source_response(
            5,
            5,
            &remote,
            "build",
            Ok(FetchBody::SearchHistory {
                hits: vec![h_remote.clone()],
                indexing: false,
            }),
            &mut sources,
            |_| panic!("remote hit must not check local directory"),
        ));
        assert!(apply_source_response(
            5,
            5,
            &local,
            "This Mac",
            Err(FetchError::Internal {
                message: "local boom".into(),
            }),
            &mut sources,
            |_| panic!("error must not check local directory"),
        ));
        let rows = merge_search_rows(&sources);
        let (_, answered, err) = summarize_sources(&local, &sources, &rows);
        assert!(answered);
        assert!(err.is_none(), "valid remote rows suppress primary error");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].target.host, remote);

        // Stale generation is ignored completely.
        assert!(!apply_source_response(
            5,
            4,
            &remote,
            "build",
            Ok(FetchBody::SearchHistory {
                hits: Vec::new(),
                indexing: false,
            }),
            &mut sources,
            |_| false,
        ));
        assert_eq!(merge_search_rows(&sources).len(), 1);

        // Remote-only primary works and keeps host error when empty.
        let mut remote_only = BTreeMap::new();
        assert!(apply_source_response(
            1,
            1,
            &remote,
            "build",
            Err(FetchError::Unsupported {}),
            &mut remote_only,
            |_| panic!("remote error must not stat local fs"),
        ));
        let rows = merge_search_rows(&remote_only);
        let (_, answered, err) = summarize_sources(&remote, &remote_only, &rows);
        assert!(answered);
        assert_eq!(err.as_deref(), Some("chasmd doesn't support searching"));
    }
}
