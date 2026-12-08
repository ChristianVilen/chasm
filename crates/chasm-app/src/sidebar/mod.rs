//! The Focus sidebar: a card per worktree of each project, with a line
//! per agent and per tab of terminals, in the order of its tab strip;
//! folded projects in one line, and snoozed sessions apart.

pub mod close;
pub mod focus;
pub mod folds;
pub mod menu;
pub mod model;
pub mod peek;
pub mod traversal;
pub mod worktree_hover;

use chrono::TimeZone as _;
use focus::{AgentLine, Card, FocusModel, FocusProject, Line, LineKind};
use chasm_model::{Harness, InterruptReason, RunOutcome, SessionId, TerminalId};
use chasm_protocol::{
    AttentionRank, AttentionReason, Checks, Disposition, PrState, ProjectId, PullRequest, Review,
    SessionStatus, SnoozeUntil, StopState, TerminalLifecycle, WorktreeRef,
};
use chasm_ui::tip::Beside as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, MouseButton, MouseDownEvent, Pixels, Point, Rgba,
    SharedString, Stateful, Window, div, linear_color_stop, linear_gradient, prelude::*, px,
    relative,
};
use model::AgentRow;
pub use model::SidebarModel;

use crate::actions::focus::FocusOp;
use crate::icons::{Icon, icon, status_icon};
use crate::style;
use crate::style::Typed as _;
use crate::titlebar;
use crate::workspace::Selection;

/// The sidebar's width at the design's text size, in design px.
pub const WIDTH: f32 = 336.;

/// The most of the window's width a sidebar widened by a larger text size
/// takes.
const WINDOW_SHARE: f32 = 0.4;

/// The sidebar's width in design px, at `zoom` times the design's text
/// size in a window `window_px` wide. A larger text widens it, short of
/// [`WINDOW_SHARE`] of the window, but never draws it narrower than
/// [`WIDTH`] px, its width at the design's size; a smaller text narrows
/// it with the text.
pub fn width(zoom: f32, window_px: f32) -> f32 {
    let cap = (WINDOW_SHARE * window_px).max(WIDTH);
    (WIDTH * zoom).min(cap) / zoom
}

/// What a click in the sidebar asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum SidebarEvent {
    Select(Selection),
    /// A worktree's line: its last tab.
    SelectWorktree(WorktreeRef),
    /// A quiet worktree's line: a shell in it, as it has no tab.
    OpenQuiet(WorktreeRef),
    NewShell(WorktreeRef),
    CloseShell(TerminalId),
    ToggleFold(ProjectId),
    /// Shows or hides a project's quiet worktrees past the first few.
    ToggleQuiet(ProjectId),
    /// Shows or hides the snoozed sessions.
    ToggleSnoozed,
    /// Turns focus mode on or off, as ⌃F F.
    ToggleFocus,
    /// Turns focus mode off.
    ShowAllProjects,
    /// A new agent in a new tab, as ⌃F t.
    NewAgent,
    /// The picker of a project to open a shell in, as ⌃F ⌃O.
    OpenProject,
    /// The search of past sessions, as ⌘K.
    Search,
    /// The browser of past sessions in the main area.
    History,
    /// Snoozes, wakes, settles or restores the session.
    Act(SessionId, FocusOp),
    /// Opens a session menu at a point in the window.
    OpenMenu(menu::MenuTarget, Point<Pixels>),
}

/// What a shell did while it wasn't in view, the strongest last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    #[default]
    None,
    /// A command finished (OSC 133).
    Command,
    /// It rang its bell.
    Bell,
}

/// What the sidebar shows besides the model.
pub struct Props<'a> {
    pub loaded: bool,
    pub selected: Option<Selection>,
    /// The worktree in view.
    pub worktree: Option<&'a WorktreeRef>,
    /// Shells can be created and closed.
    pub can_act: bool,
    pub mark: &'a dyn Fn(TerminalId) -> Mark,
    /// What besides its row decides what a session's buttons offer.
    pub menu_ctx: &'a dyn Fn(SessionId) -> menu::MenuCtx,
    pub peek: &'a peek::Hooks,
    /// The sidebar's [`width`].
    pub width: f32,
    pub idle_stop: IdleStop,
    /// The runaways to show.
    pub chips: &'a crate::resources::Chips,
    /// The ports lines show.
    pub ports: &'a crate::resources::Ports,
    /// The lines of processes Chasm didn't start.
    pub strays: &'a crate::resources::Strays,
}

/// The window's top left, which the sidebar's first row holds.
pub struct TopRow<'a> {
    /// macOS hides the traffic lights, so the row needn't clear them.
    pub fullscreen: bool,
    /// Said faintly in the row, in debug builds.
    pub channel: Option<&'a str>,
    pub drag: &'a titlebar::Drag,
    /// Agents can be started.
    pub can_act: bool,
}

/// What a click in the sidebar does: [`SidebarEvent`]s go to it.
pub type OnEvent = std::rc::Rc<dyn Fn(SidebarEvent, &mut Window, &mut App)>;

struct Ctx<'a> {
    props: &'a Props<'a>,
    on_event: OnEvent,
    now_ms: i64,
}

/// A row of the sidebar's scrolling list, which draws only the rows in
/// view: a heading, or a part of what is under one, by its place in the
/// [`FocusModel`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Item {
    Heading(usize),
    /// A part of project `project`'s body, along its rail.
    Body {
        project: usize,
        part: Part,
        edge: Edge,
    },
    OtherHeading,
    /// The lines outside every project.
    Other,
    SnoozedHeading,
    /// The `n`th snoozed session, while they show.
    Snoozed {
        n: usize,
        edge: Edge,
    },
    /// What the list says while no project has live work: that nothing
    /// is open, and a way to open a project.
    Empty,
}

/// What of a project's body an [`Item::Body`] holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Card(usize),
    Quiet,
    /// A removed worktree processes Chasm didn't start still run in.
    Removed(usize),
    Elsewhere,
}

/// Where a part sits in its body, which spaces the first and last apart
/// from what is around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub first: bool,
    pub last: bool,
}

/// What a list row stands for, which stays while what is around it
/// changes: the list keeps the rows it has measured by it.
#[derive(Clone, Debug, PartialEq)]
pub enum ItemKey {
    Heading(ProjectId),
    Card(WorktreeRef),
    Quiet(ProjectId),
    Removed(WorktreeRef),
    Elsewhere(ProjectId),
    OtherHeading,
    Other,
    SnoozedHeading,
    Snoozed(SessionId),
    Empty,
}

/// The list's rows, in order, and what each stands for.
pub fn items(focus: &FocusModel) -> Vec<(ItemKey, Item)> {
    let mut items = Vec::new();
    let edges = |n: usize| {
        (0..n).map(move |k| Edge {
            first: k == 0,
            last: k + 1 == n,
        })
    };
    for (p, project) in focus.projects.iter().enumerate() {
        let id = &project.group.id;
        items.push((ItemKey::Heading(id.clone()), Item::Heading(p)));
        if project.folded {
            continue;
        }
        let mut parts: Vec<(ItemKey, Part)> = (project.cards.iter().enumerate())
            .map(|(k, c)| (ItemKey::Card(c.worktree.clone()), Part::Card(k)))
            .collect();
        if project.quiet_open || project.quiet_hidden > 0 {
            parts.push((ItemKey::Quiet(id.clone()), Part::Quiet));
        }
        for (k, gone) in project.removed.iter().enumerate() {
            parts.push((ItemKey::Removed(gone.worktree.clone()), Part::Removed(k)));
        }
        if !project.elsewhere.is_empty() {
            parts.push((ItemKey::Elsewhere(id.clone()), Part::Elsewhere));
        }
        let n = parts.len();
        for ((key, part), edge) in parts.into_iter().zip(edges(n)) {
            items.push((
                key,
                Item::Body {
                    project: p,
                    part,
                    edge,
                },
            ));
        }
    }
    if !focus.other.is_empty() {
        items.push((ItemKey::OtherHeading, Item::OtherHeading));
        items.push((ItemKey::Other, Item::Other));
    }
    // Snoozed sessions alone leave it empty: they are set aside.
    if items.is_empty() {
        items.push((ItemKey::Empty, Item::Empty));
    }
    if !focus.snoozed.is_empty() {
        items.push((ItemKey::SnoozedHeading, Item::SnoozedHeading));
        if focus.snoozed_open {
            let n = focus.snoozed.len();
            for ((k, row), edge) in focus.snoozed.iter().enumerate().zip(edges(n)) {
                items.push((ItemKey::Snoozed(row.id), Item::Snoozed { n: k, edge }));
            }
        }
    }
    items
}

/// The sidebar around its scrolling `list` of [`item`]s: the top row
/// and the search field over it, the undo toast and the History footer
/// under it.
pub fn render(
    focus: &FocusModel,
    top: &TopRow,
    list: AnyElement,
    undo: Option<AnyElement>,
    on_event: OnEvent,
    width: f32,
) -> Stateful<Div> {
    div()
        .id("sidebar")
        .w(style::r(width))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .bg(style::panel())
        .border_r_1()
        .border_color(style::border())
        .child(top_row(top, focus.focused, &on_event))
        .child(search_field(&on_event))
        .child(list)
        .children(undo)
        .child(footer(&focus.settled, &on_event))
}

/// What looks like a search field under the top row: it opens the search
/// of past sessions, as ⌘K does, which is where the typing goes.
fn search_field(on_event: &OnEvent) -> Stateful<Div> {
    let on_search = on_event.clone();
    div()
        .id("sidebar-search")
        .group("sidebar-search")
        .flex_none()
        .mt(style::r(10.))
        .mx(style::r(8.))
        .mb(style::r(8.))
        .h(style::r(30.))
        .pl(style::r(9.))
        .pr(style::r(6.))
        .flex()
        .items_center()
        .gap(style::r(8.))
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::border())
        .bg(style::bg())
        .ty(style::ty::UI)
        .text_color(style::faint())
        .cursor_text()
        .hover(|s| s.border_color(style::edge()))
        .on_click(move |_: &ClickEvent, window, cx| on_search(SidebarEvent::Search, window, cx))
        .child(icon(Icon::Search, style::icon::I13).text_color(style::faint()))
        .child(div().flex_1().min_w_0().truncate().child("Search sessions"))
        .child(crate::chat::ui::kbd("⌘K", crate::chat::ui::Cap::Outline))
}

/// The sidebar's foot: History, which browses past sessions,
/// and beside it the settled sessions to restore, while there are any.
fn footer(settled: &[&AgentRow], on_event: &OnEvent) -> Div {
    let on_history = on_event.clone();
    let history = div()
        .id("history")
        .group("history")
        .flex_1()
        .min_w_0()
        .h(style::r(28.))
        .flex()
        .items_center()
        .justify_center()
        .gap(style::r(8.))
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::border())
        .ty(style::ty::UI)
        .text_color(style::muted())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .tooltip_beside(|_, cx| {
            crate::tabs::tip("Past sessions of every agent; ⌘K searches them", cx)
        })
        .on_click(move |_: &ClickEvent, window, cx| on_history(SidebarEvent::History, window, cx))
        .child("History");
    div()
        .flex_none()
        .p(style::r(8.))
        .flex()
        .gap(style::r(6.))
        .border_t_1()
        .border_color(style::border())
        .child(history)
        .children((!settled.is_empty()).then(|| settled_button(settled, on_event)))
}

/// How the list holding [`item`]s is spaced in the sidebar.
pub fn list_style<E: Styled>(list: E) -> E {
    list.flex_1()
        .min_h_0()
        .px(style::r(8.))
        .pt(style::r(2.))
        .pb(style::r(12.))
}

/// Row `item` of the list.
pub fn item(
    focus: &FocusModel,
    item: Item,
    props: &Props,
    on_event: OnEvent,
    now_ms: i64,
    window: &Window,
) -> AnyElement {
    let cx = Ctx {
        props,
        on_event,
        now_ms,
    };
    let cx = &cx;
    // A column, so the margins of what it holds count in its height, as
    // wide as the list: a row is laid out on its own, not in the list.
    let row = div().w_full().flex().flex_col();
    match item {
        Item::Heading(p) if focus.focused => {
            row.child(focused_heading(focus, &focus.projects[p], cx))
        }
        Item::Heading(p) => row.child(project_heading(&focus.projects[p], cx, window)),
        Item::Body {
            project: p,
            part,
            edge,
        } => {
            let project = &focus.projects[p];
            let part = match part {
                Part::Card(k) => card(&project.cards[k], cx).into_any_element(),
                Part::Quiet => match quiet_toggle(project, cx) {
                    Some(toggle) => toggle.into_any_element(),
                    None => div().into_any_element(),
                },
                Part::Removed(k) => removed_card(&project.removed[k], cx).into_any_element(),
                Part::Elsewhere => {
                    loose_card("elsewhere", &project.elsewhere, cx).into_any_element()
                }
            };
            row.child(body_part(edge).child(part))
        }
        Item::OtherHeading => row.child(heading("Other")),
        Item::Other => row.child(
            body_part(Edge {
                first: true,
                last: true,
            })
            .child(loose_card("outside projects", &focus.other, cx)),
        ),
        Item::SnoozedHeading => row.child(snoozed_heading(focus, cx)),
        Item::Snoozed { n, edge } => {
            row.child(body_part(edge).child(snoozed_row(focus, focus.snoozed[n], cx)))
        }
        Item::Empty if !props.loaded => row.child(
            div()
                .px(style::r(14.))
                .py(style::r(26.))
                .text_center()
                .ty(style::ty::UI)
                .text_color(style::faint())
                .child("Loading…"),
        ),
        Item::Empty => row.child(empty_state(props.can_act, &cx.on_event)),
    }
    .into_any_element()
}

/// The row at the window's top: the traffic lights, room for the profile
/// switcher, the focus toggle and the `+`. Its empty space moves the
/// window.
fn top_row(top: &TopRow, focused: bool, on_event: &OnEvent) -> Div {
    let inset = if top.fullscreen {
        titlebar::PLAIN_INSET
    } else {
        titlebar::LIGHTS_INSET
    };
    div()
        .flex_none()
        .h(px(titlebar::ROW_HEIGHT))
        .pr(style::r(9.))
        .flex()
        .items_center()
        .child(
            top.drag
                .area("sidebar-top")
                .flex_1()
                .min_w_0()
                .h_full()
                .pl(px(inset))
                .pr(style::r(8.))
                .flex()
                .items_center()
                .children(top.channel.map(|channel| {
                    div()
                        .min_w_0()
                        .truncate()
                        .ty(style::ty::LABEL)
                        .text_color(style::faint())
                        .child(SharedString::from(channel.to_owned()))
                })),
        )
        .child(focus_button(focused, on_event))
        .child(new_agent_button(top.can_act, on_event))
}

/// The top row's target, which lists only the current project, or every
/// project again; accented while on.
fn focus_button(focused: bool, on_event: &OnEvent) -> Stateful<Div> {
    let on_toggle = on_event.clone();
    let tip = if focused {
        "Show all projects (⌃F F)"
    } else {
        "Focus on this project (⌃F F)"
    };
    div()
        .id("focus-toggle")
        .group("focus-toggle")
        .flex_none()
        .mr(style::r(8.))
        .size(style::r(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R6)
        .cursor_pointer()
        .when(focused, |d| d.bg(style::alpha(style::accent(), 0.14)))
        .when(!focused, |d| d.hover(|s| s.bg(style::hover())))
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip, cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            on_toggle(SidebarEvent::ToggleFocus, window, cx)
        })
        .child(
            icon(Icon::Target, style::icon::I14)
                .text_color(if focused {
                    style::accent()
                } else {
                    style::faint()
                })
                .when(!focused, |i| {
                    i.group_hover("focus-toggle", |s| s.text_color(style::text()))
                }),
        )
}

/// The top row's `+`, a new agent in a tab of the worktree in view.
fn new_agent_button(can_act: bool, on_event: &OnEvent) -> Stateful<Div> {
    let on_new = on_event.clone();
    div()
        .id("new-agent")
        .group("new-agent")
        .flex_none()
        .size(style::r(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R6)
        .tooltip_beside(|_, cx| crate::tabs::tip("New agent (⌘T)", cx))
        .when(can_act, |d| {
            d.cursor_pointer().hover(|s| s.bg(style::hover())).on_click(
                move |_: &ClickEvent, window, cx| on_new(SidebarEvent::NewAgent, window, cx),
            )
        })
        .child(
            icon(Icon::Plus, style::icon::I14)
                .text_color(style::muted())
                .when(can_act, |i| {
                    i.group_hover("new-agent", |s| s.text_color(style::text()))
                }),
        )
}

/// What the list shows with no project open: a way to open one.
fn empty_state(can_act: bool, on_event: &OnEvent) -> Div {
    let on_open = on_event.clone();
    let key = |label: &'static str| {
        div()
            .min_w(style::r(16.))
            .h(style::r(16.))
            .px(style::r(4.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(style::radius::R4)
            .bg(style::wash())
            .text_color(style::text2())
            .ty(style::ty::MICRO.mono())
            .child(label)
    };
    div()
        .mx(style::r(18.))
        .pt(style::r(40.))
        .flex()
        .flex_col()
        .items_center()
        .gap(style::r(10.))
        .text_center()
        .child(
            div()
                .ty(style::ty::UI)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(style::text2())
                .child("Nothing open"),
        )
        .child(
            div()
                .ty(style::ty::LABEL)
                .text_color(style::faint())
                .child("Projects show here while they have agents or terminals."),
        )
        .child(
            div()
                .id("open-project")
                .mt(style::r(4.))
                .px(style::r(9.))
                .py(style::r(4.))
                .flex()
                .items_center()
                .gap(style::r(6.))
                .rounded(style::radius::R6)
                .border_1()
                .border_color(style::border())
                .ty(style::ty::LABEL)
                .text_color(style::text())
                .when(can_act, |d| {
                    d.cursor_pointer().hover(|s| s.bg(style::hover())).on_click(
                        move |_: &ClickEvent, window, cx| {
                            on_open(SidebarEvent::OpenProject, window, cx)
                        },
                    )
                })
                .child(icon(Icon::Repo, style::icon::I13).text_color(style::muted()))
                .child("Open project…")
                .child(
                    div()
                        .flex()
                        .gap(style::r(3.))
                        .child(key("⌃F"))
                        .child(key("⌃O")),
                ),
        )
}

/// The footer's button that opens the settled sessions, to restore one;
/// it tells of their stops chasmd hasn't seen through.
fn settled_button(rows: &[&AgentRow], on_event: &OnEvent) -> Stateful<Div> {
    let stop = rows
        .iter()
        .filter_map(|r| r.stop.as_ref())
        .map(menu::stop_tag)
        // A failed stop before one that is going on.
        .max_by_key(|(label, _)| *label == "stop failed");
    let on_open = on_event.clone();
    div()
        .id("settled")
        .group("settled")
        .flex_none()
        .h(style::r(28.))
        .px(style::r(10.))
        .flex()
        .items_center()
        .gap(style::r(7.))
        .rounded(style::radius::R7)
        .border_1()
        .border_color(style::border())
        .ty(style::ty::LABEL)
        .text_color(style::muted())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .tooltip_beside(|_, cx| crate::tabs::tip("Settled sessions, to restore one", cx))
        .on_click(move |event: &ClickEvent, window, cx| {
            let at = event.position();
            on_open(
                SidebarEvent::OpenMenu(menu::MenuTarget::Settled, at),
                window,
                cx,
            )
        })
        .child(
            icon(Icon::StatusDone, style::icon::I12)
                .text_color(style::faint())
                .group_hover("settled", |s| s.text_color(style::text())),
        )
        .child("Settled")
        .child(
            div()
                .ty(style::ty::MICRO.mono())
                .text_color(style::faint())
                .child(SharedString::from(rows.len().to_string())),
        )
        .children(stop.map(|(label, color)| time_label(label.to_owned(), color)))
}

/// The button in a session's hover strip that opens its menu, which
/// starts with its snoozes.
fn menu_button(id: SessionId, cx: &Ctx) -> Stateful<Div> {
    let on_open = cx.on_event.clone();
    row_button(
        SharedString::from(format!("menu-{id}")),
        Icon::Alarm,
        "Snooze",
    )
    .on_click(move |event: &ClickEvent, window, cx| {
        cx.stop_propagation();
        let at = event.position();
        on_open(
            SidebarEvent::OpenMenu(menu::MenuTarget::Session(id), at),
            window,
            cx,
        )
    })
}

/// A right click on a session's row opens its menu there.
fn on_right_click(row: Stateful<Div>, id: SessionId, cx: &Ctx) -> Stateful<Div> {
    if !cx.props.can_act {
        return row;
    }
    let on_open = cx.on_event.clone();
    row.on_mouse_down(
        MouseButton::Right,
        move |event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            on_open(
                SidebarEvent::OpenMenu(menu::MenuTarget::Session(id), event.position),
                window,
                cx,
            )
        },
    )
}

/// Now, by Chasm's clock, which a demo can hold still.
pub fn now_ms() -> i64 {
    chasm_core::clock::now_ms()
}

/// [`now_ms`] in the local time zone.
pub fn local_now() -> chrono::DateTime<chrono::Local> {
    chrono::DateTime::from_timestamp_millis(now_ms())
        .map_or_else(chrono::Local::now, |t| t.with_timezone(&chrono::Local))
}

/// How long ago `ms` was, briefly: now, 5m, 3h, 2d.
pub fn ago(ms: i64, now_ms: i64) -> String {
    let minutes = (now_ms - ms).max(0) / 60_000;
    match minutes {
        0 => "now".to_owned(),
        m if m < 60 => format!("{m}m"),
        m if m < 1440 => format!("{}h", m / 60),
        m => format!("{}d", m / 1440),
    }
}

fn heading(name: &str) -> Div {
    heading_frame().child(heading_name(name, style::text2(), FontWeight::SEMIBOLD))
}

fn heading_frame() -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .h(style::r(32.))
        .mt(style::r(4.))
        .pl(style::r(6.))
        .pr(style::r(8.))
}

fn heading_name(name: &str, color: Rgba, weight: FontWeight) -> Div {
    div()
        .flex_none()
        .max_w(relative(0.5))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .ty(style::ty::UI)
        .font_weight(weight)
        .text_color(color)
        .child(SharedString::from(name.to_owned()))
}

/// A 14 px square slot that centers a line's leading glyph, so titles
/// after glyphs of other sizes line up.
fn tic(child: impl IntoElement) -> Div {
    div()
        .flex_none()
        .size(style::r(14.))
        .flex()
        .items_center()
        .justify_center()
        .child(child)
}

/// The width of the heading's content in a sidebar `width` wide: less
/// its border, the list's sides and the heading's own.
fn heading_room(width: f32) -> f32 {
    width - 1. - 16. - 6. - 8.
}
/// A pip's side, and the gap between pips.
const PIP: f32 = 20.;
const PIP_GAP: f32 = 3.;
/// The "+N" marker's sides.
const MORE_PAD: f32 = 3.;

/// What a folded project's heading sums up at its end.
enum HeadingSummary {
    /// The agents that need the user, a button.
    NeedsYou(usize),
    Text(String, Rgba),
}

/// Which of a folded heading's pips show in `room` px: as many as fit
/// beside the "+N" for those left out, `marker(N)` px wide, the
/// `required` ones first and then the others in order. The "+N" shows
/// even when nothing else fits.
pub fn fit_pips(required: &[bool], room: f32, marker: impl Fn(usize) -> f32) -> Vec<bool> {
    let n = required.len();
    let width = |k: usize| match k {
        0 => 0.,
        k => k as f32 * PIP + (k - 1) as f32 * PIP_GAP,
    };
    // The most pips the room holds with nothing beside them.
    let most = (((room + PIP_GAP) / (PIP + PIP_GAP)).floor().max(0.) as usize).min(n);
    let shown = if most == n {
        n
    } else {
        (1..=most)
            .rev()
            .find(|&k| width(k) + PIP_GAP + marker(n - k) <= room)
            .unwrap_or(0)
    };
    let must = required.iter().filter(|r| **r).count();
    let (mut must, mut extra) = (shown.min(must), shown.saturating_sub(must));
    let take = |slots: &mut usize| {
        *slots > 0 && {
            *slots -= 1;
            true
        }
    };
    required
        .iter()
        .map(|&r| if r { take(&mut must) } else { take(&mut extra) })
        .collect()
}

/// The width `text` takes in the window's font at `size` and `weight`,
/// or in `family`.
/// `text`'s width at `size`, in pixels at the design's text size, as the
/// sidebar's widths are written.
pub(crate) fn text_width(
    window: &Window,
    text: &str,
    t: style::ty::Type,
    weight: FontWeight,
) -> f32 {
    let mut font = window.text_style().font();
    font.weight = weight;
    font.family = t.family();
    font.features = t.features();
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = (window.text_system()).shape_line(
        SharedString::from(text.to_owned()),
        style::design_px(t.size),
        &[run],
        None,
    );
    f32::from(line.width)
}

/// A project's line, which folds it: folded, a pip per agent and what
/// they come to. Its path shows on hover.
fn project_heading(project: &FocusProject, cx: &Ctx, window: &Window) -> Stateful<Div> {
    let folded = project.folded;
    // Only a folded heading lists its agents and sums them up; unfolded,
    // the lines show their own state.
    let agents = if folded { project.agents() } else { Vec::new() };
    let n = project.attention.needs_you;
    let summary = folded.then(|| {
        if n > 0 {
            return HeadingSummary::NeedsYou(n);
        }
        let (text, color) = if project.attention.unread > 0 {
            (
                format!("{} finished", project.attention.unread),
                style::text(),
            )
        } else {
            let working = agents
                .iter()
                .filter(|a| a.status == SessionStatus::Working {})
                .count();
            match (working, agents.len(), project.terminals()) {
                (0, 0, 0) => ("no agents".to_owned(), style::faint()),
                (0, 0, 1) => ("1 terminal".to_owned(), style::faint()),
                (0, 0, terminals) => (format!("{terminals} terminals"), style::faint()),
                (0, idle, _) => (format!("{idle} idle"), style::faint()),
                (working, _, _) => (format!("{working} working"), style::run()),
            }
        };
        HeadingSummary::Text(text, color)
    });
    let current = cx
        .props
        .worktree
        .is_some_and(|w| w.project == project.group.id);
    // No line in any card, as a quiet card shows none.
    let quiet = project.elsewhere.is_empty() && project.cards.iter().all(|c| c.lines.is_empty());
    let (color, weight) = match () {
        _ if quiet => (style::muted(), FontWeight::MEDIUM),
        _ if current => (style::text(), FontWeight::SEMIBOLD),
        _ => (style::text2(), FontWeight::SEMIBOLD),
    };
    let heat = folded
        .then(|| cx.props.chips.project(&project.group.id))
        .flatten()
        .map(|c| runaway(format!("heat-{}", project.group.id.0), c, true, cx).ml_auto());
    let pips = folded.then(|| {
        let terminals: Vec<_> = (project.terminal_lines())
            .filter(|l| !matches!(l.kind, LineKind::Agent(_)))
            .collect();
        let required: Vec<bool> = (agents.iter().map(|a| a.needs_you))
            .chain(terminals.iter().map(|_| false))
            .collect();
        // Shaped as one line, as the name shows.
        let one_line = project.group.name.replace(['\n', '\r'], " ");
        let name = text_width(window, &one_line, style::ty::UI, weight)
            .min(heading_room(cx.props.width) / 2.);
        let summary = match &summary {
            Some(HeadingSummary::NeedsYou(n)) => {
                // The pill's sides, glyph and gap.
                7. + 11.
                    + 5.
                    + 8.
                    + text_width(
                        window,
                        &needs_text(*n),
                        style::ty::CAPTION,
                        FontWeight::SEMIBOLD,
                    )
            }
            Some(HeadingSummary::Text(text, _)) => {
                text_width(window, text, style::ty::CAPTION, FontWeight::NORMAL)
            }
            None => 0.,
        };
        // The chevron, and the gaps between it, the name, the pips and
        // the summary; a pixel spare for rounding.
        // The chip, its gap and the summary's margin after it.
        let heat = if heat.is_some() { 20. + 8. + 6. } else { 0. };
        let room = heading_room(cx.props.width) - 14. - name - summary - heat - 3. * 8. - 1.;
        let marker = |hidden: usize| {
            2. * MORE_PAD
                + text_width(
                    window,
                    &format!("+{hidden}"),
                    style::ty::CAPTION.mono(),
                    FontWeight::NORMAL,
                )
        };
        let shown = fit_pips(&required, room, marker);
        let hidden = shown.iter().filter(|s| !**s).count();
        let mut shown = shown.into_iter();
        let agent_pips: Vec<_> = agents
            .iter()
            .filter(|_| shown.next() == Some(true))
            .map(|a| pip(a, cx))
            .collect();
        let terminal_pips: Vec<_> = terminals
            .into_iter()
            .filter(|_| shown.next() == Some(true))
            .filter_map(|l| terminal_pip(l, cx))
            .collect();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(PIP_GAP))
            .children(agent_pips)
            .children(terminal_pips)
            .children((hidden > 0).then(|| more_pips(project, hidden)))
    });
    let after_heat = heat.is_some();
    let summary = summary.map(|summary| match summary {
        HeadingSummary::NeedsYou(n) => needs_pill(project, n, cx)
            .when(after_heat, |d| d.ml(style::r(6.)))
            .into_any_element(),
        HeadingSummary::Text(text, color) => div()
            .when(!after_heat, |d| d.ml_auto())
            .when(after_heat, |d| d.ml(style::r(6.)))
            .flex_none()
            .ty(style::ty::CAPTION)
            .text_color(color)
            .child(SharedString::from(text))
            .into_any_element(),
    });
    let on_toggle = cx.on_event.clone();
    let toggle = project.group.id.clone();
    let chevron = if folded {
        Icon::ChevronRight
    } else {
        Icon::ChevronDown
    };
    let tip = SharedString::from(tilde(&project.group.root));
    heading_frame()
        .id(SharedString::from(format!(
            "project-{}",
            project.group.id.0
        )))
        .rounded(style::radius::R6)
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()))
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            on_toggle(SidebarEvent::ToggleFold(toggle.clone()), window, cx)
        })
        .on_mouse_down(MouseButton::Right, project_menu_opener(project, cx))
        .child(tic(
            icon(chevron, style::icon::I10).text_color(style::faint())
        ))
        // Gives way to pips that need the user, which always show.
        .child(heading_name(&project.group.name, color, weight).flex_shrink_1())
        .children(pips)
        .children(heat)
        .children(summary)
}

/// A right click on a project's heading: its menu, at the pointer. The
/// menu disables what needs chasmd while it is away.
fn project_menu_opener(
    project: &FocusProject,
    cx: &Ctx,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let on_menu = cx.on_event.clone();
    let id = project.group.id.clone();
    move |event, window, cx| {
        cx.stop_propagation();
        let target = menu::MenuTarget::Project(id.clone());
        on_menu(SidebarEvent::OpenMenu(target, event.position), window, cx)
    }
}

/// The one project's heading in focus mode: the accent target where the
/// chevron goes, as it doesn't fold; then what waits on the user in the
/// other projects, and a way back to all of them.
fn focused_heading(focus: &FocusModel, project: &FocusProject, cx: &Ctx) -> Stateful<Div> {
    let waiting: usize = focus.waiting_elsewhere.iter().map(|w| w.agents.len()).sum();
    let elsewhere = (waiting > 0).then(|| {
        let on_open = cx.on_event.clone();
        let target = project.group.id.clone();
        wait_pill(
            SharedString::from(format!("elsewhere-{}", project.group.id.0)),
            format!("{waiting} elsewhere"),
        )
        .tooltip_beside(|_, cx| crate::tabs::tip("Agents waiting on you in other projects", cx))
        .on_click(move |event: &ClickEvent, window, cx| {
            let target = menu::MenuTarget::Elsewhere(target.clone());
            on_open(SidebarEvent::OpenMenu(target, event.position()), window, cx)
        })
    });
    let on_all = cx.on_event.clone();
    let all = div()
        .id("all-projects")
        .flex_none()
        .when(waiting == 0, |d| d.ml_auto())
        .h(style::height::H22)
        .px(style::space::S8)
        .flex()
        .items_center()
        .rounded(style::radius::R11)
        .cursor_pointer()
        .ty(style::ty::CAPTION)
        .text_color(style::muted())
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .tooltip_beside(|_, cx| crate::tabs::tip("Show every project (⌃F F)", cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            on_all(SidebarEvent::ShowAllProjects, window, cx)
        })
        .child("All projects");
    let tip = SharedString::from(tilde(&project.group.root));
    heading_frame()
        .id(SharedString::from(format!(
            "project-{}",
            project.group.id.0
        )))
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .on_mouse_down(MouseButton::Right, project_menu_opener(project, cx))
        .child(tic(
            icon(Icon::Target, style::icon::I13).text_color(style::accent())
        ))
        .child(
            heading_name(&project.group.name, style::text(), FontWeight::SEMIBOLD)
                .flex_shrink_1()
                .min_w_0()
                .max_w_full(),
        )
        .children(elsewhere)
        .child(all)
}

/// What a folded heading's pips leave out: "+N", which unfolds the
/// project as the heading does.
fn more_pips(project: &FocusProject, hidden: usize) -> Stateful<Div> {
    let tip = SharedString::from(format!(
        "{hidden} more; unfold {} to see them",
        project.group.name
    ));
    div()
        .id(SharedString::from(format!(
            "more-pips-{}",
            project.group.id.0
        )))
        .flex_none()
        .h(style::r(PIP))
        .px(style::r(MORE_PAD))
        .flex()
        .items_center()
        .ty(style::ty::CAPTION.mono())
        .text_color(style::muted())
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .child(SharedString::from(format!("+{hidden}")))
}

fn needs_text(n: usize) -> String {
    format!("{n} need{} you", if n == 1 { "s" } else { "" })
}

/// An agent of a folded project, which opens it.
fn pip(agent: &AgentRow, cx: &Ctx) -> Stateful<Div> {
    let (glyph, color) = agent_glyph(Some(agent));
    let selected = cx.props.selected == Some(Selection::Agent(agent.id));
    let on_select = cx.on_event.clone();
    let id = agent.id;
    let tip = SharedString::from(agent.title.clone());
    div()
        .id(SharedString::from(format!("pip-{id}")))
        .flex_none()
        .size(style::r(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .when(selected, |d| d.bg(style::sel()))
        .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_select(SidebarEvent::Select(Selection::Agent(id)), window, cx)
        })
        .child(status_icon(glyph, style::icon::I14, color))
}

/// A line of terminals of a folded project, which opens it.
fn terminal_pip(line: &Line, cx: &Ctx) -> Option<Stateful<Div>> {
    let selection = line.selection();
    let selected = cx.props.selected.is_some_and(|s| line.shows(s));
    let on_select = cx.on_event.clone();
    let (key, name) = match &line.kind {
        LineKind::Window(w) => (format!("w{}", w.id), w.name.clone()),
        LineKind::Shell(s) => (format!("t{}", s.id), s.name().to_owned()),
        LineKind::Agent(_) => return None,
    };
    let tip = SharedString::from(name);
    let pip = div()
        .id(SharedString::from(format!("tpip-{key}")))
        .flex_none()
        .size(style::r(20.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .when(selected, |d| d.bg(style::sel()))
        .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_select(SidebarEvent::Select(selection), window, cx)
        })
        .child(icon(Icon::Terminal, style::icon::I12).text_color(style::muted()));
    Some(pip)
}

/// A folded project's "needs you" count, a button: it opens the one
/// agent waiting, or lists those waiting when there are several.
fn needs_pill(project: &FocusProject, n: usize, cx: &Ctx) -> Stateful<Div> {
    let waiting: Vec<SessionId> = project.waiting().iter().map(|a| a.id).collect();
    let target = project.group.id.clone();
    let on_open = cx.on_event.clone();
    wait_pill(
        SharedString::from(format!("needs-{}", project.group.id.0)),
        needs_text(n),
    )
    .tooltip_beside(|_, cx| crate::tabs::tip("Show the agents waiting on you", cx))
    .on_click(move |event: &ClickEvent, window, cx| {
        // The heading under it folds and unfolds.
        cx.stop_propagation();
        let event = match waiting.as_slice() {
            [] => return,
            [one] => SidebarEvent::Select(Selection::Agent(*one)),
            _ => {
                SidebarEvent::OpenMenu(menu::MenuTarget::NeedsYou(target.clone()), event.position())
            }
        };
        on_open(event, window, cx)
    })
}

/// A count of agents waiting on the user, a button at a heading's end.
fn wait_pill(id: SharedString, text: String) -> Stateful<Div> {
    div()
        .id(id)
        .ml_auto()
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(5.))
        .h(style::r(20.))
        .pl(style::r(7.))
        .pr(style::r(8.))
        .rounded(style::radius::R10)
        .bg(style::alpha(style::wait(), 0.14))
        .hover(|s| s.bg(style::alpha(style::wait(), 0.24)))
        .cursor_pointer()
        .ty(style::ty::CAPTION)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(style::wait())
        .child(icon(Icon::StatusApproval, style::icon::I11).text_color(style::wait()))
        .child(SharedString::from(text))
}

/// The line under a project's cards that shows or hides its quiet
/// worktrees past the first few.
fn quiet_toggle(project: &FocusProject, cx: &Ctx) -> Option<Stateful<Div>> {
    let label = match (project.quiet_open, project.quiet_hidden) {
        (true, _) => "Fewer".to_owned(),
        (false, 0) => return None,
        (false, 1) => "1 more quiet worktree".to_owned(),
        (false, n) => format!("{n} more quiet worktrees"),
    };
    let on_toggle = cx.on_event.clone();
    let toggle = project.group.id.clone();
    let chevron = if project.quiet_open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    Some(
        fold_line(
            SharedString::from(format!("quiet-{}", project.group.id.0)),
            chevron,
        )
        // Six from the card above, with the body's gap.
        .mt(style::r(2.))
        .on_click(move |_: &ClickEvent, window, cx| {
            on_toggle(SidebarEvent::ToggleQuiet(toggle.clone()), window, cx)
        })
        .child(SharedString::from(label)),
    )
}

/// A disclosure line: `chevron`, then what it shows or hides.
fn fold_line(id: SharedString, chevron: Icon) -> Stateful<Div> {
    let group = SharedString::from(format!("{id}-fold"));
    div()
        .id(id)
        .group(group.clone())
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(10.))
        .h(style::r(24.))
        .px(style::r(8.))
        .rounded(style::radius::R6)
        .ty(style::ty::CAPTION)
        .text_color(style::faint())
        .cursor_pointer()
        .hover(|s| s.bg(style::hover()).text_color(style::text()))
        .child(
            icon(chevron, style::icon::I10)
                .text_color(style::faint())
                .group_hover(group, |s| s.text_color(style::text())),
        )
}

/// The line over the channel's snoozed sessions, which shows or hides
/// them.
fn snoozed_heading(focus: &FocusModel, cx: &Ctx) -> Stateful<Div> {
    let open = focus.snoozed_open;
    let on_toggle = cx.on_event.clone();
    fold_line(
        "snoozed".into(),
        if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
    )
    .mt(style::r(6.))
    .on_click(move |_: &ClickEvent, window, cx| on_toggle(SidebarEvent::ToggleSnoozed, window, cx))
    .child("Snoozed")
    .child(
        div()
            .ty(style::ty::CAPTION.mono())
            .child(SharedString::from(focus.snoozed.len().to_string())),
    )
}

/// A snoozed session, under the list: a click opens it, its buttons wake
/// it or open its menu.
fn snoozed_row(focus: &FocusModel, row: &AgentRow, cx: &Ctx) -> Stateful<Div> {
    // The clock the short wake times read, so the two agree.
    let now = chrono::TimeZone::timestamp_millis_opt(&chrono::Local, cx.now_ms)
        .single()
        .unwrap_or_else(local_now);
    let selected = cx.props.selected == Some(Selection::Agent(row.id));
    let id = row.id;
    let on_select = cx.on_event.clone();
    let on_wake = cx.on_event.clone();
    let (until, tip) = match &row.disposition {
        Some(Disposition::Snoozed { until, .. }) => (
            match until {
                SnoozeUntil::Deadline { at_ms } => wakes_in(*at_ms, cx.now_ms),
                SnoozeUntil::UntilNeeded {} => "until needed".to_owned(),
            },
            menu::snoozed_until(until, &now),
        ),
        _ => ("until needed".to_owned(), "Snoozed".to_owned()),
    };
    let tip = SharedString::from(tip);
    let group_name = SharedString::from(format!("zz-{id}"));
    let actions = cx.props.can_act.then(|| {
        let wake = row_button(SharedString::from(format!("wake-{id}")), Icon::Undo, "Wake")
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_wake(SidebarEvent::Act(id, FocusOp::Wake), window, cx)
            });
        row_actions(&group_name, selected, style::r(-4.))
            .child(wake)
            .child(menu_button(id, cx))
    });
    // The hover strip covers the row's end; what it covers hides.
    let covered = |d: Div| {
        d.when(cx.props.can_act, |d| {
            d.group_hover(group_name.clone(), |s| s.invisible())
        })
    };
    let stop = row.stop.as_ref().map(|s| {
        let (label, color) = menu::stop_tag(s);
        covered(time_label(label.to_owned(), color))
    });
    let branch = row
        .worktree
        .as_ref()
        .and_then(|w| worktree_label(focus, w))
        .unwrap_or_else(|| tilde(&row.cwd));
    let l2 = div()
        .flex()
        .items_center()
        .gap(style::r(7.))
        .h(style::r(16.))
        .pl(style::r(40.))
        .min_w_0()
        .text_color(style::muted())
        .child(
            div()
                .flex_initial()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .ty(style::ty::CAPTION.mono())
                .child(SharedString::from(branch)),
        )
        .child(div().flex_1())
        .child(harness_mark(row.harness, selected));
    let frame = div()
        .id(SharedString::from(format!("snoozed-{id}")))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(1.))
        .pl(style::r(6.))
        .pr(style::r(8.))
        .pt(style::r(4.))
        .pb(style::r(5.))
        .rounded(style::radius::R6)
        .cursor_pointer()
        .when(selected, |d| d.bg(style::sel()))
        .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
        // On the row, as its buttons cover the time on hover.
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx));
    on_right_click(frame, id, cx)
        .group(group_name.clone())
        .on_click(move |_: &ClickEvent, window, cx| {
            on_select(SidebarEvent::Select(Selection::Agent(id)), window, cx)
        })
        .child(
            l1().h(style::r(18.))
                .child(shortcut(None, selected))
                .child(tic(
                    icon(Icon::Alarm, style::icon::I13).text_color(style::accent())
                ))
                .child(title(row.title.clone()).text_color(style::text()))
                .children(stop)
                .child(covered(
                    time_label(until, style::faint()).ty(style::ty::CAPTION),
                ))
                .children(actions),
        )
        .child(l2)
}

/// The branch of `worktree`, listed or not.
fn worktree_label(focus: &FocusModel, worktree: &WorktreeRef) -> Option<String> {
    focus
        .projects
        .iter()
        .find(|p| p.group.id == worktree.project)?
        .group
        .worktrees
        .iter()
        .find(|w| w.path == worktree.path)
        .map(|w| w.label.clone())
}

/// When a snooze ends, briefly: in 5m, in 3h, in 2d.
pub fn wakes_in(at_ms: i64, now_ms: i64) -> String {
    if at_ms <= now_ms {
        return "waking".to_owned();
    }
    // Rounded up: "in 1m" until it ends, never "now".
    let minutes = (at_ms - now_ms + 59_999) / 60_000;
    match minutes {
        m if m < 60 => format!("in {m}m"),
        m if m < 1440 => format!("in {}h", m / 60),
        m => format!("in {}d", m / 1440),
    }
}

/// A part of a body under a heading, along its rail: the body is spaced
/// from the heading over it and from what follows, and its parts from one
/// another, with the rail running through.
fn body_part(edge: Edge) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .when(edge.first, |d| d.mt(style::r(4.)))
        .when(edge.last, |d| d.mb(style::r(10.)))
        .when(!edge.last, |d| d.pb(style::r(4.)))
        .ml(style::r(12.))
        .pl(style::r(7.))
        .border_l_1()
        .border_color(style::border())
}

/// A pull request's colour: its state's, or failing checks' while it is
/// open or a draft.
fn pr_color(pr: &PullRequest) -> Rgba {
    match pr.state {
        PrState::Merged => style::merged(),
        _ if pr.checks == Some(Checks::Failing) => style::fail(),
        PrState::Closed => style::faint(),
        PrState::Open => style::run(),
        PrState::Draft => style::draft(),
    }
}

/// A pull request's badge, "#482" with a mark for its checks unless it is
/// merged, which opens it in the browser. `pill` is the chat header's
/// and the chooser's: tinted in its state's colour. Otherwise it is the
/// sidebar card's, plain, coloured only when merged or failing.
pub fn pr_badge(id: impl Into<SharedString>, pr: &PullRequest, pill: bool) -> Stateful<Div> {
    let state = match pr.state {
        PrState::Open => "open",
        PrState::Draft => "draft",
        PrState::Merged => "merged",
        PrState::Closed => "closed",
    };
    let mut tip = state.to_owned();
    if let Some(checks) = pr.checks {
        tip += match checks {
            Checks::Passing => " · checks passing",
            Checks::Failing => " · checks failing",
            Checks::Pending => " · checks running",
        };
    }
    if let Some(review) = pr.review {
        tip += match review {
            Review::Approved => " · approved",
            Review::ChangesRequested => " · changes requested",
            Review::Required => " · review required",
        };
    }
    let tip = SharedString::from(tip);
    let merged = pr.state == PrState::Merged;
    let mark = pr.checks.filter(|_| !merged).map(|checks| {
        let (glyph, color) = match checks {
            Checks::Passing => (Icon::ChecksPassing, style::run()),
            Checks::Failing => (Icon::ChecksFailing, style::fail()),
            Checks::Pending => (Icon::ChecksPending, style::wait()),
        };
        icon(glyph, style::icon::I9).text_color(color)
    });
    let state_color = match pr.state {
        PrState::Open => style::run(),
        PrState::Draft => style::draft(),
        PrState::Merged => style::merged(),
        PrState::Closed => style::faint(),
    };
    let color = match () {
        _ if pill => state_color,
        _ if merged || pr.checks == Some(Checks::Failing) => pr_color(pr),
        _ => style::muted(),
    };
    let url = pr.url.clone();
    div()
        .id(id.into())
        .flex_none()
        .flex()
        .items_center()
        .gap(style::space::S4)
        .text_color(color)
        .cursor_pointer()
        .when(pill, |d| {
            d.h(style::height::H16)
                .px(style::space::S5)
                .rounded(style::radius::R4)
                .ty(style::ty::MICRO.mono())
                .bg(style::alpha(state_color, 0.11))
        })
        .when(!pill, |d| d.ty(style::ty::CAPTION.mono()))
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        // Before a row that acts on the press, such as the chooser's.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_: &ClickEvent, _, cx| {
            cx.stop_propagation();
            cx.open_url(&url);
        })
        .child(SharedString::from(format!("#{}", pr.number)))
        .children(mark)
}

fn card_frame(on: bool, quiet: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        // With the lines' side margins, a highlighted line sits 4px in
        // from the card's sides and bottom.
        .when(!quiet, |d| d.pt(style::space::S2).pb(style::space::S4))
        .rounded(style::radius::R8)
        .border_1()
        .border_color(if on {
            style::border()
        } else {
            gpui::transparent_black().into()
        })
        .when(on, |d| d.bg(style::alpha(style::text(), 0.03)))
}

fn card(card: &Card, cx: &Ctx) -> Div {
    let worktree = &card.worktree;
    let group = card.group;
    let on = cx.props.worktree == Some(worktree);
    let quiet = card.lines.is_empty();
    let open_quiet = card.quiet();
    let can_act = cx.props.can_act;
    let name_color = match () {
        _ if quiet => style::muted(),
        _ if on => style::text(),
        _ => style::text2(),
    };
    let diff = group.diff.filter(|d| d.files > 0).map(|d| {
        let stat = |text: String, color| {
            div()
                .flex_none()
                .text_color(color)
                .child(SharedString::from(text))
        };
        let row = div()
            .flex_none()
            .flex()
            .gap(style::r(6.))
            .ty(style::ty::CAPTION.mono());
        if d.added == 0 && d.deleted == 0 {
            // Binary or mode changes only.
            let files = if d.files == 1 { "file" } else { "files" };
            row.child(stat(format!("{} {files}", d.files), style::muted()))
        } else {
            row.child(stat(format!("+{}", d.added), style::run()))
                .child(stat(format!("−{}", d.deleted), style::fail()))
        }
    });
    let group_name = SharedString::from(format!("wth-{}", group.path));
    let header_id = SharedString::from(format!("worktree-{}", group.path));
    let on_select = cx.on_event.clone();
    let on_new = cx.on_event.clone();
    let on_more = cx.on_event.clone();
    let on_menu = cx.on_event.clone();
    let select = worktree.clone();
    let new_shell = worktree.clone();
    let more_target = menu::MenuTarget::Worktree(worktree.clone());
    let menu_target = more_target.clone();
    let add = can_act.then(|| {
        row_button(
            SharedString::from(format!("new-shell-{}", group.path)),
            Icon::Plus,
            "New shell here",
        )
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_new(SidebarEvent::NewShell(new_shell.clone()), window, cx)
        })
    });
    // Opening it elsewhere is the app's own: it doesn't wait for chasmd.
    let more = row_button(
        SharedString::from(format!("worktree-menu-{}", group.path)),
        Icon::More,
        "Open in…",
    )
    .on_click(move |event: &ClickEvent, window, cx| {
        cx.stop_propagation();
        on_more(
            SidebarEvent::OpenMenu(more_target.clone(), event.position()),
            window,
            cx,
        )
    });
    // While hovered, the row makes room for the strip: its inset and
    // buttons, then the row's own gap, so the name truncates sooner and
    // the diff stats stay clear of it.
    let strip_room = 4. + if can_act { 20. + 1. + 20. } else { 20. } + 7.;
    let strip = div()
        .absolute()
        .top(style::r(3.))
        .right(style::r(4.))
        .flex()
        .gap(px(1.))
        .invisible()
        .group_hover(group_name.clone(), |s| s.visible())
        .children(add)
        .child(more);
    let strip = worktree_hover::controls(strip, &cx.props.peek.worktree);
    let header = div()
        .id(header_id)
        .group(group_name.clone())
        .relative()
        .flex()
        .items_center()
        .gap(style::r(7.))
        .h(style::r(24.))
        .pl(style::r(7.))
        .pr(style::r(8.))
        .hover(|s| s.pr(style::r(strip_room)))
        .rounded(style::radius::R6)
        .cursor_pointer()
        .on_click(move |_: &ClickEvent, window, cx| {
            let event = if open_quiet {
                SidebarEvent::OpenQuiet(select.clone())
            } else {
                SidebarEvent::SelectWorktree(select.clone())
            };
            on_select(event, window, cx)
        })
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                on_menu(
                    SidebarEvent::OpenMenu(menu_target.clone(), event.position),
                    window,
                    cx,
                )
            },
        )
        .child(
            icon(
                if group.pr.is_some() {
                    Icon::Pr
                } else {
                    Icon::Branch
                },
                style::icon::I13,
            )
            .flex_none()
            .text_color(style::alpha(
                group.pr.as_ref().map_or(style::faint(), pr_color),
                if quiet { 0.7 } else { 1. },
            )),
        )
        .child(
            div()
                .flex_initial()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .ty(style::ty::CAPTION.mono())
                .text_color(name_color)
                .group_hover(group_name, |s| s.text_color(style::text()))
                .child(SharedString::from(if group.detached {
                    format!("{} (detached)", group.label)
                } else {
                    group.label.clone()
                })),
        )
        .children(
            group
                .pr
                .as_ref()
                .map(|pr| pr_badge(format!("pr-{}", group.path), pr, false)),
        )
        .children(diff)
        .child(strip);
    card_frame(on, quiet)
        .child(worktree_hover::hook(
            header,
            &cx.props.peek.worktree,
            worktree,
        ))
        .children(card.lines.iter().map(|l| line(l, cx)))
        .children((cx.props.strays.of_worktree(worktree).iter()).map(|s| stray_line(s, cx)))
}

/// Lines outside every listed worktree, under `label`.
fn loose_card(label: &str, lines: &[Line], cx: &Ctx) -> Div {
    card_frame(false, false)
        .child(
            div()
                .flex()
                .items_center()
                .h(style::r(24.))
                .pl(style::r(7.))
                .ty(style::ty::CAPTION)
                .text_color(style::faint())
                .child(SharedString::from(label.to_owned())),
        )
        .children(lines.iter().map(|l| line(l, cx)))
}

/// The glyph and color of an agent's state: what it waits on, else what
/// it does.
pub fn agent_glyph(row: Option<&AgentRow>) -> (Icon, Rgba) {
    let Some(row) = row else {
        return (Icon::StatusIdle, style::faint());
    };
    if let Some(cause) = row.effective.as_ref().filter(|_| row.needs_attention()) {
        return match cause.reason {
            AttentionReason::Approval { .. } => (Icon::StatusApproval, style::wait()),
            AttentionReason::Question {} | AttentionReason::UnsupportedRequest { .. } => {
                (Icon::StatusAsk, style::ask())
            }
            AttentionReason::RateLimited { .. } => (Icon::StatusLimited, style::wait()),
            AttentionReason::TurnFailed { .. }
            | AttentionReason::SignedOut {}
            | AttentionReason::SpawnFailed { .. }
            | AttentionReason::RunLost { .. } => (Icon::StatusFailed, style::fail()),
            AttentionReason::TurnCompleted {} => (Icon::StatusDone, style::text()),
        };
    }
    match row.status {
        SessionStatus::Working {} => (Icon::StatusRunning, style::run()),
        SessionStatus::Failed { .. } => (Icon::StatusFailed, style::fail()),
        // A prompt sent to it starts its process again.
        SessionStatus::Ended { starting: true, .. } => (Icon::StatusRunning, style::run()),
        // A faint ring has no process; a muted one has.
        SessionStatus::Ended { .. } | SessionStatus::New {} => (Icon::StatusIdle, style::faint()),
        SessionStatus::Idle {} if row.background.is_some() => {
            (Icon::StatusBackground, style::muted())
        }
        SessionStatus::Idle {} | SessionStatus::Blocked {} => (Icon::StatusIdle, style::muted()),
    }
}

/// `agents.idle_stop` in seconds, as chasmd last published it: how long an
/// agent waits for a prompt before Chasm stops its process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdleStop(pub Option<u64>);

impl gpui::Global for IdleStop {}

/// A period of `secs` in words, as in "after an hour idle".
fn period(secs: u64) -> String {
    let (n, unit) = match secs {
        s if s % 86_400 == 0 => (s / 86_400, "day"),
        s if s % 3_600 == 0 => (s / 3_600, "hour"),
        s if s % 60 == 0 => (s / 60, "minute"),
        s => (s, "second"),
    };
    match (n, unit) {
        (1, "hour") => "an hour".to_owned(),
        (1, unit) => format!("a {unit}"),
        (n, unit) => format!("{n} {unit}s"),
    }
}

/// Whether `row`'s agent has a process, or is about to.
pub fn has_process(row: &AgentRow) -> bool {
    match row.status {
        SessionStatus::Ended { starting, .. } => starting,
        SessionStatus::New {} | SessionStatus::Failed { .. } => false,
        _ => true,
    }
}

/// Whether `row`'s agent has a process, and why not if it hasn't, in a
/// sentence or two: its glyph's tooltip and its peek's call-out. `None`
/// before it ever ran and while it starts. A running process says the
/// `memory` it uses, where it is known.
pub fn process_tip(
    row: &AgentRow,
    now_ms: i64,
    idle_stop: IdleStop,
    memory: Option<&str>,
) -> Option<String> {
    let running = match memory {
        Some(m) => format!("The agent's process is running · {m}"),
        None => "The agent's process is running".to_owned(),
    };
    let at = |ms: i64| {
        chrono::Local
            .timestamp_millis_opt(ms)
            .single()
            .map_or_else(String::new, |t| t.format("%-H:%M").to_string())
    };
    let SessionStatus::Ended {
        outcome,
        at_ms,
        stopped,
        rebooted,
        lost,
        ..
    } = &row.status
    else {
        return match row.status {
            SessionStatus::New {} | SessionStatus::Failed { .. } => None,
            SessionStatus::Working {} | SessionStatus::Blocked {} => Some(running),
            _ => {
                let keeps = match (&row.background, idle_stop.0) {
                    (Some(cmd), _) => format!(" · Chasm keeps it running while {cmd} runs"),
                    (None, Some(secs)) => {
                        let idle = match ago(row.last_activity_ms, now_ms) {
                            now if now == "now"
                                || row.last_activity_ms <= 0
                                || row.status != (SessionStatus::Idle {}) =>
                            {
                                String::new()
                            }
                            ago => format!(" · idle for {ago}"),
                        };
                        format!("{idle} · Chasm stops it after {} idle", period(secs))
                    }
                    (None, None) => String::new(),
                };
                Some(format!("{running}{keeps}"))
            }
        };
    };
    if has_process(row) {
        return None;
    }
    let unexpectedly = |why: String| {
        let calm = if *lost {
            ""
        } else {
            " It was idle, so nothing was lost."
        };
        format!(
            "The agent's process exited unexpectedly at {} ({why}).{calm}",
            at(*at_ms)
        )
    };
    let why = match outcome {
        _ if *stopped => format!("You stopped the agent's process at {}.", at(*at_ms)),
        RunOutcome::IdleStopped {} => match idle_stop.0 {
            Some(secs) => format!(
                "Chasm stopped the agent after {} idle ({}) to free its memory.",
                period(secs),
                at(*at_ms)
            ),
            None => format!(
                "Chasm stopped the agent while it was idle ({}) to free its memory.",
                at(*at_ms)
            ),
        },
        RunOutcome::Interrupted {
            reason: InterruptReason::HostRestart,
        } => "The machine restarted, so the agent's process ended.".to_owned(),
        RunOutcome::Interrupted {
            reason: InterruptReason::ShimCrash,
        } => unexpectedly("its chasm-shim crashed".to_owned()),
        RunOutcome::Exited {
            signal: Some(signal),
            ..
        } => unexpectedly(format!("killed by signal {signal}")),
        RunOutcome::Exited {
            status: Some(status),
            ..
        } if *status != 0 => unexpectedly(format!("exit status {status}")),
        RunOutcome::Exited { .. } => format!("The agent's process exited at {}.", at(*at_ms)),
        RunOutcome::Restarted {} => format!(
            "Chasm stopped the agent's process at {} to apply a new approvals mode.",
            at(*at_ms)
        ),
        RunOutcome::Rewound { .. } => format!(
            "Chasm stopped the agent's process at {} to rewind the conversation.",
            at(*at_ms)
        ),
        RunOutcome::SpawnFailed { .. } => return None,
    };
    let since = if *rebooted {
        " The machine has restarted since."
    } else {
        ""
    };
    Some(format!(
        "{why}{since} Sending a message starts it again with the whole conversation and \
         your permissions."
    ))
}

/// What an agent's state says in its pane's header: its glyph and the
/// glyph's color, then its label and the label's color. What it waits on
/// comes first, else what it does. `loaded` is false until the sidebar
/// first loads, while a missing row is still to come.
pub fn status_label(row: Option<&AgentRow>, loaded: bool) -> (Icon, Rgba, String, Rgba) {
    let (glyph, tone) = agent_glyph(row);
    let Some(row) = row else {
        let label = if loaded { "Starting…" } else { "Loading…" };
        return (glyph, tone, label.into(), style::faint());
    };
    if let Some(stop) = &row.stop {
        return match stop.state {
            StopState::Stopping {} => (
                Icon::StatusRunning,
                style::soft(),
                "Stopping…".into(),
                style::soft(),
            ),
            StopState::Failed { .. } => (
                Icon::StatusFailed,
                style::fail(),
                "Couldn't stop the agent".into(),
                style::fail(),
            ),
        };
    }
    let lifecycle = || match &row.status {
        SessionStatus::New {} => ("Idle".into(), style::soft()),
        SessionStatus::Idle {} => match &row.background {
            Some(cmd) => (format!("Idle · {cmd} running"), style::soft()),
            None => ("Idle".into(), style::soft()),
        },
        SessionStatus::Working {} => ("Working".into(), style::run()),
        SessionStatus::Blocked {} => ("Waiting".into(), style::soft()),
        SessionStatus::Ended { starting: true, .. } => ("Starting the agent…".into(), style::run()),
        SessionStatus::Ended { .. } => ("Idle · process stopped".into(), style::soft()),
        SessionStatus::Failed { .. } => ("Couldn't start the agent".into(), style::fail()),
    };
    if row.settled() {
        return (glyph, tone, "Settled".into(), style::faint());
    }
    if row.snoozed() {
        return (glyph, tone, "Snoozed".into(), style::faint());
    }
    let fixed = |label: &str, color| (label.to_owned(), color);
    let (label, color) = match row.effective.as_ref().filter(|_| row.needs_attention()) {
        None => lifecycle(),
        Some(cause) => match &cause.reason {
            AttentionReason::Approval { .. } => fixed("Waiting for approval", style::wait()),
            AttentionReason::Question {} => fixed("Waiting for your answer", style::ask()),
            AttentionReason::UnsupportedRequest { .. } => fixed("Waiting for input", style::ask()),
            AttentionReason::RateLimited { resets_at_ms } => {
                let at =
                    resets_at_ms.and_then(|ms| chrono::Local.timestamp_millis_opt(ms).single());
                let label = match at {
                    Some(at) => format!("Usage limit · resets at {}", at.format("%-H:%M")),
                    None => "Usage limit".into(),
                };
                return (glyph, tone, label, style::wait());
            }
            AttentionReason::TurnFailed { .. } => fixed("Last turn failed", style::fail()),
            AttentionReason::SpawnFailed { .. } => fixed("Couldn't start the agent", style::fail()),
            AttentionReason::RunLost { .. } => fixed("Stopped unexpectedly", style::fail()),
            AttentionReason::SignedOut {} => fixed("agy is signed out", style::fail()),
            // Finished: the glyph says so; the label says what it does now.
            AttentionReason::TurnCompleted {} => lifecycle(),
        },
    };
    (glyph, tone, label, color)
}

/// What an agent that needs the user waits on, in one line.
pub(crate) fn detail(row: &AgentRow) -> Option<String> {
    let cause = row.effective.as_ref().filter(|_| row.needs_attention())?;
    let request = || {
        row.open_request
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let text = match &cause.reason {
        AttentionReason::Approval { tool } => request().unwrap_or_else(|| format!("Run {tool}?")),
        AttentionReason::Question {} => request().unwrap_or_else(|| "Asks a question".into()),
        AttentionReason::UnsupportedRequest { subtype } => {
            request().unwrap_or_else(|| format!("Waits on {subtype}"))
        }
        AttentionReason::RateLimited { resets_at_ms } => {
            match resets_at_ms.and_then(|ms| chrono::Local.timestamp_millis_opt(ms).single()) {
                Some(at) => format!("Usage limit · resets {}", at.format("%-H:%M")),
                None => "Usage limit".into(),
            }
        }
        AttentionReason::TurnFailed { message } | AttentionReason::SpawnFailed { message } => {
            message
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("Failed")
                .to_owned()
        }
        AttentionReason::SignedOut {} => "agy is signed out".into(),
        AttentionReason::RunLost { .. } => "The agent stopped unexpectedly".into(),
        AttentionReason::TurnCompleted {} => return None,
    };
    Some(text)
}

fn line_frame(id: SharedString, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .flex_col()
        // The indent under the worktree is padding, so the highlight is
        // inset by the margin alone.
        .mx(style::space::S4)
        .pl(style::r(10.))
        .pr(style::space::S4)
        .py(style::r(3.))
        .rounded(style::radius::R6)
        .cursor_pointer()
        .when(selected, |d| d.bg(style::sel()))
        .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
}

fn l1() -> Div {
    div()
        .relative()
        .flex()
        .items_center()
        .gap(style::r(8.))
        .h(style::r(20.))
}

fn shortcut(n: Option<usize>, selected: bool) -> Div {
    div()
        .flex_none()
        .w(style::r(10.))
        .flex()
        .justify_end()
        .ty(style::ty::CAPTION.mono())
        .text_color(if selected {
            style::text2()
        } else {
            style::muted()
        })
        .children(n.map(|n| SharedString::from(n.to_string())))
}

fn time_label(text: String, color: Rgba) -> Div {
    div()
        .flex_none()
        .ty(style::ty::CAPTION)
        .text_color(color)
        .child(SharedString::from(text))
}

fn line(line: &Line, cx: &Ctx) -> AnyElement {
    let selected = cx.props.selected.is_some_and(|s| line.shows(s));
    let selection = line.selection();
    let on_event = cx.on_event.clone();
    let click = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
        on_event(SidebarEvent::Select(selection), window, cx)
    };
    match &line.kind {
        LineKind::Agent(a) => agent_line(a, line.shortcut, selected, cx).on_click(click),
        LineKind::Window(w) => {
            let close = (w.terminals.len() == 1).then_some(w.terminals[0]);
            let name = w.name.clone();
            let lifecycle = w.lifecycle().cloned();
            let mark = w
                .terminals
                .iter()
                .map(|t| (cx.props.mark)(*t))
                .max()
                .unwrap_or_default();
            let id = SharedString::from(format!("window-{}", w.id));
            terminal_line(
                id,
                line.shortcut,
                selected,
                name,
                lifecycle,
                mark,
                w.terminals.len(),
                close,
                cx.props.chips.window(&w.terminals),
                &cx.props.ports.window(&w.terminals),
                cx,
            )
            .on_click(click)
        }
        LineKind::Shell(s) => {
            let id = SharedString::from(format!("shell-{}", s.id));
            let mark = (cx.props.mark)(s.id);
            terminal_line(
                id,
                line.shortcut,
                selected,
                s.name().to_owned(),
                Some(s.lifecycle.clone()),
                mark,
                1,
                Some(s.id),
                cx.props.chips.window(&[s.id]),
                &cx.props.ports.window(&[s.id]),
                cx,
            )
            .on_click(click)
        }
    }
    .into_any_element()
}

fn agent_line(a: &AgentLine, n: Option<usize>, selected: bool, cx: &Ctx) -> Stateful<Div> {
    let row = a.row;
    let (glyph, color) = agent_glyph(row);
    let cause = row.and_then(|r| r.effective.as_ref().filter(|_| r.needs_attention()));
    // Lines that need nothing from the user recede.
    let recede = cause.is_none() && !selected;
    let title_text = model::agent_name(row);
    let group_name = SharedString::from(format!("ag-{}", a.id));
    let can_act = cx.props.can_act && row.is_some();
    // The hover strip covers the line's end; what it covers hides, so
    // nothing shows through its fade.
    let covered = |d: Div| {
        d.when(can_act, |d| {
            d.group_hover(group_name.clone(), |s| s.invisible())
        })
    };
    // Tinted while it waits on the user or works, as the glyph is.
    let time_color = match cause {
        Some(c) if c.rank == AttentionRank::NeedsYou => style::wait(),
        None if row.is_some_and(|r| r.status == SessionStatus::Working {}) => style::run(),
        _ => style::faint(),
    };
    let time = row
        .and_then(|r| {
            let ms = cause.map_or(r.last_activity_ms, |c| c.cause_ms);
            (ms > 0).then_some(ms)
        })
        .map(|ms| covered(time_label(ago(ms, cx.now_ms), time_color)));
    let draft = row.is_some_and(|r| r.draft && !selected).then(|| {
        marker(
            SharedString::from(format!("draft-{}", a.id)),
            icon(Icon::Pencil, style::icon::I11).text_color(style::wait()),
            "Has an unsent draft",
        )
    });
    let stop = row.and_then(|r| r.stop.as_ref()).map(|s| {
        let (label, color) = menu::stop_tag(s);
        let tag = covered(time_label(label.to_owned(), color)).id("stop");
        match &s.state {
            chasm_protocol::StopState::Failed { detail } => {
                let tip = SharedString::from(detail.clone());
                tag.tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
            }
            chasm_protocol::StopState::Stopping {} => tag,
        }
    });
    // The hover strip's buttons: the menu, and Settle where it applies.
    let buttons = row.filter(|_| can_act).map_or(0, |row| {
        1 + usize::from(menu::can_settle(row, (cx.props.menu_ctx)(a.id)))
    });
    let actions = row.filter(|_| can_act).map(|row| {
        let id = a.id;
        let on_settle = cx.on_event.clone();
        // Settle shows only while its menu would offer it.
        let settle = menu::can_settle(row, (cx.props.menu_ctx)(id)).then(|| {
            row_button(
                SharedString::from(format!("settle-{id}")),
                Icon::Check,
                "Settle",
            )
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_settle(SidebarEvent::Act(id, FocusOp::Settle), window, cx)
            })
        });
        peek::quiets(
            row_actions(&group_name, selected, gpui::Rems::ZERO)
                .child(menu_button(id, cx))
                .children(settle),
            cx.props.peek,
        )
    });
    let no_window = a.detached.then(|| {
        marker(
            SharedString::from(format!("no-window-{}", a.id)),
            icon(Icon::WindowOff, style::icon::I12).text_color(style::faint()),
            "In no window; select it to open one",
        )
    });
    // The stop tag and time, which the hover strip covers: as wide as the
    // strip, so the markers before it stay in view under the pointer.
    let strip = style::r(21. * buttons as f32 + 2.);
    let strip = if buttons > 0 { strip } else { gpui::Rems::ZERO };
    let tail = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_end()
        .gap(style::r(8.))
        .min_w(strip)
        .children(stop)
        .children(time);
    let markers = (draft.is_some() || no_window.is_some()).then(|| {
        peek::quiets(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(style::r(8.))
                .children(draft)
                .children(no_window),
            cx.props.peek,
        )
    });
    // Before the tail, which keeps it clear of the hover strip.
    let chip = (cx.props.chips.agent(a.id, &a.beside))
        .map(|c| runaway(format!("heat-{}", a.id), c, false, cx));
    // A chip takes the ports' place: their job's menu still lists them.
    let ports = chip
        .is_none()
        .then(|| {
            ports_badge(
                &format!("ag-{}", a.id),
                &cx.props.ports.agent(a.id, &a.beside),
                cx,
            )
        })
        .flatten();
    let frame = line_frame(SharedString::from(format!("agent-{}", a.id)), selected);
    let frame = match row {
        Some(_) => on_right_click(frame, a.id, cx),
        None => frame,
    };
    peek::hook(frame, a, selected, cx.props, self::detail, cx.now_ms)
        .group(group_name.clone())
        .child(
            l1().child(shortcut(n, selected))
                .child(tic(status_icon(glyph, style::icon::I14, color)))
                .child(harness_mark(
                    row.map_or(Harness::Claude, |r| r.harness),
                    selected,
                ))
                .child(
                    title(title_text)
                        .when(cause.is_some(), |d| d.font_weight(FontWeight::MEDIUM))
                        .text_color(match () {
                            _ if cause.is_some() => style::strong(),
                            _ if selected => style::text(),
                            _ if recede => style::muted(),
                            _ => style::text2(),
                        }),
                )
                .children(markers)
                .children(chip)
                .children(ports)
                .child(tail)
                .children(actions),
        )
}

/// A small glyph on a line that says what it means on hover.
fn marker(id: SharedString, glyph: gpui::Svg, tip: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip, cx))
        .child(glyph)
}

/// A runaway's chip on a line or, `bare`, a folded heading: a click opens
/// the agent's menu, or the job's.
fn runaway(id: String, chip: &crate::resources::Chip, bare: bool, cx: &Ctx) -> Stateful<Div> {
    let on_open = cx.on_event.clone();
    let target = match chip.target {
        crate::resources::ChipTarget::Agent(session) => menu::MenuTarget::Session(session),
        crate::resources::ChipTarget::Job { pid, start_us } => {
            menu::MenuTarget::Process { pid, start_us }
        }
    };
    let chip = crate::resources::view::chip(id, chip, bare).on_click(
        move |event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_open(
                SidebarEvent::OpenMenu(target.clone(), event.position()),
                window,
                cx,
            )
        },
    );
    peek::quiets(chip, cx.props.peek)
}

/// A line's title, cut short with an ellipsis.
fn title(text: String) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .ty(style::ty::UI)
        .child(SharedString::from(text))
}

/// The session's harness mark, dimmed unless its line is selected.
fn harness_mark(harness: Harness, selected: bool) -> AnyElement {
    crate::harness::mark(
        harness,
        style::icon::I14,
        if selected {
            style::text()
        } else {
            style::muted()
        },
        if selected { 1. } else { 0.6 },
    )
}

#[allow(clippy::too_many_arguments)]
fn terminal_line(
    id: SharedString,
    n: Option<usize>,
    selected: bool,
    name: String,
    lifecycle: Option<TerminalLifecycle>,
    mark: Mark,
    panes: usize,
    close: Option<TerminalId>,
    chip: Option<&crate::resources::Chip>,
    ports: &[crate::resources::LinePort],
    cx: &Ctx,
) -> Stateful<Div> {
    let live = lifecycle.as_ref().is_none_or(|l| {
        matches!(
            l,
            TerminalLifecycle::Starting {}
                | TerminalLifecycle::Running {}
                | TerminalLifecycle::Blocked { .. }
        )
    });
    let tag = lifecycle.as_ref().and_then(shell_tag);
    let flag = mark_flag(mark);
    let can_act = cx.props.can_act;
    let on_close = cx.on_event.clone();
    let group_name = SharedString::from(format!("ln-{id}"));
    let covers = can_act && close.is_some();
    // The close button covers the line's end; what it covers hides.
    let covered = |d: Div| {
        d.when(covers, |d| {
            d.group_hover(group_name.clone(), |s| s.invisible())
        })
    };
    let close = close.filter(|_| can_act).map(|terminal| {
        row_actions(&group_name, selected, gpui::Rems::ZERO).child(
            row_button(
                SharedString::from(format!("close-{terminal}")),
                Icon::X,
                "Close",
            )
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_close(SidebarEvent::CloseShell(terminal), window, cx)
            }),
        )
    });
    let chip = chip.map(|c| runaway(format!("heat-{id}"), c, false, cx));
    let ports = chip
        .is_none()
        .then(|| ports_badge(&id, ports, cx))
        .flatten();
    // What the close button covers: as wide as it, so the chip before it
    // stays in view under the pointer.
    let tail = div()
        .flex_none()
        .flex()
        .items_center()
        .justify_end()
        .gap(style::r(8.))
        .when(covers, |d| d.min_w(style::r(21. + 2.)))
        .children(flag.map(|f| covered(div().flex_none().child(f))))
        .children(tag.map(|(tag, color)| covered(time_label(tag, color))))
        .children((panes > 1).then(|| time_label(format!("{panes} panes"), style::faint())));
    line_frame(id, selected).group(group_name.clone()).child(
        l1().child(shortcut(n, selected))
            .child(tic(icon(Icon::Terminal, style::icon::I13).text_color(
                if live { style::muted() } else { style::faint() },
            )))
            .child(div().flex_none().w(style::r(14.)))
            .child(
                title(name)
                    .ty(style::ty::CAPTION.mono())
                    .text_color(match () {
                        _ if selected || mark == Mark::Bell => style::text(),
                        _ => style::muted(),
                    }),
            )
            .children(chip)
            .children(ports)
            .child(tail)
            .children(close),
    )
}

/// A line's ports: the first, a web page's in the accent, and how many
/// more, which its tooltip lists. A click opens a web page; any other,
/// or a right-click, opens the menu of the job listening, which offers
/// to open or copy each of its ports.
fn ports_badge(id: &str, ports: &[crate::resources::LinePort], cx: &Ctx) -> Option<Stateful<Div>> {
    let first = *ports.first()?;
    let mut jobs: Vec<(i32, u64)> = ports.iter().map(|p| p.job).collect();
    jobs.sort_unstable();
    jobs.dedup();
    let target = match jobs.as_slice() {
        [(pid, start_us)] => menu::MenuTarget::Process {
            pid: *pid,
            start_us: *start_us,
        },
        _ => menu::MenuTarget::Jobs(jobs),
    };
    let mut tip: Vec<String> = ports
        .iter()
        .map(|p| match p.web {
            Some(true) => format!("localhost:{} · a web page", p.port),
            Some(false) => format!("localhost:{} · not a web page", p.port),
            None => format!("localhost:{}", p.port),
        })
        .collect();
    tip.push(if first.opens() {
        format!("Click to open {}", first.url())
    } else {
        "Click to open or copy".to_owned()
    });
    let tip = SharedString::from(tip.join("\n"));
    let color = if first.opens() {
        style::accent()
    } else {
        style::muted()
    };
    let (on_click, on_right) = (cx.on_event.clone(), cx.on_event.clone());
    let (click_target, right_target) = (target.clone(), target);
    let badge = div()
        .id(SharedString::from(format!("ports-{id}")))
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(3.))
        .ty(style::ty::CAPTION.mono())
        .cursor_pointer()
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip.clone(), cx))
        .on_click(move |event: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if first.opens() {
                cx.open_url(&first.url());
            } else {
                on_click(
                    SidebarEvent::OpenMenu(click_target.clone(), event.position()),
                    window,
                    cx,
                )
            }
        })
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                on_right(
                    SidebarEvent::OpenMenu(right_target.clone(), event.position),
                    window,
                    cx,
                )
            },
        )
        .child(
            div()
                .text_color(color)
                .hover(|s| s.underline())
                .child(SharedString::from(format!(":{}", first.port))),
        )
        .when(ports.len() > 1, |d| {
            d.child(
                div()
                    .text_color(style::faint())
                    .child(SharedString::from(format!("+{}", ports.len() - 1))),
            )
        });
    Some(peek::quiets(badge, cx.props.peek))
}

/// A process Chasm didn't start, at the end of its worktree's card: its
/// command, faint, how many processes it started, and its ports or runaway
/// chip. A click opens its menu.
fn stray_line(stray: &crate::resources::StrayLine, cx: &Ctx) -> Stateful<Div> {
    let id = format!("stray-{}-{}", stray.pid, stray.start_us);
    let target = menu::MenuTarget::Process {
        pid: stray.pid,
        start_us: stray.start_us,
    };
    let chip = (stray.chip.as_ref()).map(|c| runaway(format!("heat-{id}"), c, false, cx));
    let ports = chip
        .is_none()
        .then(|| ports_badge(&id, &stray.ports, cx))
        .flatten();
    let (on_click, on_right) = (cx.on_event.clone(), cx.on_event.clone());
    let (click_target, right_target) = (target.clone(), target);
    line_frame(SharedString::from(id), false)
        .on_click(move |event: &ClickEvent, window, cx| {
            on_click(
                SidebarEvent::OpenMenu(click_target.clone(), event.position()),
                window,
                cx,
            )
        })
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                on_right(
                    SidebarEvent::OpenMenu(right_target.clone(), event.position),
                    window,
                    cx,
                )
            },
        )
        .child(
            l1().child(shortcut(None, false))
                .child(tic(
                    icon(Icon::TerminalDashed, style::icon::I13).text_color(style::faint())
                ))
                .child(div().flex_none().w(style::r(14.)))
                .child(
                    title(stray.command.clone())
                        .ty(style::ty::CAPTION.mono())
                        .text_color(style::faint()),
                )
                .children(
                    (stray.more > 0)
                        .then(|| time_label(format!("+{}", stray.more), style::faint())),
                )
                .children(chip)
                .children(ports)
                .child(time_label("outside Chasm".to_owned(), style::faint())),
        )
}

/// A removed worktree processes Chasm didn't start still run in: its
/// branch struck through, and their lines.
fn removed_card(gone: &chasm_protocol::GoneWorktree, cx: &Ctx) -> Div {
    let label = gone.branch.clone().unwrap_or_else(|| {
        std::path::Path::new(&gone.worktree.path)
            .file_name()
            .map_or_else(
                || gone.worktree.path.clone(),
                |n| n.to_string_lossy().into_owned(),
            )
    });
    card_frame(false, false)
        .child(
            div()
                .flex()
                .items_center()
                .gap(style::r(7.))
                .h(style::r(24.))
                .pl(style::r(7.))
                .pr(style::r(8.))
                .child(
                    icon(Icon::Branch, style::icon::I13)
                        .flex_none()
                        .text_color(style::alpha(style::faint(), 0.7)),
                )
                .child(
                    div()
                        .flex_initial()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .ty(style::ty::CAPTION.mono())
                        .text_color(style::muted())
                        .line_through()
                        .child(SharedString::from(label)),
                )
                .child(time_label("removed".to_owned(), style::faint())),
        )
        .children((cx.props.strays.of_removed(gone).iter()).map(|s| stray_line(s, cx)))
}

/// The strip of buttons over the end of a line's first row, shown while
/// its `group` is hovered, on the line's own background with a fade
/// before it, so a long title runs under it. Its end sits `right` in
/// from the row's edge.
///
/// Hidden by visibility, never by display: GPUI hit-tests again between
/// prepaint and paint, so when the rows move under the pointer an
/// element can have no display in one and some in the other, and one
/// painted without being prepainted panics.
fn row_actions(group: &SharedString, selected: bool, right: gpui::Rems) -> Div {
    let bg = if selected {
        style::sel()
    } else {
        style::hover()
    };
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .right(right)
        .flex()
        .items_center()
        .gap(px(1.))
        .pl(style::r(4.))
        .bg(bg)
        .invisible()
        .group_hover(group.clone(), |s| s.visible())
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(style::r(-14.))
                .w(style::r(14.))
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(style::alpha(bg, 0.), 0.),
                    linear_color_stop(bg, 1.),
                )),
        )
}

/// A button of a hover strip: `glyph`, muted until hovered, and `tip`.
fn row_button(id: SharedString, glyph: Icon, tip: &'static str) -> Stateful<Div> {
    let group = SharedString::from(format!("{id}-button"));
    div()
        .id(id)
        .group(group.clone())
        .flex_none()
        .w(style::r(20.))
        .h(style::r(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R4)
        .border_1()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|s| s.bg(style::sel()).border_color(style::edge()))
        .tooltip_beside(move |_, cx| crate::tabs::tip(tip, cx))
        .child(
            icon(glyph, style::icon::I12)
                .text_color(style::muted())
                .group_hover(group, |s| s.text_color(style::text())),
        )
}

/// The label and color of a shell's lifecycle, or none while it runs.
pub fn shell_tag(lifecycle: &TerminalLifecycle) -> Option<(String, Rgba)> {
    match lifecycle {
        TerminalLifecycle::Running {} => None,
        TerminalLifecycle::Starting {} => Some(("starting".into(), style::faint())),
        TerminalLifecycle::Exited {
            signal: Some(signal),
            ..
        } => Some((format!("killed ({signal})"), style::wait())),
        TerminalLifecycle::Exited {
            status: Some(0) | None,
            ..
        } => Some(("exited".into(), style::faint())),
        TerminalLifecycle::Exited {
            status: Some(status),
            ..
        } => Some((format!("exited {status}"), style::wait())),
        TerminalLifecycle::Failed { .. } => Some(("failed".into(), style::fail())),
        TerminalLifecycle::Blocked { .. } => Some(("unreachable".into(), style::wait())),
    }
}

/// A terminal mark's flag: a bell, or a dot for a finished command.
pub fn mark_flag(mark: Mark) -> Option<AnyElement> {
    match mark {
        Mark::Bell => Some(
            icon(Icon::Bell, style::icon::I11)
                .text_color(style::wait())
                .into_any_element(),
        ),
        Mark::Command => Some(
            div()
                .flex_none()
                .size(style::r(6.))
                .rounded_full()
                .bg(style::muted())
                .into_any_element(),
        ),
        Mark::None => None,
    }
}

pub fn status_dot(color: Rgba, ring: bool) -> Div {
    div()
        .flex_none()
        .size(style::r(8.))
        .rounded_full()
        .bg(color)
        .when(ring, |d| d.border_1().border_color(style::text()))
}

/// `path` with the home directory shown as `~`.
pub fn tilde(path: &str) -> String {
    let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
        return path.to_owned();
    };
    match std::path::Path::new(path).strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use chasm_model::{InterruptReason, RunOutcome};
    use chasm_protocol::{AttentionRank, AttentionReason, EffectiveAttention, SessionStatus};

    use super::menu::tests::row;
    use super::{IdleStop, agent_glyph, process_tip, status_label};
    use crate::icons::Icon;

    fn ended(outcome: RunOutcome) -> SessionStatus {
        SessionStatus::Ended {
            outcome,
            at_ms: 0,
            stopped: false,
            rebooted: false,
            starting: false,
            lost: false,
        }
    }

    #[test]
    fn a_faint_ring_has_no_process_and_says_why() {
        let hour = IdleStop(Some(3600));
        let label = |r: &super::AgentRow| status_label(Some(r), true).2;
        let tip = |r: &super::AgentRow| process_tip(r, 0, hour, None).unwrap();

        let off = row(ended(RunOutcome::IdleStopped {}));
        assert_eq!(agent_glyph(Some(&off)).0, Icon::StatusIdle);
        assert_eq!(label(&off), "Idle · process stopped");
        assert!(tip(&off).starts_with("Chasm stopped the agent after an hour idle ("));
        assert!(tip(&off).ends_with("with the whole conversation and your permissions."));

        // The first reason stays across a reboot.
        let rebooted = row(SessionStatus::Ended {
            outcome: RunOutcome::IdleStopped {},
            at_ms: 0,
            stopped: false,
            rebooted: true,
            starting: false,
            lost: false,
        });
        assert!(tip(&rebooted).contains("idle (") && tip(&rebooted).contains("restarted since"));

        let killed = RunOutcome::Exited {
            status: None,
            signal: Some(15),
        };
        let quiet = row(ended(killed.clone()));
        assert!(tip(&quiet).contains("killed by signal 15). It was idle, so nothing"));
        let stopped = row(SessionStatus::Ended {
            outcome: killed,
            at_ms: 0,
            stopped: true,
            rebooted: false,
            starting: false,
            lost: false,
        });
        assert!(tip(&stopped).starts_with("You stopped the agent's process at "));

        let reboot = row(ended(RunOutcome::Interrupted {
            reason: InterruptReason::HostRestart,
        }));
        assert!(tip(&reboot).starts_with("The machine restarted, so"));

        // A lost turn needs the user, and doesn't say nothing was lost,
        // even with its attention set aside.
        let mut lost = row(SessionStatus::Ended {
            outcome: RunOutcome::Exited {
                status: None,
                signal: Some(9),
            },
            at_ms: 0,
            stopped: false,
            starting: false,
            lost: true,
            rebooted: false,
        });
        assert!(!tip(&lost).contains("nothing was lost"));
        lost.effective = Some(EffectiveAttention {
            rank: AttentionRank::NeedsYou,
            reason: AttentionReason::RunLost { interrupt: None },
            cause_id: "run:x:1:lost".into(),
            cause_ms: 0,
        });
        assert_eq!(agent_glyph(Some(&lost)).0, Icon::StatusFailed);
        assert_eq!(label(&lost), "Stopped unexpectedly");

        // A prompt sent to it starts it again.
        let starting = row(SessionStatus::Ended {
            outcome: RunOutcome::IdleStopped {},
            at_ms: 0,
            stopped: false,
            starting: true,
            lost: false,
            rebooted: false,
        });
        assert_eq!(agent_glyph(Some(&starting)).0, Icon::StatusRunning);
        assert_eq!(label(&starting), "Starting the agent…");
        assert_eq!(process_tip(&starting, 0, hour, None), None);
    }

    #[test]
    fn a_live_agent_says_what_keeps_its_process() {
        let hour = IdleStop(Some(3600));
        let working = row(SessionStatus::Working {});
        assert_eq!(status_label(Some(&working), true).2, "Working");
        let mut idle = row(SessionStatus::Idle {});
        idle.last_activity_ms = 1;
        assert_eq!(
            process_tip(&idle, 3 * 60_000 + 1, hour, None).unwrap(),
            "The agent's process is running · idle for 3m · Chasm stops it after an hour idle"
        );
        idle.background = Some("pnpm dev".into());
        assert_eq!(agent_glyph(Some(&idle)).0, Icon::StatusBackground);
        assert_eq!(status_label(Some(&idle), true).2, "Idle · pnpm dev running");
        assert_eq!(
            process_tip(&idle, 0, hour, None).unwrap(),
            "The agent's process is running · Chasm keeps it running while pnpm dev runs"
        );
        let mut settled = row(SessionStatus::Idle {});
        settled.disposition = Some(chasm_protocol::Disposition::Settled { since_ms: 0 });
        assert_eq!(status_label(Some(&settled), true).2, "Settled");
    }

    #[test]
    fn the_sidebar_grows_with_the_text_within_its_share_of_the_window() {
        use super::{WIDTH, width};
        // Drawn px, as the window has them.
        let drawn = |zoom: f32, window: f32| width(zoom, window) * zoom;
        // At the design's size, or smaller, it keeps its width anywhere.
        assert_eq!(width(1., 600.), WIDTH);
        assert_eq!(width(0.79, 600.), WIDTH);
        // Larger, it grows with the text in a wide window...
        assert!((drawn(1.57, 1600.) - WIDTH * 1.57).abs() < 0.01);
        // ...up to its share of a narrower one...
        assert!((drawn(1.57, 1000.) - 400.).abs() < 0.01);
        // ...and is never drawn narrower than at the design's size.
        assert!((drawn(1.57, 700.) - WIDTH).abs() < 0.01);
    }

    #[test]
    fn wakes_in_is_brief() {
        let now = 10 * 86_400_000;
        let until = |ms: i64| super::wakes_in(now + ms, now);
        assert_eq!(until(0), "waking");
        assert_eq!(until(1), "in 1m");
        assert_eq!(until(5 * 60_000), "in 5m");
        assert_eq!(until(3 * 3_600_000), "in 3h");
        assert_eq!(until(2 * 86_400_000), "in 2d");
    }

    #[test]
    fn pips_that_dont_fit_leave_a_count_those_that_need_you_kept_first() {
        use super::fit_pips;
        // "+N" as wide as a pip.
        let marker = |_| 20.;
        let shown = |required: &[bool], room| {
            let mask = fit_pips(required, room, marker);
            let hidden = mask.iter().filter(|s| !**s).count();
            (mask, hidden)
        };
        let none = [false; 5];
        // Room for all five: 5 × 20 + 4 × 3.
        assert_eq!(shown(&none, 112.), (vec![true; 5], 0));
        // A pixel short: three and "+2", in order.
        assert_eq!(
            shown(&none, 111.),
            (vec![true, true, true, false, false], 2)
        );
        // An agent that needs the user shows ahead of others in the way.
        let mut late = none;
        late[4] = true;
        assert_eq!(
            shown(&late, 111.),
            (vec![true, true, false, false, true], 2)
        );
        // With room for one pip and the count, the one that needs the user.
        assert_eq!(
            shown(&late, 43.),
            (vec![false, false, false, false, true], 4)
        );
        // More that need the user than fit: those that fit, and the count.
        assert_eq!(
            shown(&[true; 5], 43.),
            (vec![true, false, false, false, false], 4)
        );
        assert_eq!(shown(&none, 42.), (vec![false; 5], 5));
        assert_eq!(shown(&late, 0.), (vec![false; 5], 5));
        assert_eq!(shown(&[], 0.), (vec![], 0));
        // The count is measured for what it leaves out: three pips and
        // "+9" take 89 px; one less, two pips and a wider "+10" fit.
        let wide = |n: usize| if n >= 10 { 40. } else { 20. };
        let twelve = [false; 12];
        let count = |room| fit_pips(&twelve, room, wide).iter().filter(|s| **s).count();
        assert_eq!(count(89.), 3);
        assert_eq!(count(88.), 2);
        assert_eq!(count(85.), 1);
    }

    #[test]
    fn pr_colour_is_its_state_unless_checks_fail() {
        use chasm_protocol::{Checks, PrState, PullRequest};

        use crate::style;
        let pr = |state, checks| PullRequest {
            number: 1,
            url: String::new(),
            state,
            checks,
            review: None,
            head_sha: None,
            base: None,
        };
        let colour = |state, checks| super::pr_color(&pr(state, checks));
        assert_eq!(colour(PrState::Open, None), style::run());
        assert_eq!(
            colour(PrState::Draft, Some(Checks::Pending)),
            style::draft()
        );
        assert_eq!(colour(PrState::Open, Some(Checks::Failing)), style::fail());
        assert_eq!(colour(PrState::Draft, Some(Checks::Failing)), style::fail());
        // Merged is done with: its old checks don't matter.
        assert_eq!(
            colour(PrState::Merged, Some(Checks::Failing)),
            style::merged()
        );
        assert_eq!(colour(PrState::Closed, None), style::faint());
    }

    #[test]
    fn ago_is_brief() {
        let now = 10 * 86_400_000;
        let ago = |ms: i64| super::ago(now - ms, now);
        assert_eq!(ago(59_999), "now");
        assert_eq!(ago(-5_000), "now");
        assert_eq!(ago(5 * 60_000), "5m");
        assert_eq!(ago(3 * 3_600_000 + 1), "3h");
        assert_eq!(ago(2 * 86_400_000), "2d");
    }
}
