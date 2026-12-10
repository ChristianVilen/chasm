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
use chasm_protocol::{
    FetchBody, FetchError, FetchId, FetchReq, Harness, HistoryHit, HistoryResume, WorktreeRef,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, HighlightStyle,
    MouseButton, ScrollHandle, SharedString, StyledText, Subscription, Task, Window, div,
    prelude::*, px,
};

use crate::chooser::{self, Confirm, Dismiss, Next, Previous, key_hint, query_style};
use crate::icons::{Icon, icon};
use crate::sidebar::{self, SidebarModel};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Fetched, SyncHub};

/// Hits asked for per search.
const LIMIT: u32 = 50;
/// How often an open palette asks again while the index is being built.
const REFRESH: std::time::Duration = std::time::Duration::from_secs(2);

/// How a chosen session continues.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Continue {
    /// Chasm runs it: show that session.
    Show(chasm_model::SessionId),
    /// A settled chasm session ran it: restore that session, which shows
    /// its conversation, then show it.
    Restore(chasm_model::SessionId),
    /// A new chasm session resuming Claude session `native_id` in `cwd`.
    Claude { native_id: String, cwd: String },
    /// A new tab of `worktree` running `command` in `cwd`, which is in it
    /// unless `None`; then `command` changes to the session's directory
    /// first.
    Command {
        worktree: Option<WorktreeRef>,
        command: String,
        cwd: Option<String>,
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

/// How `hit` continues. `fallback` is the worktree a terminal opens in
/// when no listed worktree holds the session's directory.
pub fn continuation(
    model: &SidebarModel,
    hit: &HistoryHit,
    fallback: Option<WorktreeRef>,
) -> Result<Continue, &'static str> {
    if let Some(session) = hit.session {
        return Ok(Continue::Show(session));
    }
    if let Some(session) = hit.settled {
        return Ok(Continue::Restore(session));
    }
    let holder = hit.cwd.as_deref().and_then(|c| worktree_holding(model, c));
    match &hit.resume {
        HistoryResume::Claude { native_id } => {
            let cwd = hit
                .cwd
                .clone()
                .ok_or("Claude didn't record where this session ran.")?;
            Ok(Continue::Claude {
                native_id: native_id.clone(),
                cwd,
            })
        }
        HistoryResume::Command { command } => Ok(match holder {
            Some((worktree, ..)) => Continue::Command {
                worktree: Some(worktree),
                command: command.clone(),
                cwd: hit.cwd.clone(),
            },
            None => Continue::Command {
                worktree: fallback,
                // Only an absolute directory: `cd` takes `-` and the like
                // as something else.
                command: match &hit.cwd {
                    Some(cwd) if cwd.starts_with('/') => {
                        format!("cd {} && {command}", shell_quote(cwd))
                    }
                    _ => command.clone(),
                },
                cwd: None,
            },
        }),
    }
}

/// `s` as one word to `sh`.
fn shell_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:@%+=,".contains(&b));
    if plain {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

pub fn harness_name(harness: Harness) -> &'static str {
    match harness {
        Harness::Claude => "Claude",
        Harness::Pi => "Pi",
        Harness::Agy => "Antigravity",
        Harness::Codex => "Codex",
    }
}

/// Where a hit ran, as a row says it: `project › branch`, with the
/// directory inside the worktree when it isn't its root, else the path.
pub fn place(model: &SidebarModel, cwd: Option<&str>) -> String {
    let Some(cwd) = cwd else {
        return String::new();
    };
    match worktree_holding(model, cwd) {
        Some((worktree, project, branch)) => {
            match cwd
                .strip_prefix(worktree.path.as_str())
                .filter(|r| !r.is_empty())
            {
                Some(rest) => format!("{project} › {branch} · {}", rest.trim_start_matches('/')),
                None => format!("{project} › {branch}"),
            }
        }
        None => crate::paths::tilde(cwd),
    }
}

/// `ranges` of `text` that are valid to highlight, in order.
pub(crate) fn valid(
    text: &str,
    ranges: &[(u32, u32)],
    shift: usize,
) -> Vec<std::ops::Range<usize>> {
    let mut out: Vec<std::ops::Range<usize>> = ranges
        .iter()
        .map(|&(s, e)| (s as usize + shift)..(e as usize + shift))
        .filter(|r| {
            r.start < r.end
                && r.end <= text.len()
                && text.is_char_boundary(r.start)
                && text.is_char_boundary(r.end)
        })
        .collect();
    out.sort_by_key(|r| r.start);
    out.dedup_by(|b, a| b.start < a.end);
    out
}

/// How a search hit's matched text reads: the accent, semibold, with no
/// box, as the palette, minimap and composer mark theirs. A background
/// can't be rounded or padded in a text run, and a square one reads as a
/// block against the line.
pub(crate) fn matched() -> HighlightStyle {
    HighlightStyle {
        color: Some(style::accent().into()),
        font_weight: Some(FontWeight::SEMIBOLD),
        ..Default::default()
    }
}

pub enum SearchEvent {
    Chose(Box<HistoryHit>, Option<&'static str>),
    Dismissed(Option<&'static str>),
}

/// Sends a fetch and returns its ID.
type FetchFn = Box<dyn Fn(FetchReq, &mut Context<SearchPalette>) -> FetchId>;

pub struct SearchPalette {
    fetch: FetchFn,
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
    pub fn new(
        hub: Entity<SyncHub>,
        model: Rc<SidebarModel>,
        profile: Option<String>,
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
        let mut this = Self {
            fetch: Box::new(move |what, cx| {
                let me = cx.weak_entity();
                hub.update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched))
            }),
            model,
            profile,
            everywhere: false,
            query,
            req: None,
            hits: Vec::new(),
            current: false,
            pending: None,
            refresh: None,
            indexing: false,
            error: None,
            answered: false,
            selected: 0,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            now_ms: sidebar::now_ms(),
            _edits: edits,
        };
        // Opens on the latest sessions.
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

    /// Searches for the query as it is now.
    fn search(&mut self, cx: &mut Context<Self>) {
        self.ask(cx);
        self.current = false;
        self.pending = None;
        self.refresh = None;
    }

    /// Asks for the query's hits; while `current`, the answer refreshes
    /// those shown, keeping the selected hit.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text().to_owned();
        self.req = Some((self.fetch)(
            FetchReq::SearchHistory {
                profile: self.profile.clone().filter(|_| !self.everywhere),
                query,
                limit: LIMIT,
            },
            cx,
        ));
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
                self.hits = hits.clone();
                self.indexing = *indexing;
                self.error = None;
            }
            // A later search is on its way.
            Err(FetchError::Superseded {}) => return,
            Ok(other) => self.error = Some(format!("unexpected answer {other:?}")),
            Err(FetchError::NotFound {}) => self.error = Some("chasmd can't search".into()),
            Err(FetchError::Internal { message }) => self.error = Some(message.clone()),
        }
        if self.error.is_some() {
            self.hits.clear();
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
            cx.emit(SearchEvent::Chose(Box::new(hit.clone()), key));
        }
    }

    fn row(&self, at: usize, hit: &HistoryHit, cx: &Context<Self>) -> impl IntoElement + use<> {
        let selected = at == self.selected;
        let title = if hit.title.is_empty() {
            StyledText::new("Untitled session")
        } else {
            let ranges = valid(&hit.title, &hit.title_matches, 0);
            StyledText::new(hit.title.clone())
                .with_highlights(ranges.into_iter().map(|r| (r, matched())))
        };
        let place = place(&self.model, hit.cwd.as_deref());
        let snippet = hit.snippet.as_ref().map(|s| {
            let who = if s.user {
                "You: "
            } else {
                match hit.harness {
                    Harness::Claude => "Claude: ",
                    Harness::Pi => "Pi: ",
                    Harness::Agy => "Antigravity: ",
                    Harness::Codex => "Codex: ",
                }
            };
            let text = format!("{who}{}", s.text);
            let who_style = HighlightStyle {
                color: Some(
                    if s.user {
                        style::accent()
                    } else {
                        style::run()
                    }
                    .into(),
                ),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            };
            let mut ranges = vec![(0..who.len(), who_style)];
            ranges.extend(
                valid(&text, &s.matches, who.len())
                    .into_iter()
                    .map(|r| (r, matched())),
            );
            StyledText::new(text).with_highlights(ranges)
        });
        let line = |d: gpui::Div| {
            d.min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
        };
        div()
            .id(("search-row", at))
            .flex_none()
            .px(style::r(12.))
            .py(style::r(7.))
            .flex()
            .items_start()
            .gap(style::r(10.))
            .rounded(style::radius::R7)
            .cursor_pointer()
            .when(selected, |d| d.bg(style::sel()))
            .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
            // The hit as drawn, whatever answer has come since.
            .on_mouse_down(MouseButton::Left, {
                let hit = Box::new(hit.clone());
                cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(SearchEvent::Chose(hit.clone(), None));
                })
            })
            .child(
                div()
                    .flex_none()
                    .pt(style::r(2.))
                    .w(style::r(16.))
                    .flex()
                    .justify_center()
                    .child(match hit.harness {
                        Harness::Claude => {
                            icon(Icon::Claude, style::icon::I13).text_color(style::claude())
                        }
                        _ => icon(Icon::Terminal, style::icon::I13).text_color(style::faint()),
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(style::r(2.))
                    .child(
                        line(div())
                            .ty(style::ty::UI)
                            .text_color(if hit.title.is_empty() {
                                style::faint()
                            } else {
                                style::text()
                            })
                            .child(title),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(style::r(6.))
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(style::muted())
                                    .child(harness_name(hit.harness)),
                            )
                            .when(!place.is_empty(), |d| {
                                d.child("·").child(
                                    line(div())
                                        .ty(style::ty::CAPTION.mono())
                                        .child(SharedString::from(place)),
                                )
                            })
                            .when(hit.session.is_some(), |d| {
                                d.child("·").child(div().flex_none().child("in Chasm"))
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
                    .children(snippet.map(|s| {
                        line(div())
                            .ty(style::ty::LABEL)
                            .text_color(style::muted())
                            .child(s)
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .pt(style::r(2.))
                    .ty(style::ty::CAPTION)
                    .text_color(style::faint())
                    .child(SharedString::from(sidebar::ago(hit.last_ms, self.now_ms))),
            )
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
        // Untyped, the recent sessions are grouped by when they were
        // active. A row and its group's heading are one item, so the list
        // scrolls to a row by its place.
        let grouped = !typed && !self.indexing;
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
                    .child(self.row(at, hit, cx))
            })
            .collect();
        let status = match (&self.error, self.answered, rows.is_empty()) {
            (Some(e), ..) => Some(format!("Search failed: {e}")),
            (None, false, _) => Some("Searching…".to_owned()),
            (None, true, true) if self.indexing => {
                Some("Reading the history for the first time…".to_owned())
            }
            (None, true, true) if typed => Some("No session matches.".to_owned()),
            (None, true, true) => Some("No past sessions found.".to_owned()),
            _ => None,
        };
        let heading = match (typed, self.indexing) {
            (_, true) => Some("Still reading the history; older sessions may be missing"),
            (true, false) => Some("Most recently active first"),
            // The groups head the list.
            (false, false) if !rows.is_empty() => None,
            (false, false) => Some("Recent sessions"),
        };
        let max_h = window.viewport_size().height * 0.6;
        div()
            .id("search-backdrop")
            .key_context(chooser::KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm("enter", cx)))
            .on_action(
                cx.listener(|_, _: &Dismiss, _, cx| {
                    cx.emit(SearchEvent::Dismissed(Some("escape")))
                }),
            )
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(window.viewport_size().height * 0.11)
            .bg(style::modal_scrim())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(SearchEvent::Dismissed(None))),
            )
            .child(
                div()
                    .id("search")
                    .w(style::r(820.))
                    .max_w(window.viewport_size().width - px(48.))
                    .flex()
                    .flex_col()
                    .rounded(style::radius::R12)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::panel())
                    .shadow(crate::new_worktree::modal_shadow())
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_none()
                            .h(style::r(48.))
                            .px(style::r(16.))
                            .flex()
                            .items_center()
                            .gap(style::r(10.))
                            .child(icon(Icon::Search, style::icon::I14).text_color(style::faint()))
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.query.clone())
                                    .when(self.query.read(cx).text().is_empty(), |d| {
                                        d.child(
                                            div()
                                                .absolute()
                                                .top_0()
                                                .left_0()
                                                .ty(style::ty::TITLE)
                                                .text_color(style::faint())
                                                .child(self.placeholder()),
                                        )
                                    }),
                            )
                            .children(self.profile.is_some().then(|| {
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
                            })),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(style::r(6.))
                            .border_t_1()
                            .border_color(style::border())
                            .children(heading.map(section)),
                    )
                    .child(
                        div()
                            .id("search-list")
                            .track_scroll(&self.scroll)
                            .max_h(max_h)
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
                            .children(rows)
                            .child(chasm_ui::scroll_edges::scroll_edges(&self.scroll)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .h(style::r(32.))
                            .px(style::r(14.))
                            .flex()
                            .items_center()
                            .gap(style::r(16.))
                            .border_t_1()
                            .border_color(style::border())
                            .bg(style::panel_low())
                            .ty(style::ty::CAPTION)
                            .text_color(style::faint())
                            .child(key_hint(&["↑", "↓"], "choose"))
                            .child(key_hint(&["↵"], "continue"))
                            .child(div().flex_1())
                            .child(key_hint(&["esc"], "close")),
                    ),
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
                pr: None,
            })
        };
        let rows = [
            IndexRow::Project(ProjectRow {
                profile: None,
                id: ProjectId("p".into()),
                name: "acme".into(),
                root: "/code/acme".into(),
                common_git_dir: Some("/code/acme/.git".into()),
                kind: Default::default(),
                last_harness: None,
            }),
            worktree("/code/acme", "main", true),
            worktree("/code/acme/.worktrees/login", "feat-login", false),
        ];
        SidebarModel::build_placed(&rows)
    }

    fn wt(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn hit(cwd: Option<&str>, resume: HistoryResume) -> HistoryHit {
        HistoryHit {
            profile: None,
            harness: Harness::Pi,
            native_id: "n".into(),
            title: "t".into(),
            title_matches: Vec::new(),
            cwd: cwd.map(Into::into),
            last_ms: 0,
            snippet: Some(HistorySnippet {
                user: true,
                text: "x".into(),
                matches: Vec::new(),
            }),
            session: None,
            path: String::new(),
            resume,
            no_fork: None,
            settled: None,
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
    fn a_hit_continues_in_its_chasm_session_its_worktree_or_after_a_cd() {
        let m = model();
        let command = || HistoryResume::Command {
            command: "pi --session /s.jsonl".into(),
        };
        let mut shown = hit(Some("/code/acme"), command());
        let session: chasm_model::SessionId = "01JEB6R2A1B2C3D4E5F6G7H8J9".parse().unwrap();
        shown.session = Some(session);
        assert_eq!(continuation(&m, &shown, None), Ok(Continue::Show(session)));
        // A settled session of Chasm's restores, whatever else the hit says.
        for resume in [
            command(),
            HistoryResume::Claude {
                native_id: "c".into(),
            },
        ] {
            let mut settled = hit(None, resume);
            settled.settled = Some(session);
            assert_eq!(
                continuation(&m, &settled, None),
                Ok(Continue::Restore(session))
            );
        }
        // One shown wins over a settled one.
        shown.settled = Some(session);
        assert_eq!(continuation(&m, &shown, None), Ok(Continue::Show(session)));

        assert_eq!(
            continuation(&m, &hit(Some("/code/acme/src"), command()), None),
            Ok(Continue::Command {
                worktree: Some(wt("/code/acme")),
                command: "pi --session /s.jsonl".into(),
                cwd: Some("/code/acme/src".into()),
            })
        );
        assert_eq!(
            continuation(
                &m,
                &hit(Some("/tmp/it's"), command()),
                Some(wt("/code/acme"))
            ),
            Ok(Continue::Command {
                worktree: Some(wt("/code/acme")),
                command: r"cd '/tmp/it'\''s' && pi --session /s.jsonl".into(),
                cwd: None,
            })
        );

        let claude = HistoryResume::Claude {
            native_id: "c".into(),
        };
        assert_eq!(
            continuation(&m, &hit(Some("/tmp/x"), claude.clone()), None),
            Ok(Continue::Claude {
                native_id: "c".into(),
                cwd: "/tmp/x".into(),
            })
        );
        assert!(continuation(&m, &hit(None, claude), None).is_err());
    }

    #[test]
    fn only_valid_ranges_are_highlighted() {
        let text = "You: héllo";
        // "hé", shifted past "You: ".
        assert_eq!(valid(text, &[(0, 3)], 5), vec![5..8]);
        // Inside the é, past the end, empty.
        assert!(valid(text, &[(1, 2)], 5).is_empty());
        assert!(valid(text, &[(0, 40)], 5).is_empty());
        assert!(valid(text, &[(3, 3)], 5).is_empty());
        // Of overlapping ranges, the first stays.
        assert_eq!(valid(text, &[(3, 6), (0, 3), (1, 5)], 5), vec![5..8, 8..11]);
    }
}
