//! The Status bar section's list of what stands in the bar: a line for each
//! of Chasm's own parts and of the programs in the `statusbar` folder, those
//! at the bar's left, those at its right and those not in it. A line has a
//! switch and moves by dragging; a program's also says how its item looks
//! now and how the program is doing, and has a menu.
//!
//! Programs run while something holds [`Topic::StatusBar`], so the page
//! holds it only while the section shows.

use std::collections::HashMap;
use std::time::Duration;

use chasm_client::View;
use chasm_config::{BarEntry, BarLayout, BarMove, BarPart, BarSide};
use chasm_model::status_bar::words;
use chasm_protocol::{
    ActResult, Action, AppConfig, StatusItemAct, StatusItemRow, StatusItemState, Topic,
};
use chasm_ui::fade::Hover;
use chasm_ui::menu::{MenuItem, MenuTrigger as _, anchored_menu, menu_panel};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, FontWeight, Global, IntoElement, RenderOnce,
    Rgba, SharedString, Stateful, Subscription, Task, Window, canvas, div, prelude::*,
};

use super::{Away, SettingsEvent, SettingsPage, button, lock_reason, problem, stop, toggle};
use crate::dev_control::maybe_target;
use crate::icons::{Icon, icon};
use crate::status_bar::label;
use crate::status_bar::pieces::{PictureView, Place};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Lease, SyncHub};

/// The settings the list writes.
pub(super) const KEYS: &[&str] = &["status_bar.left", "status_bar.right"];

const ABOUT: &str = "Small programs that show anything you like in the status bar: whether a server is up, how full a disk is, how far a long job has come. An agent can write one for you.";

const EXAMPLE: &str = "For example: “Show in the status bar whether buildbox is on, with its CPU.”";

/// What the section keeps while it shows.
#[derive(Default)]
pub(super) struct Items {
    lease: Option<(Lease, Subscription)>,
    /// Every item, once chasmd has said which there are.
    lines: Option<Vec<Line>>,
    /// Each item's picture, and its words.
    pictures: HashMap<String, (Entity<PictureView>, String)>,
    /// The item whose menu is open.
    pub(super) menu: Option<String>,
    /// Why chasmd last refused to restart or remove an item, by its file.
    refused: HashMap<String, String>,
    /// Draws the section again when a time in it reads differently.
    tick: Option<Task<()>>,
}

/// An item, without its picture, which its view draws by itself.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    file: String,
    name: String,
    path: String,
    state: StatusItemState,
    warnings: Vec<String>,
}

impl Line {
    fn of(row: &StatusItemRow) -> Self {
        Self {
            file: row.file.clone(),
            name: row.name().to_owned(),
            path: row.path.clone(),
            state: row.state.clone(),
            warnings: row.warnings.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pick {
    Open,
    Restart,
    Remove,
}

/// How an item's program is doing: "Running for 3 h", "Runs again in 40 s".
fn state_words(state: &StatusItemState, now: i64) -> String {
    match state {
        StatusItemState::Running { since_ms } => match (now - since_ms).max(0) / 60_000 {
            0 => "Running".to_owned(),
            m @ 1..60 => format!("Running for {m} min"),
            m @ 60..2880 => format!("Running for {} h", m / 60),
            m => format!("Running for {} days", m / 1440),
        },
        StatusItemState::Waiting { again_ms } => match (again_ms - now + 999).div_euclid(1000) {
            ..=0 => "Runs again now".to_owned(),
            s => format!("Runs again in {s} s"),
        },
        StatusItemState::Failed { error, .. } => format!("Failed: {error}"),
        StatusItemState::Off {} => "Off".to_owned(),
    }
}

/// How long until what [`state_words`] says of `states` changes by itself.
fn changes_in(states: impl Iterator<Item = StatusItemState>, now: i64) -> Option<Duration> {
    states
        .filter_map(|state| match state {
            StatusItemState::Running { since_ms } => {
                Some(60_000 - (now - since_ms).rem_euclid(60_000))
            }
            StatusItemState::Waiting { again_ms } if again_ms > now => {
                Some((again_ms - now - 1).rem_euclid(1000) + 1)
            }
            _ => None,
        })
        .min()
        .map(|ms| Duration::from_millis(ms.unsigned_abs()))
}

/// What one of Chasm's own parts shows.
fn about(part: BarPart) -> &'static str {
    match part {
        BarPart::Connection => "The connection to chasmd. A lost one always shows.",
        BarPart::Agents => "How many agents are live",
        BarPart::Memory => "What Chasm and its agents use",
        BarPart::PullRequest => "The pull request of the worktree you are in",
        BarPart::Update => "Shows when there is a new version",
        BarPart::Usage => "How much of each provider's plan is used",
    }
}

/// Where `entry` goes when it takes the place `at` on `side`, counted
/// without it.
fn to_place(layout: &BarLayout, entry: &BarEntry, side: BarSide, at: usize) -> BarMove {
    let mut others = layout.side(side).iter().filter(|e| *e != entry);
    BarMove::To {
        side,
        before: others.nth(at).cloned(),
    }
}

/// Where a step up, or down, takes the entry at `at` on `side`: to its
/// neighbour's place, and from the end of a side into the other.
fn step(layout: &BarLayout, side: BarSide, at: usize, down: bool) -> Option<BarMove> {
    let entry = &layout.side(side)[at];
    let to = |side, at| Some(to_place(layout, entry, side, at));
    match (side, down) {
        (_, false) if at > 0 => to(side, at - 1),
        (_, true) if at + 1 < layout.side(side).len() => to(side, at + 1),
        (BarSide::Left, true) => to(BarSide::Right, 0),
        (BarSide::Right, false) => to(BarSide::Left, layout.left.len()),
        _ => None,
    }
}

/// A line while it is dragged to another place.
#[derive(Clone)]
struct EntryDrag(BarEntry);

/// The moves the user has made that the config may not say yet, in their
/// order. One is on its way at a time, as chasmd may finish two in either
/// order. Kept apart from the page, which may close before that.
#[derive(Default)]
struct Moves {
    all: Vec<(BarEntry, BarMove)>,
    /// How many of them chasmd has made.
    made: usize,
    sending: bool,
    refused: HashMap<BarEntry, String>,
}

struct GlobalMoves(Entity<Moves>);

impl Global for GlobalMoves {}

/// How long after chasmd did what it was asked the config may still say
/// otherwise.
pub(crate) const SETTLE: Duration = Duration::from_secs(3);

impl Moves {
    fn global(cx: &mut App) -> Entity<Self> {
        if let Some(global) = cx.try_global::<GlobalMoves>() {
            return global.0.clone();
        }
        let moves = cx.new(|_| Self::default());
        cx.set_global(GlobalMoves(moves.clone()));
        moves
    }

    fn read(cx: &App) -> Option<&Self> {
        (cx.try_global::<GlobalMoves>()).map(|global| global.0.read(cx))
    }

    /// `layout`, the config's, with the user's moves. One it has already is
    /// made again to no effect.
    fn over(&self, layout: &BarLayout) -> BarLayout {
        (self.all.iter()).fold(layout.clone(), |layout, (entry, to)| {
            layout.moved(entry, to)
        })
    }

    fn make(&mut self, entry: BarEntry, to: BarMove, cx: &mut Context<Self>) {
        self.refused.remove(&entry);
        self.all.push((entry, to));
        if !self.sending {
            self.send(cx);
        }
        cx.notify();
    }

    /// Sends the first chasmd hasn't made.
    fn send(&mut self, cx: &mut Context<Self>) {
        let Some((entry, to)) = self.all.get(self.made).cloned() else {
            return;
        };
        self.sending = true;
        let this = cx.weak_entity();
        SyncHub::global(cx).update(cx, |hub, _| {
            let action = Action::ArrangeStatusBar { entry, to };
            hub.act_then(action, this, |this, _, result, cx| {
                this.answered(result, cx)
            })
        });
    }

    fn answered(&mut self, result: ActResult, cx: &mut Context<Self>) {
        self.sending = false;
        match result {
            ActResult::Rejected { reason } => {
                let (entry, _) = self.all.remove(self.made);
                let why = crate::actions::draft::describe(&reason);
                self.refused.insert(entry, why);
            }
            ActResult::Done { .. } => self.made += 1,
        }
        self.send(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |this, cx| this.settle(cx));
        })
        .detach();
        cx.notify();
    }

    /// Lets go of the moves once chasmd has made them all.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.made == self.all.len() && self.made > 0 {
            self.all.clear();
            self.made = 0;
            cx.notify();
        }
    }
}

/// One line of text, cut with an ellipsis where it doesn't fit; what was
/// cut, or `more`, then shows in a tooltip.
#[derive(IntoElement)]
pub(crate) struct Cut {
    id: SharedString,
    text: SharedString,
    more: Option<SharedString>,
}

impl Cut {
    pub(crate) fn new(id: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            // Shaped as one line, which a line break can't be.
            text: text.into().replace(['\n', '\r'], " ").into(),
            more: None,
        }
    }

    /// Shows `more` in the tooltip whether or not the text fits.
    pub(crate) fn more(mut self, more: Option<impl Into<SharedString>>) -> Self {
        self.more = more.map(Into::into);
        self
    }
}

impl RenderOnce for Cut {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cut = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let tip = (self.more).or_else(|| cut.read(cx).then(|| self.text.clone()));
        let text = self.text.clone();
        div()
            .id(self.id)
            .relative()
            .min_w_0()
            .max_w_full()
            .truncate()
            .child(self.text)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let style = window.text_style();
                        let size = style.font_size.to_pixels(window.rem_size());
                        let run = style.to_run(text.len());
                        let line = (window.text_system()).shape_line(text, size, &[run], None);
                        // Layout rounds a line's width to whole pixels.
                        let over = line.width > bounds.size.width + gpui::px(1.);
                        if *cut.read(cx) != over {
                            cut.update(cx, |cut, cx| {
                                *cut = over;
                                cx.notify();
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full()
                .top_0()
                .left_0(),
            )
            .when_some(tip, |d, tip| {
                d.tooltip(move |_, cx| crate::tooltip::text(tip.clone(), cx))
            })
    }
}

/// An item's picture on a piece of the status bar. One wider than the room
/// ends in an ellipsis, and its words show in a tooltip.
#[derive(IntoElement)]
pub(crate) struct OnTheBar {
    id: SharedString,
    picture: Entity<PictureView>,
    words: SharedString,
}

impl OnTheBar {
    pub(crate) fn new(
        id: impl Into<SharedString>,
        picture: Entity<PictureView>,
        words: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            picture,
            words: words.into(),
        }
    }
}

/// The room beside a picture on its piece of the bar.
const BESIDE: f32 = 8.;

impl RenderOnce for OnTheBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let cut = window.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let is_cut = *cut.read(cx);
        let words = self.words;
        let measure = canvas(
            move |bounds, window, cx| {
                // The mask is the piece's, inside its edge.
                let room = window.content_mask().bounds.right()
                    - style::r(BESIDE).to_pixels(window.rem_size());
                let over = bounds.right() > room + gpui::px(1.);
                if *cut.read(cx) != over {
                    cut.update(cx, |cut, cx| {
                        *cut = over;
                        cx.notify();
                    });
                }
            },
            |_, _, _, _| {},
        );
        div()
            .id(self.id)
            .relative()
            .min_w_0()
            .max_w_full()
            .h(style::height::H26)
            .px(style::r(BESIDE))
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(style::radius::R6)
            .border_1()
            .border_color(style::border())
            .bg(style::panel())
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(self.picture)
                    .child(measure.absolute().size_full().top_0().left_0()),
            )
            .when(is_cut, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .right_0()
                        .h_full()
                        .px(style::r(5.))
                        .flex()
                        .items_center()
                        .bg(style::panel())
                        .ty(style::ty::CAPTION)
                        .text_color(style::muted())
                        .child("…"),
                )
                .when(!words.is_empty(), |d| {
                    d.tooltip(move |_, cx| crate::tooltip::text(words.clone(), cx))
                })
            })
    }
}

impl SettingsPage {
    /// Starts following the items as the section comes to show, and stops
    /// as it goes.
    pub(super) fn show_items(&mut self, shown: bool, cx: &mut Context<Self>) {
        if !shown {
            self.items = Items::default();
            return;
        }
        if self.items.lease.is_some() {
            return;
        }
        let lease = (self.hub).update(cx, |hub, cx| hub.acquire(Topic::StatusBar {}, cx));
        let follow = cx.observe(lease.cell(), |this, _, cx| this.read_items(cx));
        self.items.lease = Some((lease, follow));
        let moves = Moves::global(cx);
        if self.follows_moves.is_none() {
            self.follows_moves = Some(cx.observe(&moves, |_, _, cx| cx.notify()));
        }
        self.read_items(cx);
    }

    /// Takes the items as chasmd has them now. An item that only looks
    /// different is drawn again by its own view.
    fn read_items(&mut self, cx: &mut Context<Self>) {
        let hub = self.hub.clone();
        let rows: Option<Vec<StatusItemRow>> = {
            let hub = hub.read(cx);
            let view = (self.items.lease.as_ref()).and_then(|(lease, _)| hub.view(lease));
            match view {
                Some((View::StatusBar(rows), _)) => Some(rows.values().cloned().collect()),
                _ => None,
            }
        };
        // Away, chasmd's last word stays.
        let Some(rows) = rows else { return };
        for row in &rows {
            match &row.picture {
                Some(picture) => {
                    let faint = matches!(row.state, StatusItemState::Failed { .. });
                    let (view, said) = (self.items.pictures.entry(row.file.clone()))
                        .or_insert_with(|| {
                            (cx.new(|cx| PictureView::new(Place::Bar, cx)), String::new())
                        });
                    *said = words(&picture.bar);
                    view.update(cx, |view, cx| view.show(&picture.bar, faint, cx));
                }
                None => {
                    self.items.pictures.remove(&row.file);
                }
            }
        }
        let has = |file: &str| rows.iter().any(|row| row.file == file);
        self.items.pictures.retain(|file, _| has(file));
        self.items.refused.retain(|file, _| has(file));
        self.items.menu.take_if(|file| !has(file));
        let lines: Vec<Line> = rows.iter().map(Line::of).collect();
        if self.items.lines.as_ref() != Some(&lines) {
            self.items.lines = Some(lines);
            self.tick_items(cx);
            cx.notify();
        }
    }

    /// Draws the section again when the first time in it changes.
    fn tick_items(&mut self, cx: &mut Context<Self>) {
        let states = (self.items.lines.iter().flatten()).map(|line| line.state.clone());
        let next = changes_in(states, crate::sidebar::now_ms());
        self.items.tick = next.map(|next| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(next).await;
                let _ = this.update(cx, |this, cx| {
                    this.tick_items(cx);
                    cx.notify();
                });
            })
        });
    }

    fn pick_for_item(&mut self, line: &Line, pick: Pick, cx: &mut Context<Self>) {
        self.items.menu = None;
        self.items.refused.remove(&line.file);
        cx.notify();
        let act = match pick {
            Pick::Open => return cx.emit(SettingsEvent::OpenProgram(line.path.clone())),
            Pick::Restart => StatusItemAct::Restart {},
            Pick::Remove => StatusItemAct::Remove {},
        };
        let file = line.file.clone();
        let action = Action::StatusItem {
            file: file.clone(),
            act,
        };
        let this = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(action, this, move |this, _, result, cx| {
                match (result, pick) {
                    (ActResult::Rejected { reason }, _) => {
                        let why = crate::actions::draft::describe(&reason);
                        let what = match pick {
                            Pick::Remove => "Not removed",
                            _ => "Not restarted",
                        };
                        this.items.refused.insert(file, format!("{what}: {why}"));
                    }
                    (ActResult::Done { .. }, Pick::Remove) => {
                        cx.emit(SettingsEvent::ProgramRemoved(file))
                    }
                    (ActResult::Done { .. }, _) => {}
                }
                cx.notify();
            })
        });
    }

    /// Takes in a config that may say what the user has moved.
    pub(super) fn bar_settled(cx: &mut Context<Self>) {
        if cx.has_global::<GlobalMoves>() {
            Moves::global(cx).update(cx, |moves, cx| moves.settle(cx));
        }
    }

    /// What is in the bar and what could be, with the way to get more.
    pub(super) fn status_bar(
        &self,
        config: &AppConfig,
        away: Option<Away>,
        cx: &Context<Self>,
    ) -> Div {
        let moves = Moves::read(cx);
        let layout =
            moves.map_or_else(|| config.status_bar.clone(), |m| m.over(&config.status_bar));
        let settings = |key: &&str| config.settings.iter().find(|s| s.key == **key);
        let locked = (KEYS.iter().filter_map(settings))
            .find_map(|setting| lock_reason(away, setting))
            .or_else(|| {
                away.map(|away| match away {
                    Away::Daemon => "chasmd isn't connected.",
                    Away::File => "config.yaml doesn't read. Fix the file first.",
                })
            });
        let page = Page {
            layout: &layout,
            locked,
            away,
        };
        let programs = self.items.lines.iter().flatten();
        let unlisted: Vec<BarEntry> = (BarPart::ALL.into_iter().map(BarEntry::Part))
            .chain(programs.map(|line| BarEntry::Program(line.file.clone())))
            .filter(|entry| !layout.has(entry))
            .collect();
        let side = |side: BarSide, title| {
            let entries = layout.side(side);
            let lines = entries.iter().enumerate();
            let lines = lines.map(|(at, entry)| self.bar_line(entry, Some((side, at)), &page, cx));
            div()
                .flex()
                .flex_col()
                .child(self.bar_heading(title, Some(side), &page, cx))
                .children(lines)
        };
        let card = div()
            .flex()
            .flex_col()
            .rounded(style::radius::R8)
            .border_1()
            .border_color(style::border())
            .bg(style::panel_low())
            .child(side(BarSide::Left, "LEFT"))
            .child(
                side(BarSide::Right, "RIGHT")
                    .border_t_1()
                    .border_color(style::border()),
            )
            .when(!unlisted.is_empty(), |d| {
                let lines = unlisted.iter().map(|e| self.bar_line(e, None, &page, cx));
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .border_t_1()
                        .border_color(style::border())
                        .child(self.bar_heading("NOT IN THE BAR", None, &page, cx))
                        .children(lines),
                )
            });
        // The settings the file sets or has wrong, each with its place in
        // the file and Reset.
        let written = KEYS.iter().filter_map(|&key| {
            let setting = config.settings.iter().find(|s| s.key == key)?;
            let resets = lock_reason(away, setting).is_none();
            let loud = !self.quiet(key, setting, config);
            loud.then(|| self.key_line(key, setting, config, resets, cx))
        });
        let note = |text: String| {
            div()
                .ty(style::ty::CAPTION)
                .text_color(style::fail())
                .child(SharedString::from(text))
        };
        let problems = KEYS.iter().filter_map(|&key| {
            let d = problem(&config.diagnostics, key)?;
            Some(note(match d.line {
                Some(line) => format!("Line {line}: {}", d.message),
                None => d.message.clone(),
            }))
        });
        let refused = KEYS.iter().filter_map(|&key| {
            let why = self.refused_for(key)?;
            Some(note(format!("Not written: {why}")))
        });
        let own = (self.items.lines.as_ref()).map(|lines| self.own_items(lines.is_empty(), cx));
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .pb(style::r(10.))
                    .max_w(style::r(520.))
                    .ty(style::ty::LABEL)
                    .text_color(style::muted())
                    .child("What stands at either end of the bar, in this order. Drag to reorder."),
            )
            .child(card)
            .child(
                div()
                    .pt(style::r(6.))
                    .flex()
                    .flex_col()
                    .gap(style::r(3.))
                    .children(written)
                    .children(problems)
                    .children(refused),
            )
            .children(own)
    }

    /// How to get an item of one's own, and what that is for one who has
    /// `none`.
    fn own_items(&self, none: bool, cx: &Context<Self>) -> Div {
        let ask = button("settings-item-ask", "Ask an agent")
            .debug_selector(|| "settings-item-ask".to_owned())
            .on_click(
                cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(SettingsEvent::AskForStatusItem)),
            );
        div()
            .pt(style::r(10.))
            .pb(style::r(14.))
            .flex()
            .flex_col()
            .gap(style::r(10.))
            .when(none, |d| {
                d.child(
                    div()
                        .max_w(style::r(520.))
                        .flex()
                        .flex_col()
                        .gap(style::r(6.))
                        .ty(style::ty::LABEL)
                        .text_color(style::muted())
                        .child(
                            div()
                                .ty(style::ty::UI)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(style::text())
                                .child("Add something of your own"),
                        )
                        .child(ABOUT)
                        .child(EXAMPLE),
                )
            })
            .child(self.hold("status-ask", div().flex().child(ask), cx))
    }

    /// The heading over the lines of `side`, or over those not in the bar.
    /// A line dropped on it goes first there, or out of the bar.
    fn bar_heading(
        &self,
        title: &'static str,
        side: Option<BarSide>,
        page: &Page,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let layout = page.layout.clone();
        let empty = side.is_some_and(|side| layout.side(side).is_empty());
        div()
            .id(title)
            .h(style::r(26.))
            .px(style::r(10.))
            .flex()
            .items_center()
            .gap(style::r(8.))
            .whitespace_nowrap()
            .ty(style::ty::MICRO)
            .text_color(style::faint())
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .when(empty, |d| d.child("Nothing"))
            .when(page.locked.is_none(), |d| {
                d.drag_over::<EntryDrag>(|s, _, _, _| s.bg(style::hover()))
                    .on_drop(cx.listener(move |_, drag: &EntryDrag, _, cx| {
                        let to = match side {
                            Some(side) => to_place(&layout, &drag.0, side, 0),
                            None => BarMove::Hide {},
                        };
                        make(&drag.0, to, cx);
                    }))
            })
    }

    /// The line of `entry`, which has the `place` in the bar.
    fn bar_line(
        &self,
        entry: &BarEntry,
        place: Option<(BarSide, usize)>,
        page: &Page,
        cx: &Context<Self>,
    ) -> AnyElement {
        let name = entry.to_string();
        let on = place.is_some();
        let locked = page.locked;
        let group = SharedString::from(format!("settings-bar-{name}"));
        let line = (entry.program())
            .and_then(|file| (self.items.lines.iter().flatten()).find(|l| l.file == file));
        let flips = entry.clone();
        let switch = toggle(&format!("bar-switch-{name}"), on, locked.is_some())
            .when_some(locked, |d, why| {
                d.tooltip(move |_, cx| crate::tooltip::text(why, cx))
            })
            .when(locked.is_none(), |d| {
                d.on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    let to = match on {
                        true => BarMove::Hide {},
                        false => BarMove::Show { side: None },
                    };
                    make(&flips, to, cx);
                }))
            });
        let away = page.away == Some(Away::Daemon);
        let drag = EntryDrag(entry.clone());
        let (onto, layout) = (entry.clone(), page.layout.clone());
        self.hold(&group, div().id(group.clone()), cx)
            .debug_selector({
                let group = group.clone();
                move || group.to_string()
            })
            .children(maybe_target(|| group.clone()))
            .group(group.clone())
            .relative()
            .py(style::r(8.))
            .pl(style::r(4.))
            .pr(style::r(10.))
            .flex()
            .items_start()
            .gap(style::r(8.))
            .border_t_1()
            .border_color(style::border())
            .child(Hover::probe(group.clone()))
            .child(self.mover(&name, place, page, &group, cx))
            .child(self.bar_line_about(entry, line, on, cx))
            .child(
                div()
                    .flex_none()
                    .h(style::r(24.))
                    .flex()
                    .items_center()
                    .gap(style::r(8.))
                    .children(line.map(|line| self.item_menu(line, on, away, cx)))
                    .child(switch),
            )
            .when(locked.is_none(), |d| {
                d.cursor_grab()
                    .on_drag(drag, |drag, _, _, cx| {
                        cx.new(|_| crate::sidebar::DragChip(label(&drag.0).into()))
                    })
                    .drag_over::<EntryDrag>(|s, _, _, _| s.bg(style::hover()))
                    .on_drop(cx.listener(move |_, drag: &EntryDrag, _, cx| {
                        if drag.0 == onto {
                            return;
                        }
                        let to = match place {
                            Some((side, at)) => to_place(&layout, &drag.0, side, at),
                            None => BarMove::Hide {},
                        };
                        make(&drag.0, to, cx);
                    }))
            })
            .into_any_element()
    }

    /// A line's grip, and in its place while the pointer is on the line,
    /// buttons that move it a place up or down.
    fn mover(
        &self,
        name: &str,
        place: Option<(BarSide, usize)>,
        page: &Page,
        group: &SharedString,
        cx: &Context<Self>,
    ) -> Div {
        let place = place.filter(|_| page.locked.is_none());
        let button = |down: bool| {
            let moved = place.and_then(|(side, at)| {
                let to = step(page.layout, side, at, down)?;
                Some((page.layout.side(side)[at].clone(), to))
            });
            let Some((entry, to)) = moved else {
                return div().h(style::r(12.)).into_any_element();
            };
            let (dir, tip, glyph) = match down {
                false => ("up", "Move up", Icon::ChevronUp),
                true => ("down", "Move down", Icon::ChevronDown),
            };
            let id = format!("settings-bar-{dir}-{name}");
            let selector = id.clone();
            let button = div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || selector.clone())
                .relative()
                .children(maybe_target(|| id))
                .w(style::r(18.))
                .h(style::r(12.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .cursor_pointer()
                .hover(|s| s.bg(style::hover()))
                .tooltip(move |_, cx| crate::tooltip::text(tip, cx))
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    make(&entry, to.clone(), cx);
                }))
                .child(icon(glyph, style::icon::I12).text_color(style::muted()));
            Hover::revealed(button, group).into_any_element()
        };
        div()
            .relative()
            .flex_none()
            .w(style::r(18.))
            .h(style::r(24.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(page.locked.is_some(), |d| d.invisible())
                    .when(place.is_some(), |d| {
                        d.group_hover(group.clone(), |s| s.invisible())
                    })
                    .child(icon(Icon::Grip, style::icon::I12).text_color(style::faint())),
            )
            .child(button(false))
            .child(button(true))
    }

    /// What a line says of `entry`: its name and what it is, or for a
    /// program, whose `line` is there unless its file is gone, how it does.
    fn bar_line_about(
        &self,
        entry: &BarEntry,
        line: Option<&Line>,
        on: bool,
        cx: &Context<Self>,
    ) -> Div {
        let key = entry.to_string();
        let note = |at: String, tone: Rgba, text: String| {
            div()
                .max_w_full()
                .min_w_0()
                .ty(style::ty::CAPTION)
                .text_color(tone)
                .child(Cut::new(format!("settings-status-{at}-{key}"), text))
        };
        let (tone, words, more) = match (entry, line) {
            (BarEntry::Part(part), _) => (style::muted(), about(*part).to_owned(), None),
            (_, Some(line)) => {
                let words = state_words(&line.state, crate::sidebar::now_ms());
                match &line.state {
                    StatusItemState::Failed { error, stderr, .. } => {
                        let more = stderr.as_ref().map(|stderr| format!("{error}\n{stderr}"));
                        (style::fail(), words, more)
                    }
                    // One switched on a moment ago.
                    StatusItemState::Off {} if on => (style::muted(), String::new(), None),
                    _ => (style::muted(), words, None),
                }
            }
            (_, None) if self.items.lines.is_none() => (style::muted(), String::new(), None),
            (_, None) => {
                let gone = format!("There is no {} in the statusbar folder", entry_file(entry));
                (style::fail(), gone, None)
            }
        };
        let file = entry.program().unwrap_or_default();
        let refused = (Moves::read(cx).and_then(|moves| moves.refused.get(entry)))
            .map(|why| format!("Not changed: {why}"))
            .or_else(|| self.items.refused.get(file).cloned());
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_start()
            .gap(style::r(4.))
            .child(
                div()
                    .max_w_full()
                    .min_h(style::r(24.))
                    .flex()
                    // What it says goes below a name it doesn't fit beside.
                    .flex_wrap()
                    .items_center()
                    .gap_x(style::r(8.))
                    .child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .ty(style::ty::UI)
                            .text_color(if on { style::text() } else { style::muted() })
                            .child(Cut::new(
                                format!("settings-status-name-{key}"),
                                label(entry),
                            )),
                    )
                    .child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .ty_beside(style::ty::LABEL, style::ty::UI, cx)
                            .text_color(tone)
                            .child(
                                Cut::new(format!("settings-status-state-{key}"), words).more(more),
                            ),
                    ),
            )
            .children(self.items.pictures.get(file).map(|(picture, words)| {
                OnTheBar::new(
                    format!("settings-status-picture-{key}"),
                    picture.clone(),
                    words.clone(),
                )
            }))
            .children(line.map(|line| {
                let warnings = line.warnings.iter().enumerate();
                div().max_w_full().children(warnings.map(|(at, warning)| {
                    note(format!("warning-{at}"), style::wait(), warning.clone())
                }))
            }))
            .children(refused.map(|why| note("refused".to_owned(), style::fail(), why)))
    }

    /// The button at the end of an item's line and the menu it opens.
    fn item_menu(&self, line: &Line, on: bool, away: bool, cx: &Context<Self>) -> Div {
        let open = self.items.menu.as_ref() == Some(&line.file);
        let owner = (cx.entity_id(), "status-item", line.file.clone());
        let id = format!("settings-item-menu-{}", line.file);
        let focus = self.handle(&id, cx).tab_stop(true);
        let menu = open.then(|| {
            let items = [
                MenuItem::action("Open program", Pick::Open),
                MenuItem::action("Restart", Pick::Restart).enabled(on && !away),
                MenuItem::separator(),
                MenuItem::action("Remove", Pick::Remove)
                    .enabled(!away)
                    .danger(true),
            ];
            let (this, dismiss) = (cx.entity().downgrade(), cx.entity().downgrade());
            let (back, line) = (focus.clone(), line.clone());
            let returns = focus.clone();
            anchored_menu(
                menu_panel(
                    &items,
                    move |pick: Pick, window, cx| {
                        let _ = this.update(cx, |this, cx| {
                            window.focus(&back, cx);
                            this.pick_for_item(&line, pick, cx);
                        });
                    },
                    move |window, cx| {
                        let _ = dismiss.update(cx, |this, cx| {
                            window.focus(&returns, cx);
                            this.items.menu = None;
                            cx.notify();
                        });
                    },
                )
                .owner(owner.clone()),
            )
            .anchor(gpui::Anchor::TopRight)
            .offset_y(style::r(4.))
        });
        let opens = line.file.clone();
        let (name, selector) = (id.clone(), id.clone());
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id(SharedString::from(id))
                    .debug_selector(move || selector.clone())
                    .map(stop)
                    .track_focus(&focus)
                    .relative()
                    .children(maybe_target(|| name))
                    .size(style::r(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(style::radius::R5)
                    .cursor_pointer()
                    .when(open, |d| d.bg(style::sel()))
                    .hover(|s| s.bg(style::hover()))
                    .child(icon(Icon::More, style::icon::I14).text_color(style::muted()))
                    .on_menu_click(
                        owner,
                        cx.listener(move |this, _, _, cx| {
                            this.items.menu = match this.items.menu.take() {
                                Some(open) if open == opens => None,
                                _ => Some(opens.clone()),
                            };
                            cx.notify();
                        }),
                    ),
            )
            .children(menu.map(|m| div().absolute().bottom_0().right_0().child(m)))
    }
}

/// What every line of the list goes by.
struct Page<'a> {
    /// What is in the bar, the user's last moves among it.
    layout: &'a BarLayout,
    /// Why it can't be changed.
    locked: Option<&'static str>,
    away: Option<Away>,
}

/// Makes a move of the user's.
fn make(entry: &BarEntry, to: BarMove, cx: &mut Context<SettingsPage>) {
    let entry = entry.clone();
    Moves::global(cx).update(cx, |moves, cx| moves.make(entry, to, cx));
}

fn entry_file(entry: &BarEntry) -> &str {
    entry.program().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use chasm_client::Event;
    use chasm_protocol::{Rejection, Row as WireRow, ServerMsg, SubId, TopicSnapshot};
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::super::Section;
    use super::super::tests::publish_config;
    use super::*;

    #[test]
    fn a_programs_state_reads_in_words() {
        let min = 60_000;
        let running = |ms| state_words(&StatusItemState::Running { since_ms: 0 }, ms);
        assert_eq!(running(20_000), "Running");
        assert_eq!(running(5 * min), "Running for 5 min");
        assert_eq!(running(200 * min), "Running for 3 h");
        assert_eq!(running(3 * 1440 * min), "Running for 3 days");
        let waiting = |ms| state_words(&StatusItemState::Waiting { again_ms: ms }, 0);
        assert_eq!(waiting(39_500), "Runs again in 40 s");
        assert_eq!(waiting(0), "Runs again now");
        // Nothing to count, nothing to wake up for.
        let next = |state| changes_in([state].into_iter(), 0).map(|d| d.as_millis());
        assert_eq!(
            next(StatusItemState::Waiting { again_ms: 39_500 }),
            Some(500)
        );
        assert_eq!(
            next(StatusItemState::Running { since_ms: -1000 }),
            Some(59_000)
        );
        assert_eq!(next(StatusItemState::Off {}), None);
        assert_eq!(next(StatusItemState::Waiting { again_ms: 0 }), None);
    }

    fn publish(
        hub: &Entity<SyncHub>,
        sub: u32,
        items: &[(&str, StatusItemState)],
        cx: &mut VisualTestContext,
    ) {
        let rows = (items.iter())
            .map(|(file, state)| {
                WireRow::StatusItem(Box::new(StatusItemRow {
                    file: (*file).to_owned(),
                    path: format!("/Users/me/.config/chasm/statusbar/{file}"),
                    state: state.clone(),
                    picture: None,
                    printed_ms: None,
                    warnings: Vec::new(),
                }))
            })
            .collect();
        hub.update(cx, |hub, cx| {
            let handle = hub.handle(&Topic::StatusBar {}).unwrap();
            let sub = SubId(sub);
            let events = vec![
                Event::Resubscribed { handle, sub },
                Event::Topic {
                    handle,
                    msg: ServerMsg::Snapshot {
                        sub,
                        seq: 0,
                        body: TopicSnapshot::StatusBar { rows },
                    },
                },
            ];
            hub.apply_events(events, cx);
        });
        cx.run_until_parked();
    }

    fn shown(
        cx: &mut TestAppContext,
    ) -> (
        Entity<SettingsPage>,
        Entity<SyncHub>,
        &mut VisualTestContext,
    ) {
        cx.update(|cx| {
            chasm_ui::theme::init(cx);
            chasm_ui::menu::init(cx);
            SyncHub::init_offline(cx);
            super::super::init(cx);
        });
        let hub = cx.update(|cx| SyncHub::global(cx));
        let (page, cx) =
            cx.add_window_view(|window, cx| SettingsPage::new(hub.clone(), window, cx));
        publish_config(&hub, "", 1, cx);
        (page, hub, cx)
    }

    fn click(id: &'static str, cx: &mut VisualTestContext) {
        let at = cx.debug_bounds(id).expect(id).center();
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
    }

    /// What was asked of the item, in order.
    fn acts(hub: &Entity<SyncHub>, cx: &mut VisualTestContext) -> Vec<StatusItemAct> {
        hub.read_with(cx, |hub, _| {
            (hub.acted().iter())
                .filter_map(|(_, a)| match a {
                    Action::StatusItem { act, .. } => Some(act.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    fn answer(hub: &Entity<SyncHub>, result: ActResult, cx: &mut VisualTestContext) {
        hub.update(cx, |hub, cx| {
            let action_id = hub.acted().last().unwrap().0;
            hub.apply_events(vec![Event::Ack { action_id, result }], cx);
        });
        cx.run_until_parked();
    }

    const DONE: ActResult = ActResult::Done {
        created: None,
        draft_rev: None,
    };

    fn on() -> StatusItemState {
        StatusItemState::Running { since_ms: 0 }
    }

    #[gpui::test]
    fn the_items_are_held_only_while_their_section_shows(cx: &mut TestAppContext) {
        let (page, hub, cx) = shown(cx);
        let holders = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            hub.read_with(cx, |hub, _| hub.holders(&Topic::StatusBar {}))
        };
        assert_eq!(holders(cx), 0);
        page.update(cx, |page, cx| page.show(Section::StatusBar, cx));
        assert_eq!(holders(cx), 1);
        // How plan usage is drawn is set here, and an agent can be asked.
        publish(&hub, 900, &[], cx);
        assert!(
            cx.debug_bounds("settings-status_bar.usage.style-columns")
                .is_some()
        );
        assert!(cx.debug_bounds("settings-item-ask").is_some());
        page.update(cx, |page, cx| page.show(Section::Sidebar, cx));
        assert_eq!(holders(cx), 0);
    }

    const WITH_DISK: &str = "status_bar:\n  right: [disk.py, usage]\n";

    /// What was asked of the bar, in order.
    fn moves(hub: &Entity<SyncHub>, cx: &mut VisualTestContext) -> Vec<(String, BarMove)> {
        hub.read_with(cx, |hub, _| {
            (hub.acted().iter())
                .filter_map(|(_, a)| match a {
                    Action::ArrangeStatusBar { entry, to } => Some((entry.to_string(), to.clone())),
                    _ => None,
                })
                .collect()
        })
    }

    fn hide() -> BarMove {
        BarMove::Hide {}
    }

    fn show() -> BarMove {
        BarMove::Show { side: None }
    }

    /// Off and on again before chasmd has answered: one change is on its
    /// way at a time, and the last click is the last one sent, though the
    /// page closed meanwhile.
    #[gpui::test]
    fn quick_switching_ends_as_the_last_click_said(cx: &mut TestAppContext) {
        const SWITCH: &str = "settings-bar-switch-disk.py";
        let (page, hub, cx) = shown(cx);
        publish_config(&hub, WITH_DISK, 2, cx);
        page.update(cx, |page, cx| page.show(Section::StatusBar, cx));
        publish(&hub, 900, &[("disk.py", on())], cx);
        for _ in 0..2 {
            click(SWITCH, cx);
        }
        let disk = |to| ("disk.py".to_owned(), to);
        assert_eq!(moves(&hub, cx), [disk(hide())]);
        page.update(cx, |page, cx| page.show(Section::Sidebar, cx));
        answer(&hub, DONE, cx);
        assert_eq!(moves(&hub, cx), [disk(hide()), disk(show())]);
        answer(&hub, DONE, cx);
        assert_eq!(moves(&hub, cx).len(), 2);
    }

    /// The bar as the page shows it, the user's last moves among it.
    fn bar(page: &Entity<SettingsPage>, cx: &mut VisualTestContext) -> String {
        page.read_with(cx, |page, cx| {
            let config = &page.config(cx).unwrap().status_bar;
            let layout = Moves::read(cx).unwrap().over(config);
            let names =
                |side: &[BarEntry]| side.iter().map(BarEntry::to_string).collect::<Vec<_>>();
            format!(
                "{} | {}",
                names(&layout.left).join(" "),
                names(&layout.right).join(" ")
            )
        })
    }

    #[gpui::test]
    fn a_refused_move_goes_back_and_says_why(cx: &mut TestAppContext) {
        const SWITCH: &str = "settings-bar-switch-disk.py";
        let (page, hub, cx) = shown(cx);
        publish_config(&hub, "status_bar:\n  left: []\n  right: [disk.py]\n", 2, cx);
        page.update(cx, |page, cx| page.show(Section::StatusBar, cx));
        publish(&hub, 900, &[("disk.py", on())], cx);
        click(SWITCH, cx);
        assert_eq!(bar(&page, cx), " | ");
        let reason = Rejection::CannotWriteConfig {
            reason: "the file is read-only".into(),
        };
        answer(&hub, ActResult::Rejected { reason }, cx);
        assert_eq!(bar(&page, cx), " | disk.py");
        let refused = |cx: &mut VisualTestContext| {
            let disk = BarEntry::Program("disk.py".into());
            cx.update(|_, cx| Moves::read(cx).unwrap().refused.get(&disk).cloned())
        };
        assert!(refused(cx).unwrap().contains("the file is read-only"));
        // The next click starts over, and holds until the config agrees.
        click(SWITCH, cx);
        answer(&hub, DONE, cx);
        assert_eq!((bar(&page, cx).as_str(), refused(cx)), (" | ", None));
        publish_config(&hub, "status_bar:\n  left: []\n  right: []\n", 3, cx);
        assert!(cx.update(|_, cx| Moves::read(cx).unwrap().all.is_empty()));
        assert_eq!(bar(&page, cx), " | ");
    }

    #[test]
    fn a_line_steps_through_both_sides() {
        let entry = |name: &str| name.parse::<BarEntry>().unwrap();
        let layout = BarLayout {
            left: vec![entry("agents"), entry("a.sh")],
            right: vec![entry("usage")],
        };
        let stepped = |side, at, down| {
            let to = step(&layout, side, at, down)?;
            let next = layout.moved(&layout.side(side)[at], &to);
            let names =
                |side: &[BarEntry]| side.iter().map(BarEntry::to_string).collect::<Vec<_>>();
            Some(format!(
                "{} | {}",
                names(&next.left).join(" "),
                names(&next.right).join(" ")
            ))
        };
        use BarSide::{Left, Right};
        for (side, at, down, want) in [
            (Left, 0, false, None),
            (Left, 0, true, Some("a.sh agents | usage")),
            (Left, 1, false, Some("a.sh agents | usage")),
            (Left, 1, true, Some("agents | a.sh usage")),
            (Right, 0, false, Some("agents a.sh usage | ")),
            (Right, 0, true, None),
        ] {
            assert_eq!(
                stepped(side, at, down).as_deref(),
                want,
                "{side:?} {at} {down}"
            );
        }
    }

    #[gpui::test]
    fn a_line_dragged_onto_another_takes_its_place(cx: &mut TestAppContext) {
        let (page, hub, cx) = shown(cx);
        publish_config(
            &hub,
            "status_bar:\n  left: [agents, a.sh]\n  right: [usage]\n",
            2,
            cx,
        );
        page.update(cx, |page, cx| page.show(Section::StatusBar, cx));
        publish(&hub, 900, &[("a.sh", on())], cx);
        let mut drag = |from: &'static str, to: &'static str| {
            let [from, to] = [from, to].map(|id| {
                let line = cx.debug_bounds(id).expect(id);
                gpui::point(line.left() + gpui::px(60.), line.top() + gpui::px(12.))
            });
            cx.simulate_mouse_down(from, gpui::MouseButton::Left, Modifiers::default());
            for at in [from + gpui::point(gpui::px(6.), gpui::px(6.)), to] {
                cx.simulate_mouse_move(at, gpui::MouseButton::Left, Modifiers::default());
            }
            cx.simulate_mouse_up(to, gpui::MouseButton::Left, Modifiers::default());
            cx.run_until_parked();
            bar(&page, cx)
        };
        const AGENTS: &str = "settings-bar-agents";
        const DISK: &str = "settings-bar-a.sh";
        const USAGE: &str = "settings-bar-usage";
        assert_eq!(drag(AGENTS, DISK), "a.sh agents | usage");
        assert_eq!(drag(DISK, USAGE), "agents | a.sh usage");
        // Onto one that isn't in the bar.
        assert_eq!(drag(USAGE, "settings-bar-memory"), "agents | a.sh");
    }

    /// Tab and Return reach an item's menu, and Escape closes the menu
    /// before the page.
    #[gpui::test]
    fn the_menu_works_from_the_keyboard(cx: &mut TestAppContext) {
        let (page, hub, cx) = shown(cx);
        publish_config(&hub, WITH_DISK, 2, cx);
        page.update_in(cx, |page, window, cx| {
            page.show(Section::StatusBar, cx);
            window.focus(&page.focus, cx);
        });
        publish(&hub, 900, &[("disk.py", on())], cx);
        let on_menu = |cx: &mut VisualTestContext| {
            page.update_in(cx, |page, window, cx| {
                page.handle("settings-item-menu-disk.py", cx)
                    .is_focused(window)
            })
        };
        for _ in 0..40 {
            if on_menu(cx) {
                break;
            }
            cx.simulate_keystrokes("tab");
        }
        assert!(on_menu(cx));
        let press = |key: &'static str, cx: &mut VisualTestContext| {
            let keystroke = gpui::Keystroke::parse(key).unwrap();
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
            cx.run_until_parked();
        };
        let open = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.items.menu.is_some());
        press("enter", cx);
        assert!(open(cx));
        press("escape", cx);
        assert!(!open(cx) && on_menu(cx));
        press("enter", cx);
        // Open program, Restart.
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        assert_eq!(acts(&hub, cx), [StatusItemAct::Restart {}]);
    }
}
