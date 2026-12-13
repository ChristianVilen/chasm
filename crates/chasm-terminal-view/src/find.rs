//! The find bar: [`Find`] in a terminal searches its scrollback and screen.
//!
//! The shim searches, as only it has every line ([`Viewer::find`]); the bar
//! asks again as the query changes and holds the matches of the latest
//! answer. ↵ steps to the next older match and ⇧↵ to the next newer one,
//! wrapping, the view scrolling to each; once output has changed the
//! screen, a step asks the shim again first. A new query starts at the
//! newest match at or above the view's bottom. Esc closes the bar and
//! gives the terminal back the keyboard, the view staying where it is.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chasm_client::terminal::{FindMatch, FindQuery, Found, MAX_FIND_QUERY, SendError, Viewer};
use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_ui::tip::Beside as _;
use chasm_ui::tokens::ty::{self, Typed};
use chasm_ui::tokens::{border, color, height, r, radius, space};
use gpui::{
    App, AppContext, ClickEvent, Context, Entity, Focusable, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, SharedString, StatefulInteractiveElement, Styled, Subscription,
    Window, actions, div, prelude::FluentBuilder,
};

use crate::pane::TerminalPane;
use crate::view::Hits;

actions!(
    terminal,
    [
        /// Opens the find bar, or selects its query.
        Find,
        /// The next older match.
        FindOlder,
        /// The next newer match.
        FindNewer,
        /// Closes the find bar.
        CloseFind,
        /// Takes the query as a regular expression, or as text.
        ToggleRegex,
        /// Matches letters in the same case only, or in either.
        ToggleCase,
    ]
);

/// The find bar's key context.
pub const FIND_CONTEXT: &str = "TerminalFind";

/// After the editor's bindings, so these win in the query field. Opening
/// the bar and stepping through matches from outside it is left to the
/// embedder to bind: [`Find`], [`FindOlder`] and [`FindNewer`].
pub(crate) fn bind_keys(cx: &mut App) {
    let field = format!("{FIND_CONTEXT} > Editor");
    for ctx in [Some(FIND_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("enter", FindOlder, ctx),
            KeyBinding::new("shift-enter", FindNewer, ctx),
            KeyBinding::new("escape", CloseFind, ctx),
            KeyBinding::new(REGEX, ToggleRegex, ctx),
            KeyBinding::new(CASE, ToggleCase, ctx),
        ]);
    }
}

const REGEX: &str = chasm_editor::by_platform!("alt-cmd-r", "alt-r");
const CASE: &str = chasm_editor::by_platform!("alt-cmd-c", "alt-c");

/// A match's first cell, which orders matches.
type At = (u64, u16);

fn start(m: &FindMatch) -> At {
    (m.start_line, m.start_col)
}

/// Which match to go to once an answer comes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Goal {
    /// A new query: the newest match starting at or above `bottom`, the
    /// view's last line, shown.
    Start { bottom: u64 },
    /// The next match from `from` (or the newest), shown.
    Step { older: bool, from: Option<At> },
    /// The same screen numbered anew: the match at or before `from`, left
    /// where it is.
    Keep { from: Option<At> },
}

/// The match `goal` lands on in `matches`, oldest first, and whether to
/// show it.
fn pick(matches: &[FindMatch], goal: Goal) -> (Option<usize>, bool) {
    if matches.is_empty() {
        return (None, false);
    }
    let last = matches.len() - 1;
    // The newest match starting at or before `at`, else the newest.
    let at_or_before = |at: At| {
        matches
            .partition_point(|m| start(m) <= at)
            .checked_sub(1)
            .unwrap_or(last)
    };
    match goal {
        Goal::Start { bottom } => (Some(at_or_before((bottom, u16::MAX))), true),
        Goal::Keep { from } => (from.map(at_or_before), false),
        Goal::Step { from: None, .. } => (Some(last), true),
        Goal::Step {
            older: true,
            from: Some(at),
        } => {
            let i = matches.partition_point(|m| start(m) < at);
            (Some(i.checked_sub(1).unwrap_or(last)), true)
        }
        Goal::Step {
            older: false,
            from: Some(at),
        } => {
            let i = matches.partition_point(|m| start(m) <= at);
            (Some(if i > last { 0 } else { i }), true)
        }
    }
}

/// Where the view's screen is: its stream, revision and line numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) stream_gen: u64,
    pub(crate) rev: u64,
    pub(crate) history_gen: Option<u64>,
}

impl Seen {
    fn frame(self) -> (u64, u64) {
        (self.stream_gen, self.rev)
    }
}

/// A query asked and not yet answered for the screen shown.
#[derive(Debug)]
pub(crate) struct Pending {
    goal: Goal,
    /// Steps pressed since, `older` or not, taken in order from where
    /// `goal` lands.
    then: Vec<bool>,
    /// The screen when it was asked.
    at: Option<Seen>,
    /// Its answer, numbered for a screen still to come.
    held: Option<Found>,
}

/// What the bar asks of its pane once the shim has answered or the screen
/// has changed.
#[derive(Debug, PartialEq)]
enum Settle {
    Wait,
    /// Highlight these and show the match, if any.
    Show(Hits, Option<FindMatch>),
    /// Ask again, to land as the goal says.
    Ask(Goal, Vec<bool>),
}

/// Query IDs, unique across every bar, so an answer to a closed bar's
/// query is never taken for a later one.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
const EDIT_DELAY: Duration = Duration::from_millis(75);
/// Limit key repeat while waiting for a disconnected viewer.
const MAX_PENDING_STEPS: usize = 1024;

/// The bar's queries and the answer it is at.
#[derive(Debug, Default)]
pub(crate) struct Search {
    /// The ID of the query asked last.
    asked: u64,
    pending: Option<Pending>,
    /// The latest answer's matches and the one the bar is at.
    hits: Option<Hits>,
    truncated: bool,
    /// Why the query can't be searched for.
    error: Option<SharedString>,
    /// The frame the matches were found in, if they still are the
    /// screen's: no output came between the asking and the answer.
    answered_at: Option<(u64, u64)>,
}

/// The bar's state, kept by its pane while open.
pub(crate) struct FindBar {
    pub(crate) editor: Entity<Editor>,
    regex: bool,
    case_sensitive: bool,
    search: Search,
    delayed: Option<gpui::Task<()>>,
    _edits: Subscription,
}

impl std::ops::Deref for FindBar {
    type Target = Search;
    fn deref(&self) -> &Search {
        &self.search
    }
}

impl std::ops::DerefMut for FindBar {
    fn deref_mut(&mut self) -> &mut Search {
        &mut self.search
    }
}

impl Search {
    /// Takes `found`, an answer if it is to the latest query, and says
    /// what to do with the screen `now`. An answer numbered for a screen
    /// still to come waits for it; one for a screen already gone, or
    /// matches the screen has been numbered anew under, are asked for
    /// again.
    fn settle(&mut self, found: Option<Found>, now: Option<Seen>) -> Settle {
        let now_gen = now.and_then(|s| s.history_gen);
        if let Some(pending) = &mut self.pending {
            if let Some(found) = found.filter(|f| f.id == self.asked) {
                pending.held = Some(found);
            }
            let Some(held) = &pending.held else {
                return Settle::Wait;
            };
            if held.error.is_none() && Some(held.history_gen) != now_gen {
                return if now_gen == pending.at.and_then(|s| s.history_gen) {
                    Settle::Wait
                } else {
                    Settle::Ask(pending.goal, pending.then.clone())
                };
            }
            let Pending {
                goal,
                then,
                at,
                held,
            } = self.pending.take().expect("pending");
            let found = held.expect("held");
            self.error = found.error.map(Into::into);
            self.truncated = found.truncated;
            let same = |s: Option<Seen>| s.map(Seen::frame);
            self.answered_at = (same(at) == same(now)).then(|| same(now)).flatten();
            let (mut active, mut show) = pick(&found.matches, goal);
            for older in then {
                let from = active.map(|i| start(&found.matches[i]));
                (active, show) = pick(&found.matches, Goal::Step { older, from });
            }
            let shown = active.filter(|_| show).map(|i| found.matches[i]);
            let hits = Hits {
                history_gen: found.history_gen,
                matches: found.matches,
                active,
            };
            self.hits = Some(hits.clone());
            return Settle::Show(hits, shown);
        }
        match &self.hits {
            Some(hits)
                if self.error.is_none()
                    && now_gen.is_some()
                    && Some(hits.history_gen) != now_gen =>
            {
                Settle::Ask(Goal::Keep { from: self.from() }, Vec::new())
            }
            _ => Settle::Wait,
        }
    }

    /// What to ask for once attached again: whatever was on its way when
    /// the connection went, else the matches, numbered anew.
    fn reattached(&self) -> Option<(Goal, Vec<bool>)> {
        match &self.pending {
            Some(p) => Some((p.goal, p.then.clone())),
            None => self
                .hits
                .as_ref()
                .map(|_| (Goal::Keep { from: self.from() }, Vec::new())),
        }
    }

    /// The active match's first cell.
    fn from(&self) -> Option<At> {
        let hits = self.hits.as_ref()?;
        hits.active.map(|i| start(&hits.matches[i]))
    }
}

impl FindBar {
    pub(crate) fn new(cx: &mut Context<TerminalPane>) -> Self {
        let editor = cx.new(|cx| chasm_ui::theme::editor("", |_| query_style(), cx));
        let edits = cx.subscribe(&editor, |pane: &mut TerminalPane, _, event, cx| {
            if matches!(event, EditorEvent::Edited) {
                pane.find_edited(cx);
            }
        });
        Self {
            editor,
            regex: false,
            case_sensitive: false,
            search: Search::default(),
            delayed: None,
            _edits: edits,
        }
    }

    /// Asks `viewer` for the query's matches, to land as `goal` says. An
    /// empty query clears them. Returns the highlights to show now.
    fn ask(
        &mut self,
        goal: Goal,
        then: Vec<bool>,
        at: Option<Seen>,
        viewer: &Viewer,
        cx: &App,
    ) -> Option<Hits> {
        let query = self.editor.read(cx).text();
        self.error = None;
        self.pending = None;
        if query.is_empty() || query.len() > MAX_FIND_QUERY {
            if !query.is_empty() {
                self.error = Some(format!("longer than {MAX_FIND_QUERY} bytes").into());
            }
            self.hits = None;
            self.truncated = false;
            return None;
        }
        self.asked = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let query = FindQuery {
            id: self.asked,
            query: query.to_owned(),
            regex: self.regex,
            case_sensitive: self.case_sensitive,
        };
        let pending = Some(Pending {
            goal,
            then,
            at,
            held: None,
        });
        match viewer.find(query) {
            Ok(()) => self.pending = pending,
            // Asked again once attached.
            Err(SendError::NotReady) => self.pending = pending,
            Err(e) => {
                self.hits = None;
                self.error = Some(match e {
                    SendError::NotNegotiated(_) => "this terminal's shim can't search".into(),
                    e => e.to_string().into(),
                });
            }
        }
        self.hits.clone()
    }

    /// What the count says: where the bar is among the matches.
    fn count(&self, cx: &App) -> Option<(SharedString, bool)> {
        if let Some(error) = &self.error {
            return Some((error.clone(), true));
        }
        if self.editor.read(cx).text().is_empty() {
            return None;
        }
        let hits = self.hits.as_ref()?;
        if hits.matches.is_empty() {
            return Some(("No matches".into(), true));
        }
        let more = if self.truncated { "+" } else { "" };
        let at = hits.active.map_or(0, |i| i + 1);
        Some((format!("{at}/{}{more}", hits.matches.len()).into(), false))
    }
}

impl TerminalPane {
    pub(crate) fn open_find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        let bar = self.find.get_or_insert_with(|| FindBar::new(cx));
        let editor = bar.editor.clone();
        let len = editor.read(cx).text().len();
        editor.update(cx, |editor, cx| editor.select_range(0..len, cx));
        window.focus(&editor.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_find();
        self.find = None;
        self.view.update(cx, |view, cx| view.set_hits(None, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// An empty query supersedes a sent request even if no edit follows.
    fn cancel_find(&self) {
        if self.find.as_ref().is_some_and(|bar| bar.pending.is_some()) {
            let _ = self.viewer.find(FindQuery {
                id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
                ..FindQuery::default()
            });
        }
    }

    fn find_edited(&mut self, cx: &mut Context<Self>) {
        self.cancel_find();
        let Some(bar) = &mut self.find else { return };
        bar.search = Search::default();
        bar.delayed = None;
        let len = bar.editor.read(cx).text().len();
        if len == 0 || len > MAX_FIND_QUERY {
            return self.start_find(Vec::new(), cx);
        }
        self.view.update(cx, |view, cx| view.set_hits(None, cx));
        bar.delayed = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(EDIT_DELAY).await;
            this.update(cx, |pane, cx| pane.start_find(Vec::new(), cx))
                .ok();
        }));
        cx.notify();
    }

    fn start_find(&mut self, then: Vec<bool>, cx: &mut Context<Self>) {
        let bottom = self.view.read(cx).bottom_line();
        self.ask_find(Goal::Start { bottom }, then, cx);
    }

    fn ask_find(&mut self, goal: Goal, then: Vec<bool>, cx: &mut Context<Self>) {
        let seen = self.seen(cx);
        let Some(bar) = &mut self.find else {
            return;
        };
        bar.delayed = None;
        let hits = bar.ask(goal, then, seen, &self.viewer, cx);
        self.view.update(cx, |view, cx| view.set_hits(hits, cx));
        cx.notify();
    }

    fn step(&mut self, older: bool, cx: &mut Context<Self>) {
        let now = self.seen(cx).map(Seen::frame);
        let Some(bar) = &mut self.find else {
            return;
        };
        if bar.delayed.is_some() {
            return self.start_find(vec![older], cx);
        }
        // Steps while an answer is on its way go from where it lands.
        if let Some(pending) = &mut bar.pending {
            if pending.then.len() < MAX_PENDING_STEPS {
                pending.then.push(older);
            }
            return;
        }
        let from = bar.from();
        let current = bar.error.is_none() && bar.answered_at.is_some() && bar.answered_at == now;
        match &mut bar.hits {
            Some(hits) if current => {
                let (active, _) = pick(&hits.matches, Goal::Step { older, from });
                hits.active = active;
                let shown = active.map(|i| hits.matches[i]);
                let hits = Some(hits.clone());
                self.view.update(cx, |view, cx| {
                    view.set_hits(hits, cx);
                    if let Some(m) = shown {
                        view.reveal(m, cx);
                    }
                });
                cx.notify();
            }
            _ => self.ask_find(Goal::Step { older, from }, Vec::new(), cx),
        }
    }

    fn find_older(&mut self, _: &FindOlder, _: &mut Window, cx: &mut Context<Self>) {
        self.step(true, cx);
    }

    fn find_newer(&mut self, _: &FindNewer, _: &mut Window, cx: &mut Context<Self>) {
        self.step(false, cx);
    }

    fn toggle_regex(&mut self, _: &ToggleRegex, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(bar) = &mut self.find {
            bar.regex = !bar.regex;
            self.find_edited(cx);
        }
    }

    fn toggle_case(&mut self, _: &ToggleCase, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(bar) = &mut self.find {
            bar.case_sensitive = !bar.case_sensitive;
            self.find_edited(cx);
        }
    }

    fn seen(&self, cx: &App) -> Option<Seen> {
        let screen = self.view.read(cx).screen()?;
        Some(Seen {
            stream_gen: screen.stream_gen,
            rev: screen.rev,
            history_gen: screen.history_gen,
        })
    }

    /// Takes the shim's answer, if any, against the screen now shown;
    /// `reattached` says a new connection is ready, which has none of the
    /// last one's queries.
    pub(crate) fn find_updates(
        &mut self,
        found: Option<Found>,
        reattached: bool,
        cx: &mut Context<Self>,
    ) {
        let now = self.seen(cx);
        let Some(bar) = &mut self.find else {
            return;
        };
        if reattached && let Some((goal, then)) = bar.reattached() {
            return self.ask_find(goal, then, cx);
        }
        match bar.settle(found, now) {
            Settle::Wait => {}
            Settle::Ask(goal, then) => self.ask_find(goal, then, cx),
            Settle::Show(hits, shown) => {
                self.view.update(cx, |view, cx| {
                    view.set_hits(Some(hits), cx);
                    if let Some(m) = shown {
                        view.reveal(m, cx);
                    }
                });
                cx.notify();
            }
        }
    }

    /// The find bar, over the terminal's top right corner.
    pub(crate) fn render_find(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let bar = self.find.as_ref()?;
        let count = bar.count(cx);
        let toggle = |id: &'static str, label: &'static str, on: bool, tip: Tip| {
            button(id, label, tip)
                .ty(ty::CODE)
                .when(on, |b| b.bg(color::sel()).text_color(color::text()))
        };
        Some(
            div()
                .id("terminal-find")
                .key_context(FIND_CONTEXT)
                .on_action(cx.listener(Self::open_find))
                .on_action(cx.listener(Self::close_find))
                .on_action(cx.listener(Self::find_older))
                .on_action(cx.listener(Self::find_newer))
                .on_action(cx.listener(Self::toggle_regex))
                .on_action(cx.listener(Self::toggle_case))
                .occlude()
                .absolute()
                .top(space::S8)
                .right(r(18.))
                .h(height::H32)
                .pl(space::S10)
                .pr(space::S4)
                .flex()
                .items_center()
                .gap(space::S2)
                .bg(color::panel2())
                .border(border::HAIRLINE)
                .border_color(color::accent())
                .rounded(radius::R8)
                .shadow_lg()
                .text_color(color::faint())
                .child(
                    div()
                        .w(r(190.))
                        .ml(space::S2)
                        .overflow_hidden()
                        .child(bar.editor.clone()),
                )
                .child(
                    div()
                        .min_w(r(52.))
                        .max_w(r(200.))
                        .mr(space::S4)
                        .flex_none()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_right()
                        .ty(ty::CAPTION)
                        .children(count.map(|(label, bad)| {
                            if bad {
                                div().text_color(color::fail()).child(label)
                            } else {
                                div().ty(ty::CAPTION.mono()).child(label)
                            }
                        })),
                )
                .child(
                    toggle(
                        "find-case",
                        "Aa",
                        bar.case_sensitive,
                        Tip::Fixed("Match case", CASE),
                    )
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| {
                            this.toggle_case(&ToggleCase, window, cx)
                        },
                    )),
                )
                .child(
                    toggle(
                        "find-regex",
                        ".*",
                        bar.regex,
                        Tip::Fixed("Regular expression", REGEX),
                    )
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| {
                            this.toggle_regex(&ToggleRegex, window, cx)
                        },
                    )),
                )
                .child(
                    button("find-older", "↑", Tip::Older)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.step(true, cx))),
                )
                .child(
                    button("find-newer", "↓", Tip::Newer)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.step(false, cx))),
                )
                .child(
                    button("find-close", "✕", Tip::Fixed("Close", "esc")).on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| this.close_find(&CloseFind, window, cx),
                    )),
                ),
        )
    }
}

fn button(id: &'static str, label: &'static str, tip: Tip) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .w(height::H24)
        .h(height::H24)
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius::R5)
        .ty(ty::LABEL)
        .text_color(color::muted())
        .cursor_pointer()
        .hover(|s| s.bg(color::hover()).text_color(color::text()))
        .tooltip_beside(move |_, cx| {
            let (label, key) = match tip {
                Tip::Fixed(label, key) => (label, Some(chasm_config::display_key(key))),
                Tip::Older => ("Older match", FindKeys::of(cx).older),
                Tip::Newer => ("Newer match", FindKeys::of(cx).newer),
            };
            chasm_ui::tip::labelled(label, key, cx)
        })
        .child(label)
}

/// What a find bar button's tooltip says, and the key it names.
#[derive(Clone, Copy)]
enum Tip {
    /// A label and the bar's own key for it.
    Fixed(&'static str, &'static str),
    /// The keys the app gives the find commands, from [`FindKeys`].
    Older,
    Newer,
}

/// How the app shows the keys that step the find bar to the older and the
/// newer match, for its buttons' tooltips. Without it, the bar's own
/// Return and Shift-Return.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FindKeys {
    pub older: Option<String>,
    pub newer: Option<String>,
}

impl gpui::Global for FindKeys {}

impl FindKeys {
    fn of(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_else(|| Self {
            older: Some("↵".to_owned()),
            newer: Some("⇧↵".to_owned()),
        })
    }
}

fn query_style() -> EditorStyle {
    chasm_ui::theme::Palette::dark().inline_editor_style(ty::LABEL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn edits_coalesce_and_navigation_flushes_once(cx: &mut gpui::TestAppContext) {
        use chasm_core::channel::{Channel, ChannelPaths};
        cx.update(chasm_ui::theme::init);
        let paths = ChannelPaths::new(
            Channel::parse("test-find").unwrap(),
            std::path::Path::new("/nonexistent"),
            u32::MAX,
        );
        let (pane, cx) = cx.add_window_view(|window, cx| {
            let mut pane = TerminalPane::open(
                paths,
                format!("{:026}", 1).parse().unwrap(),
                chasm_model::RunSeq(1),
                window,
                cx,
            );
            pane.find = Some(FindBar::new(cx));
            pane
        });
        let editor = pane.read_with(cx, |pane, _| pane.find.as_ref().unwrap().editor.clone());
        let asked = |cx: &mut gpui::VisualTestContext| {
            pane.read_with(cx, |pane, _| pane.find.as_ref().unwrap().asked)
        };
        for text in ["n", "ne", "nee"] {
            editor.update(cx, |editor, cx| editor.set_text(text, cx));
            cx.run_until_parked();
            cx.executor().advance_clock(EDIT_DELAY / 2);
            assert_eq!(asked(cx), 0);
        }
        cx.executor().advance_clock(EDIT_DELAY);
        cx.run_until_parked();
        let first = asked(cx);
        assert_ne!(first, 0);
        editor.update(cx, |editor, cx| editor.set_text("needle", cx));
        pane.update(cx, |pane, cx| {
            assert!(pane.find.as_ref().unwrap().pending.is_none());
            pane.step(true, cx);
            let bar = pane.find.as_ref().unwrap();
            assert_eq!(bar.pending.as_ref().unwrap().then, [true]);
        });
        let flushed = asked(cx);
        assert!(flushed > first);
        cx.executor().advance_clock(EDIT_DELAY * 2);
        cx.run_until_parked();
        assert_eq!(asked(cx), flushed);
        editor.update(cx, |editor, cx| editor.set_text("x", cx));
        editor.update(cx, |editor, cx| editor.set_text("", cx));
        cx.executor().advance_clock(EDIT_DELAY * 2);
        cx.run_until_parked();
        assert_eq!(asked(cx), 0);
    }

    fn m(line: u64, col: u16) -> FindMatch {
        FindMatch {
            start_line: line,
            start_col: col,
            end_line: line,
            end_col: col + 1,
        }
    }

    #[test]
    fn a_new_query_starts_at_the_newest_match_on_or_above_the_view() {
        let ms = [m(5, 0), m(5, 9), m(40, 2), m(90, 0)];
        assert_eq!(pick(&ms, Goal::Start { bottom: 50 }), (Some(2), true));
        assert_eq!(pick(&ms, Goal::Start { bottom: 5 }), (Some(1), true));
        // Nothing above: the newest.
        assert_eq!(pick(&ms, Goal::Start { bottom: 4 }), (Some(3), true));
        assert_eq!(pick(&[], Goal::Start { bottom: 4 }), (None, false));
    }

    #[test]
    fn steps_wrap_both_ways() {
        let ms = [m(5, 0), m(5, 9), m(40, 2)];
        let step = |older, from| pick(&ms, Goal::Step { older, from }).0;
        assert_eq!(step(true, Some((5, 9))), Some(0));
        assert_eq!(step(true, Some((5, 0))), Some(2));
        assert_eq!(step(false, Some((5, 0))), Some(1));
        assert_eq!(step(false, Some((40, 2))), Some(0));
        // From a match the new answer lacks, the nearest that way.
        assert_eq!(step(true, Some((20, 0))), Some(1));
        assert_eq!(step(false, Some((20, 0))), Some(2));
        assert_eq!(step(true, None), Some(2));
        // Kept where it was, not shown.
        assert_eq!(
            pick(&ms, Goal::Keep { from: Some((5, 9)) }),
            (Some(1), false)
        );
    }

    fn seen(rev: u64, history_gen: u64) -> Option<Seen> {
        Some(Seen {
            stream_gen: 1,
            rev,
            history_gen: Some(history_gen),
        })
    }

    fn found(id: u64, history_gen: u64, matches: Vec<FindMatch>) -> Option<Found> {
        Some(Found {
            id,
            history_gen,
            matches,
            ..Found::default()
        })
    }

    /// A search that asked query 7 at the screen `at`.
    fn asked(goal: Goal, at: Option<Seen>) -> Search {
        Search {
            asked: 7,
            pending: Some(Pending {
                goal,
                then: Vec::new(),
                at,
                held: None,
            }),
            ..Search::default()
        }
    }

    #[test]
    fn only_the_latest_query_is_answered() {
        let goal = Goal::Start { bottom: 50 };
        let mut search = asked(goal, seen(1, 1));
        assert_eq!(
            search.settle(found(6, 1, vec![m(5, 0)]), seen(1, 1)),
            Settle::Wait
        );
        let Settle::Show(hits, shown) = search.settle(found(7, 1, vec![m(5, 0)]), seen(1, 1))
        else {
            panic!()
        };
        assert_eq!((hits.active, shown), (Some(0), Some(m(5, 0))));
        // Steps go from it without asking while the screen stands still.
        assert_eq!(search.answered_at, Some((1, 1)));
        assert_eq!(search.settle(None, seen(1, 1)), Settle::Wait);
    }

    #[test]
    fn an_answer_waits_for_the_screen_it_is_numbered_for() {
        let goal = Goal::Start { bottom: 50 };
        let mut search = asked(goal, seen(1, 1));
        // Numbered anew (a resize) before the frame showing it came.
        assert_eq!(
            search.settle(found(7, 2, vec![m(5, 0)]), seen(1, 1)),
            Settle::Wait
        );
        assert_eq!(search.settle(None, seen(2, 1)), Settle::Wait);
        assert!(matches!(search.settle(None, seen(3, 2)), Settle::Show(..)));
        // Output came between the asking and the answer: steps ask again.
        assert_eq!(search.answered_at, None);
    }

    #[test]
    fn an_answer_for_a_screen_gone_is_asked_for_again() {
        let goal = Goal::Step {
            older: true,
            from: Some((5, 0)),
        };
        let mut search = asked(goal, seen(1, 1));
        assert_eq!(
            search.settle(found(7, 1, vec![m(5, 0)]), seen(2, 2)),
            Settle::Ask(goal, Vec::new())
        );
        // Matches the screen has been numbered anew under are kept, asked
        // for again once.
        let mut search = Search {
            hits: Some(Hits {
                history_gen: 1,
                matches: vec![m(5, 0)],
                active: Some(0),
            }),
            ..Search::default()
        };
        let keep = Goal::Keep { from: Some((5, 0)) };
        assert_eq!(search.settle(None, seen(1, 1)), Settle::Wait);
        assert_eq!(
            search.settle(None, seen(2, 2)),
            Settle::Ask(keep, Vec::new())
        );
        assert_eq!(search.reattached(), Some((keep, Vec::new())));
        assert_eq!(asked(goal, None).reattached(), Some((goal, Vec::new())));
    }

    #[test]
    fn steps_pressed_while_waiting_go_in_turn_from_where_the_answer_lands() {
        let ms = vec![m(5, 0), m(5, 9), m(40, 2), m(90, 0)];
        let mut search = asked(Goal::Start { bottom: 50 }, seen(1, 1));
        // Two older steps and one newer: from the match at line 40, to
        // (5, 9), to (5, 0), and back to (5, 9).
        search.pending.as_mut().unwrap().then = vec![true, true, false];
        let Settle::Show(hits, shown) = search.settle(found(7, 1, ms), seen(1, 1)) else {
            panic!()
        };
        assert_eq!((hits.active, shown), (Some(1), Some(m(5, 9))));
    }

    #[test]
    fn an_error_is_shown_whatever_the_screen() {
        let mut search = asked(Goal::Start { bottom: 0 }, seen(1, 1));
        let error = Some(Found {
            id: 7,
            history_gen: 9,
            error: Some("bad".into()),
            ..Found::default()
        });
        assert!(matches!(search.settle(error, seen(1, 1)), Settle::Show(..)));
        assert_eq!(search.error.as_deref(), Some("bad"));
        assert_eq!(search.settle(None, seen(2, 1)), Settle::Wait);
    }
}
