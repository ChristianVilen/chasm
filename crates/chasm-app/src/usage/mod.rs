//! Usage: what used up the plan, in the main area. One tab for each agent
//! and one for all of them, each with the weekly limit, the tokens by day,
//! week or month
//! and the chats that used the most.
//!
//! The page asks chasmd for a [`UsageReport`] as the tab or range changes and
//! every while it is open. A report asked for before shows until the newer
//! one comes. What it adds up to is worked out in [`figures`] and drawn in
//! [`draw`]. The shell opens the chat chosen ([`UsageEvent`]).

mod draw;
pub mod figures;
mod tip;

pub(crate) use draw::at as local_time;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use chasm_protocol::{
    FetchBody, FetchError, FetchId, FetchReq, Harness, HarnessUsage, Key, Row, UsageQuery,
    UsageRange, UsageReport,
};
use chrono::{Datelike as _, Local};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, ScrollHandle,
    SharedString, Task, Window, actions,
};

use crate::chooser::{Confirm, Dismiss, Next, Previous};
use crate::harness;
use crate::sidebar::{self, SidebarModel};
use crate::style;
use crate::sync::{Fetched, SyncHub};
use figures::{ChatKey, Figures, Of, Opens, Split, figures};

/// How often the figures are asked for again, and while older sessions are
/// still being read.
const REFRESH: Duration = Duration::from_secs(15);
const READING: Duration = Duration::from_secs(2);
/// The days whose starts a report gets: those of the longest range that is
/// counted in days, which is more than two weeks of the limit.
const DAYS: u32 = 90;
/// How many months back the chart of all time can go. What is older counts
/// in the first.
const MONTHS: u32 = 120;
/// Chats shown at first, and with each "Show more".
const CHATS: usize = 10;
const MORE_CHATS: usize = 30;
/// Workers shown under a lead until all are asked for.
const WORKERS: usize = 5;

actions!(
    usage,
    [NextTab, PreviousTab, Expand, FocusNext, FocusPrevious]
);

pub const KEY_CONTEXT: &str = "Usage";

pub fn init(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", Next, ctx),
        KeyBinding::new("ctrl-n", Next, ctx),
        KeyBinding::new("up", Previous, ctx),
        KeyBinding::new("ctrl-p", Previous, ctx),
        KeyBinding::new("right", NextTab, ctx),
        KeyBinding::new("left", PreviousTab, ctx),
        KeyBinding::new("enter", Confirm, ctx),
        KeyBinding::new("space", Expand, ctx),
        KeyBinding::new("escape", Dismiss, ctx),
        KeyBinding::new("tab", FocusNext, ctx),
        KeyBinding::new("shift-tab", FocusPrevious, ctx),
    ]);
}

pub enum UsageEvent {
    /// Asks to show a chat.
    Open(ChatKey),
    Close,
}

type FetchFn = Box<dyn Fn(FetchReq, &mut Context<UsagePage>) -> FetchId>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Range {
    Week,
    LastWeek,
    SevenDays,
    ThirtyDays,
    NinetyDays,
    All,
}

/// How long a bar of the chart is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bar {
    Day,
    Week,
    Month,
}

impl Range {
    fn label(self) -> &'static str {
        match self {
            Self::Week => "This limit week",
            Self::LastWeek => "Last limit week",
            Self::SevenDays => "Last 7 days",
            Self::ThirtyDays => "Last 30 days",
            Self::NinetyDays => "Last 90 days",
            Self::All => "All time",
        }
    }

    fn request(self) -> UsageRange {
        match self {
            Self::Week => UsageRange::LimitWeek {},
            Self::LastWeek => UsageRange::LastLimitWeek {},
            Self::SevenDays => UsageRange::Days { days: 7 },
            Self::ThirtyDays => UsageRange::Days { days: 30 },
            Self::NinetyDays => UsageRange::Days { days: DAYS },
            Self::All => UsageRange::All {},
        }
    }

    /// It is about as long as a week of the limit, and which one depends on
    /// the tab.
    fn is_week(self) -> bool {
        matches!(self, Self::Week | Self::LastWeek | Self::SevenDays)
    }

    fn bar(self) -> Bar {
        match self {
            Self::NinetyDays => Bar::Week,
            Self::All => Bar::Month,
            _ => Bar::Day,
        }
    }
}

/// What a report is of: an agent's use, or everyone's, in a range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Asked {
    tab: Option<Harness>,
    range: Range,
}

/// What is on screen.
struct Drawn {
    asked: Asked,
    split: Split,
    report: Rc<UsageReport>,
    figures: Rc<Figures>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Menu {
    Range,
    Workers,
}

/// A line of the chats the keyboard can be on.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Line {
    Chat(ChatKey),
    /// What a lead used itself, under it.
    Own(ChatKey),
    Worker(ChatKey, ChatKey),
    /// The rest of a lead's workers.
    MoreWorkers(ChatKey),
    MoreChats,
}

/// The chart's colour of everything it has shown.
#[derive(Default)]
struct Slots(HashMap<Of, usize>);

impl Slots {
    /// Gives each of `shown` a colour none of the others has, the one it had
    /// before if there was one.
    fn assign<'a>(&mut self, shown: impl Iterator<Item = &'a Of>) {
        let shown: Vec<&Of> = shown.filter(|of| **of != Of::Rest).collect();
        let mut taken: Vec<usize> = Vec::new();
        let mut new = Vec::new();
        for of in shown {
            let slot = match of {
                Of::Agent(harness) => Some(agent_slot(*harness)),
                of => self.0.get(of).copied(),
            };
            match slot.filter(|s| !taken.contains(s)) {
                Some(slot) => {
                    taken.push(slot);
                    self.0.insert(of.clone(), slot);
                }
                None => new.push(of),
            }
        }
        for of in new {
            // One nothing has had yet, else one that isn't on screen.
            let free = |used: &dyn Fn(usize) -> bool| {
                (0..chasm_ui::scheme::ChartScheme::SERIES).find(|s| !used(*s))
            };
            let slot = free(&|s| taken.contains(&s) || self.0.values().any(|v| *v == s))
                .or_else(|| free(&|s| taken.contains(&s)));
            let slot = slot.unwrap_or(0);
            taken.push(slot);
            self.0.insert(of.clone(), slot);
        }
    }

    fn color(&self, of: &Of) -> gpui::Rgba {
        style::chart(match of {
            Of::Rest => None,
            of => self.0.get(of).copied(),
        })
    }
}

fn agent_slot(harness: Harness) -> usize {
    match harness {
        Harness::Codex => 0,
        Harness::Claude => 1,
        Harness::Agy => 2,
        Harness::OpenCode => 3,
        Harness::Pi => 6,
    }
}

/// The machine whose usage the page shows, where the window has several.
#[derive(Clone, Debug, PartialEq)]
pub struct Machine {
    pub name: SharedString,
    pub connected: bool,
}

pub struct UsagePage {
    machine: Option<Machine>,
    fetch: FetchFn,
    model: Rc<SidebarModel>,
    /// The plans' limits, as the status bar has them.
    limits: Vec<HarnessUsage>,
    profile: Option<String>,
    tab: Option<Harness>,
    /// The user or the shell chose the tab, so it stays.
    chosen: bool,
    range: Range,
    split: Split,
    workers_with_lead: bool,
    menu: Option<Menu>,
    req: Option<(FetchId, Asked)>,
    /// The latest report of each tab and range, to show it again at once.
    reports: HashMap<Asked, Rc<UsageReport>>,
    drawn: Option<Drawn>,
    error: Option<String>,
    slots: Slots,
    /// Leads whose workers show; `true` for all of them.
    open: HashMap<ChatKey, bool>,
    chats: usize,
    selected: Option<Line>,
    /// The selected line scrolls into view in the next frame.
    reveal: Rc<Cell<bool>>,
    /// The page's width as last drawn, in design px.
    width: Rc<Cell<f32>>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    refresh: Option<Task<()>>,
}

impl EventEmitter<UsageEvent> for UsagePage {}

impl Focusable for UsagePage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl UsagePage {
    /// The usage of `profile`'s sessions, at `tab`'s if one is given.
    pub fn new(
        hub: Entity<SyncHub>,
        model: Rc<SidebarModel>,
        profile: Option<String>,
        tab: Option<Harness>,
        cx: &mut Context<Self>,
    ) -> Self {
        let limits = limits(hub.read(cx));
        let fetch: FetchFn = Box::new(move |what, cx| {
            let me = cx.weak_entity();
            hub.update(cx, |hub, _| hub.fetch_to(what, me, Self::fetched))
        });
        Self::with_fetch(fetch, model, limits, profile, tab, cx)
    }

    fn with_fetch(
        fetch: FetchFn,
        model: Rc<SidebarModel>,
        limits: Vec<HarnessUsage>,
        profile: Option<String>,
        tab: Option<Harness>,
        cx: &mut Context<Self>,
    ) -> Self {
        style::observe_theme_colors(cx).detach();
        let chosen = tab.is_some();
        let tab = tab.or_else(|| {
            TABS.into_iter()
                .find(|h| limits.iter().any(|u| u.harness == *h))
        });
        let mut page = Self {
            machine: None,
            fetch,
            model,
            limits,
            profile,
            tab,
            chosen,
            range: first_range(tab),
            split: first_split(tab),
            workers_with_lead: true,
            menu: None,
            req: None,
            reports: HashMap::new(),
            drawn: None,
            error: None,
            slots: Slots::default(),
            open: HashMap::new(),
            chats: CHATS,
            selected: None,
            reveal: Rc::default(),
            width: Rc::default(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            refresh: None,
        };
        page.ask(cx);
        page
    }

    /// Follows the sidebar's names and the plans' limits.
    pub fn set_model(
        &mut self,
        hub: &Entity<SyncHub>,
        model: Rc<SidebarModel>,
        profile: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.limits = limits(hub.read(cx));
        let renamed = !Rc::ptr_eq(&model, &self.model);
        self.model = model;
        if self.profile != profile {
            self.profile = profile;
            self.reports.clear();
            self.ask(cx);
        }
        if renamed {
            self.work_out();
        }
        cx.notify();
    }

    pub fn set_machine(&mut self, machine: Option<Machine>, cx: &mut Context<Self>) {
        if self.machine != machine {
            self.machine = machine;
            cx.notify();
        }
    }

    /// Shows `harness`'s use since its limit last reset.
    pub fn show(&mut self, harness: Harness, cx: &mut Context<Self>) {
        self.range = first_range(Some(harness));
        self.pick_tab(Some(harness), cx);
    }

    /// The agents that have a tab, in order.
    fn tabs(&self) -> Vec<Harness> {
        (TABS.into_iter())
            .filter(|h| {
                self.tab == Some(*h)
                    || harness::availability(&self.model.harnesses, *h).ready()
                    || self.limits.iter().any(|u| u.harness == *h)
            })
            .collect()
    }

    fn pick_tab(&mut self, tab: Option<Harness>, cx: &mut Context<Self>) {
        self.chosen = true;
        self.menu = None;
        if self.tab != tab {
            self.tab = tab;
            if self.range.is_week() {
                self.range = first_range(tab);
            }
            self.split = match (tab, self.split) {
                (None, _) => Split::Agent,
                (_, Split::Agent) => Split::Project,
                (_, split) => split,
            };
            self.selected = None;
            self.chats = CHATS;
            self.scroll.set_offset(gpui::Point::default());
        }
        self.ask(cx);
        cx.notify();
    }

    fn step_tab(&mut self, by: isize, cx: &mut Context<Self>) {
        let tabs: Vec<Option<Harness>> = self.tabs().into_iter().map(Some).chain([None]).collect();
        let at = tabs.iter().position(|t| *t == self.tab).unwrap_or(0) as isize;
        let to = (at + by).clamp(0, tabs.len() as isize - 1);
        if to != at {
            self.pick_tab(tabs[to as usize], cx);
        }
    }

    fn pick_range(&mut self, range: Range, cx: &mut Context<Self>) {
        self.menu = None;
        self.range = range;
        self.chats = CHATS;
        self.ask(cx);
        cx.notify();
    }

    fn pick_split(&mut self, split: Split, cx: &mut Context<Self>) {
        self.split = split;
        // A report on its way takes it up as it comes.
        if self
            .req
            .as_ref()
            .is_none_or(|(_, asked)| Some(*asked) == self.shown())
        {
            self.work_out();
        }
        cx.notify();
    }

    fn pick_workers(&mut self, with_lead: bool, cx: &mut Context<Self>) {
        self.menu = None;
        self.workers_with_lead = with_lead;
        self.chats = CHATS;
        self.selected = None;
        self.work_out();
        cx.notify();
    }

    fn shown(&self) -> Option<Asked> {
        self.drawn.as_ref().map(|d| d.asked)
    }

    /// Asks for what the tab and range say, showing the last report of the
    /// same until it comes.
    fn ask(&mut self, cx: &mut Context<Self>) {
        self.refresh = None;
        let asked = Asked {
            tab: self.tab,
            range: self.range,
        };
        if self.shown() != Some(asked)
            && let Some(report) = self.reports.get(&asked).cloned()
        {
            self.draw(asked, report);
        }
        let now = sidebar::local_now();
        let query = UsageQuery {
            profile: self.profile.clone(),
            harness: self.tab,
            range: self.range.request(),
            midnights: midnights(now),
            bars: match self.range.bar() {
                Bar::Day => Vec::new(),
                Bar::Week => weeks(now),
                Bar::Month => months(now),
            },
        };
        self.req = Some(((self.fetch)(FetchReq::Usage { query }, cx), asked));
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        let Some((_, asked)) = self.req.take_if(|(id, _)| *id == fetched.req) else {
            return;
        };
        match &fetched.body {
            Ok(FetchBody::Usage { report }) => {
                self.error = None;
                let report = Rc::new((**report).clone());
                // Without a limit known, the first tab is of an agent that
                // was used.
                if !self.chosen {
                    self.chosen = true;
                    if self.tab.is_none()
                        && let Some(first) = TABS
                            .into_iter()
                            .find(|h| report.chats.iter().any(|c| c.harness == *h))
                    {
                        return self.show(first, cx);
                    }
                }
                // It was offered before.
                if asked.range == Range::LastWeek && !report.last_week {
                    return self.pick_range(Range::Week, cx);
                }
                self.reports.insert(asked, report.clone());
                self.draw(asked, report);
            }
            // chasmd went away, or a later one is on its way: what shows
            // stays, and is asked again.
            Err(FetchError::Superseded {}) => {}
            Err(FetchError::Internal { message }) => self.error = Some(message.clone()),
            Err(FetchError::NotFound {} | FetchError::Unsupported {}) => {
                self.error = Some("chasmd can't tell".into())
            }
            Err(FetchError::InvalidInput { message }) => self.error = Some(message.clone()),
            Ok(other) => self.error = Some(format!("unexpected answer {other:?}")),
        }
        let reading = (self.drawn.as_ref()).is_some_and(|d| d.report.reading.is_some());
        let wait = if reading { READING } else { REFRESH };
        self.refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| this.ask(cx));
        }));
        cx.notify();
    }

    fn draw(&mut self, asked: Asked, report: Rc<UsageReport>) {
        self.drawn = Some(Drawn {
            asked,
            split: self.split,
            report,
            figures: Rc::default(),
        });
        self.work_out();
    }

    /// Works out the figures of the report shown.
    fn work_out(&mut self) {
        let Some(drawn) = &mut self.drawn else {
            return;
        };
        drawn.split = self.split;
        let model = &self.model;
        let title = |title: &str| {
            chasm_model::with_session_titles(title, |id| model.agent(id).map(|a| a.title.clone()))
        };
        let new = figures(
            &drawn.report,
            model,
            drawn.split,
            self.workers_with_lead,
            title,
        );
        self.slots.assign(new.series.iter().map(|s| &s.of));
        drawn.figures = Rc::new(new);
        if let Some(line) = &self.selected
            && !self.lines().contains(line)
        {
            self.selected = None;
        }
    }

    /// The lines of the chats, as they show.
    fn lines(&self) -> Vec<Line> {
        let mut out = Vec::new();
        let Some(drawn) = &self.drawn else {
            return out;
        };
        let chats = &drawn.figures.chats;
        for led in chats.iter().take(self.chats) {
            let key = &led.chat.key;
            out.push(Line::Chat(key.clone()));
            let Some(all) = self.open.get(key).filter(|_| !led.workers.is_empty()) else {
                continue;
            };
            if !led.chat.sum.is_empty() {
                out.push(Line::Own(key.clone()));
            }
            let shown = if *all { led.workers.len() } else { WORKERS };
            let workers = led.workers.iter().take(shown);
            out.extend(workers.map(|w| Line::Worker(key.clone(), w.key.clone())));
            if led.workers.len() > shown {
                out.push(Line::MoreWorkers(key.clone()));
            }
        }
        if chats.len() > self.chats {
            out.push(Line::MoreChats);
        }
        out
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let lines = self.lines();
        let at = (self.selected.as_ref()).and_then(|s| lines.iter().position(|l| l == s));
        let to = match (at, by > 0) {
            (None, true) => Some(0),
            (None, false) => None,
            // Above the first is the top of the page.
            (Some(0), false) => None,
            (Some(at), _) => Some((at as isize + by).clamp(0, lines.len() as isize - 1) as usize),
        };
        match to {
            Some(to) => {
                self.selected = lines.get(to).cloned();
                self.reveal.set(true);
            }
            None => {
                self.selected = None;
                self.scroll.set_offset(gpui::Point::default());
            }
        }
        cx.notify();
    }

    fn act(&mut self, line: Line, cx: &mut Context<Self>) {
        match line {
            Line::Chat(key) | Line::Own(key) | Line::Worker(_, key) => {
                if self.opens(&key) {
                    cx.emit(UsageEvent::Open(key))
                }
            }
            Line::MoreWorkers(lead) => {
                self.keep_place(&Line::MoreWorkers(lead.clone()), |this| {
                    this.open.insert(lead, true);
                });
                cx.notify();
            }
            Line::MoreChats => {
                self.keep_place(&Line::MoreChats, |this| this.chats += MORE_CHATS);
                cx.notify();
            }
        }
    }

    /// The chat shown as `key` can be opened.
    fn opens(&self, key: &ChatKey) -> bool {
        (self.drawn.iter())
            .flat_map(|d| &d.figures.chats)
            .flat_map(|led| std::iter::once(&led.chat).chain(&led.workers))
            .any(|chat| chat.key == *key && chat.opens == Opens::Yes)
    }

    /// Has `change` put more lines where `line` is; the first of them is
    /// selected if `line` was.
    fn keep_place(&mut self, line: &Line, change: impl FnOnce(&mut Self)) {
        let at = self.lines().iter().position(|l| l == line);
        change(self);
        if self.selected.as_ref() == Some(line)
            && let Some(at) = at
        {
            self.selected = self.lines().get(at).cloned();
        }
    }

    /// Shows or hides the workers of the lead `line` is of.
    fn toggle(&mut self, line: &Line, cx: &mut Context<Self>) {
        let (Line::Chat(lead) | Line::Own(lead) | Line::Worker(lead, _) | Line::MoreWorkers(lead)) =
            line
        else {
            return;
        };
        let leads = (self.drawn.iter())
            .flat_map(|d| &d.figures.chats)
            .any(|l| l.chat.key == *lead && !l.workers.is_empty());
        if !leads {
            return;
        }
        if self.open.remove(lead).is_none() {
            self.open.insert(lead.clone(), false);
        }
        if self.selected.is_some() {
            self.selected = Some(Line::Chat(lead.clone()));
            self.reveal.set(true);
        }
        cx.notify();
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A control the keyboard is on takes the key itself.
        if !self.focus.is_focused(window) {
            return cx.propagate();
        }
        if let Some(line) = self.selected.clone() {
            self.act(line, cx);
        }
    }

    fn expand(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return cx.propagate();
        }
        if let Some(line) = self.selected.clone() {
            self.toggle(&line, cx);
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        match self.menu.take() {
            Some(_) => cx.notify(),
            None => cx.emit(UsageEvent::Close),
        }
    }
}

/// The agents' tabs, in order.
const TABS: [Harness; 5] = [
    Harness::Claude,
    Harness::Codex,
    Harness::Agy,
    Harness::Pi,
    Harness::OpenCode,
];

/// The range a tab starts with: only Claude's page goes by weeks of its
/// limit.
fn first_range(tab: Option<Harness>) -> Range {
    match tab {
        Some(Harness::Claude) => Range::Week,
        _ => Range::SevenDays,
    }
}

fn first_split(tab: Option<Harness>) -> Split {
    match tab {
        Some(_) => Split::Project,
        None => Split::Agent,
    }
}

fn limits(hub: &SyncHub) -> Vec<HarnessUsage> {
    match hub.index().and_then(|rows| rows.get(&Key::Daemon {})) {
        Some(Row::Daemon(daemon)) => daemon.usage.clone(),
        _ => Vec::new(),
    }
}

/// When each of the last days started where the user is, oldest first.
fn midnights(now: chrono::DateTime<Local>) -> Vec<i64> {
    let today = now.date_naive();
    (0..DAYS)
        .rev()
        .filter_map(|ago| today.checked_sub_days(chrono::Days::new(ago.into())))
        .filter_map(midnight)
        .collect()
}

/// When each week that has one of the last days started, oldest first. As
/// elsewhere in the app, they start on Mondays.
fn weeks(now: chrono::DateTime<Local>) -> Vec<i64> {
    let today = now.date_naive();
    let monday = today - chrono::Days::new(today.weekday().num_days_from_monday().into());
    (0..=DAYS.div_ceil(7))
        .rev()
        .filter_map(|ago| monday.checked_sub_days(chrono::Days::new(u64::from(ago) * 7)))
        .filter_map(midnight)
        .collect()
}

/// When each of the last months started, oldest first.
fn months(now: chrono::DateTime<Local>) -> Vec<i64> {
    let first = now.date_naive().with_day(1);
    (0..MONTHS)
        .rev()
        .filter_map(|ago| first?.checked_sub_months(chrono::Months::new(ago)))
        .filter_map(midnight)
        .collect()
}

/// When `day` starts where the user is: a clock change may skip midnight.
fn midnight(day: chrono::NaiveDate) -> Option<i64> {
    (0..4).find_map(|hour| {
        let at = day.and_hms_opt(hour, 0, 0)?.and_local_timezone(Local);
        at.earliest().map(|at| at.timestamp_millis())
    })
}

#[cfg(test)]
mod tests;
