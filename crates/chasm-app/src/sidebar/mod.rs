//! The Focus sidebar: a card per worktree of each project, with a line
//! per agent and per tab of terminals, in the order of its tab strip.

pub mod focus;
pub mod model;

use focus::{AgentLine, Card, FocusModel, FocusProject, Line, LineKind, Tone};
use chasm_model::TerminalId;
use chasm_protocol::{
    AttentionRank, AttentionReason, SessionStatus, TerminalLifecycle, WorktreeRef,
};
use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, Rgba, SharedString, Stateful, Window, div,
    prelude::*, px,
};
use model::AgentRow;
pub use model::SidebarModel;

use crate::icons::{Icon, icon};
use crate::style;
use crate::workspace::Selection;

pub const WIDTH: f32 = 320.;

/// What a click in the sidebar asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarEvent {
    Select(Selection),
    /// A worktree's line: its last tab.
    SelectWorktree(WorktreeRef),
    NewShell(WorktreeRef),
    CloseShell(TerminalId),
}

/// What a shell did while it wasn't in view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    /// New output.
    Activity,
    /// It rang its bell, as a finished command does.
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
}

type OnEvent = std::rc::Rc<dyn Fn(SidebarEvent, &mut Window, &mut App)>;

struct Ctx<'a> {
    props: &'a Props<'a>,
    on_event: OnEvent,
    now_ms: i64,
}

/// The label and color of a session's status.
pub fn status_tag(status: &SessionStatus) -> (&'static str, Rgba) {
    match status {
        SessionStatus::New {} => ("new", style::faint()),
        SessionStatus::Idle {} => ("idle", style::muted()),
        SessionStatus::Working {} => ("working", style::run()),
        SessionStatus::Blocked {} => ("needs input", style::wait()),
        SessionStatus::Ended {} => ("ended", style::faint()),
        SessionStatus::Failed { .. } => ("failed", style::fail()),
    }
}

/// The sidebar: a heading per project over a card per worktree.
pub fn render(
    focus: &FocusModel,
    props: &Props,
    on_event: impl Fn(SidebarEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let cx = Ctx {
        props,
        on_event: std::rc::Rc::new(on_event),
        now_ms: now_ms(),
    };
    let mut list = div()
        .id("sidebar-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .px(px(8.))
        .pb(px(10.));
    for project in &focus.projects {
        list = list.child(project_heading(project)).child(
            project_body()
                .children(project.cards.iter().map(|c| card(c, &cx)))
                .when(!project.elsewhere.is_empty(), |b| {
                    b.child(loose_card("elsewhere", &project.elsewhere, &cx))
                }),
        );
    }
    if !focus.other.is_empty() {
        list = list
            .child(heading("Other", None))
            .child(project_body().child(loose_card("outside projects", &focus.other, &cx)));
    }
    if focus.projects.is_empty() && focus.other.is_empty() {
        let text = if props.loaded {
            "No projects yet. Add one with `chasm ctl project add <path>`."
        } else {
            "Loading…"
        };
        list = list.child(
            div()
                .p_3()
                .text_size(px(12.))
                .text_color(style::faint())
                .child(text),
        );
    }
    let needs_you = (focus.needs_you > 0).then(|| {
        let n = focus.needs_you;
        div()
            .ml_auto()
            .flex_none()
            .text_size(px(11.5))
            .font_weight(FontWeight::NORMAL)
            .text_color(style::wait())
            .child(SharedString::from(format!(
                "{n} need{} you",
                if n == 1 { "s" } else { "" }
            )))
    });
    div()
        .id("sidebar")
        .w(px(WIDTH))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .bg(style::panel())
        .border_r_1()
        .border_color(style::border())
        .child(
            div()
                .flex_none()
                .h(px(40.))
                .px_3()
                .flex()
                .items_center()
                .text_size(px(12.))
                .text_color(style::muted())
                .font_weight(FontWeight::SEMIBOLD)
                .child("Agents")
                .children(needs_you),
        )
        .child(list)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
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

fn heading(name: &str, path: Option<&str>) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .h(px(32.))
        .mt(px(4.))
        .px(px(6.))
        .child(
            div()
                .flex_none()
                .max_w(px(160.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(style::text())
                .child(SharedString::from(name.to_owned())),
        )
        .children(path.map(|p| {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(11.))
                .font_family(style::MONO)
                .text_color(style::faint())
                .child(SharedString::from(tilde(p)))
        }))
}

fn project_heading(project: &FocusProject) -> Div {
    let n = project.attention.needs_you;
    heading(&project.group.name, Some(&project.group.root)).children((n > 0).then(|| {
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .text_size(px(11.5))
            .text_color(style::wait())
            .child(icon(Icon::StatusApproval, 11.).text_color(style::wait()))
            .child(SharedString::from(format!(
                "{n} need{} you",
                if n == 1 { "s" } else { "" }
            )))
    }))
}

fn project_body() -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(4.))
        .mt(px(2.))
        .mb(px(8.))
        .ml(px(12.))
        .pl(px(7.))
        .border_l_1()
        .border_color(style::border())
}

/// A tooltip of one line of text.
struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(style::edge())
            .bg(style::panel2())
            .text_size(px(11.5))
            .font_family(style::MONO)
            .text_color(style::text2())
            .child(self.0.clone())
    }
}

fn card_frame(on: bool, quiet: bool) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .when(!quiet, |d| d.pt(px(2.)).pb(px(3.)))
        .rounded(px(8.))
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
    let can_act = cx.props.can_act;
    let name_color = match () {
        _ if on => style::text(),
        _ if quiet => style::muted(),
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
            .gap(px(6.))
            .text_size(px(11.))
            .font_family(style::MONO);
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
    // The hover action takes the time's place, as the prototype's overlay.
    let time = card.time.map(|t| {
        div()
            .id("time")
            .flex_none()
            .when(can_act, |d| {
                d.group_hover(group_name.clone(), |s| s.hidden())
            })
            .text_size(px(11.5))
            .text_color(match t.tone {
                Tone::NeedsYou => style::wait(),
                Tone::Working => style::run(),
                Tone::Unread | Tone::Quiet => style::faint(),
            })
            .child(SharedString::from(ago(t.ms, cx.now_ms)))
    });
    let tip = SharedString::from(tilde(&group.path));
    let header_id = SharedString::from(format!("worktree-{}", group.path));
    let on_select = cx.on_event.clone();
    let on_new = cx.on_event.clone();
    let select = worktree.clone();
    let new_shell = worktree.clone();
    let add = div()
        .id(SharedString::from(format!("new-shell-{}", group.path)))
        .flex_none()
        .size(px(18.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .text_color(style::muted())
        .hidden()
        .when(can_act, |b| {
            b.group_hover(group_name.clone(), |s| s.flex())
                .cursor_pointer()
                .hover(|s| s.bg(style::sel()).text_color(style::text()))
                .on_click(move |_: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    on_new(SidebarEvent::NewShell(new_shell.clone()), window, cx)
                })
        })
        .child(icon(Icon::Plus, 12.).text_color(style::muted()));
    let header = div()
        .id(header_id)
        .group(group_name)
        .flex()
        .items_center()
        .gap(px(7.))
        .h(px(24.))
        .pl(px(7.))
        .pr(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
        .on_click(move |_: &ClickEvent, window, cx| {
            on_select(SidebarEvent::SelectWorktree(select.clone()), window, cx)
        })
        .child(
            icon(Icon::Branch, 13.)
                .text_color(style::alpha(style::faint(), if quiet { 0.7 } else { 1. })),
        )
        .child(
            div()
                .flex_initial()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(11.5))
                .font_family(style::MONO)
                .text_color(name_color)
                .hover(|s| s.text_color(style::text()))
                .child(SharedString::from(if group.detached {
                    format!("{} (detached)", group.label)
                } else {
                    group.label.clone()
                })),
        )
        .children(
            group
                .main
                .then(|| icon(Icon::Home, 11.).text_color(style::faint())),
        )
        .children(diff)
        .child(div().flex_1())
        .children(time)
        .child(add);
    card_frame(on, quiet)
        .child(header)
        .children(card.lines.iter().map(|l| line(l, cx)))
}

/// Lines outside every listed worktree, under `label`.
fn loose_card(label: &str, lines: &[Line], cx: &Ctx) -> Div {
    card_frame(false, false)
        .child(
            div()
                .flex()
                .items_center()
                .h(px(24.))
                .pl(px(7.))
                .text_size(px(11.5))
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
            | AttentionReason::SpawnFailed { .. }
            | AttentionReason::RunLost { .. } => (Icon::StatusFailed, style::fail()),
            AttentionReason::TurnCompleted {} => (Icon::StatusDone, style::text()),
        };
    }
    match row.status {
        SessionStatus::Working {} => (Icon::StatusRunning, style::run()),
        SessionStatus::Failed { .. } => (Icon::StatusFailed, style::fail()),
        SessionStatus::Ended {} => (Icon::StatusStopped, style::faint()),
        SessionStatus::New {} => (Icon::StatusIdle, style::faint()),
        SessionStatus::Idle {} | SessionStatus::Blocked {} => (Icon::StatusIdle, style::muted()),
    }
}

/// What an agent that needs the user waits on, in one line.
fn detail(row: &AgentRow) -> Option<String> {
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
        AttentionReason::RateLimited { .. } => "Rate limited".into(),
        AttentionReason::TurnFailed { message } | AttentionReason::SpawnFailed { message } => {
            message
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("Failed")
                .to_owned()
        }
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
        .ml(px(8.))
        .pl(px(6.))
        .pr(px(8.))
        .py(px(3.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(selected, |d| d.bg(style::sel()))
        .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
}

fn l1() -> Div {
    div().flex().items_center().gap(px(8.)).h(px(20.))
}

fn shortcut(n: Option<usize>, selected: bool) -> Div {
    div()
        .flex_none()
        .w(px(10.))
        .flex()
        .justify_end()
        .text_size(px(11.))
        .font_family(style::MONO)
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
        .text_size(px(11.5))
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
                .max_by_key(|m| match m {
                    Mark::None => 0,
                    Mark::Activity => 1,
                    Mark::Bell => 2,
                })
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
    let urgent = cause.is_some_and(|c| c.rank == AttentionRank::NeedsYou);
    let working = row.is_some_and(|r| r.status == SessionStatus::Working {});
    // Lines that need nothing from the user recede.
    let recede = cause.is_none() && !selected;
    let title = row.map_or_else(
        || format!("Claude {}", model::short_id(a.id)),
        |r| r.title.clone(),
    );
    let time = row.and_then(|r| {
        let ms = cause.map_or(r.last_activity_ms, |c| c.cause_ms);
        (ms > 0).then_some(ms)
    });
    let time = time.map(|ms| {
        let color = match () {
            _ if urgent => style::wait(),
            _ if working => style::run(),
            _ => style::faint(),
        };
        time_label(ago(ms, cx.now_ms), color)
    });
    let detail = row.and_then(detail).map(|text| {
        div().flex().h(px(16.)).pl(px(48.)).min_w_0().child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(11.5))
                .text_color(style::muted())
                .child(SharedString::from(text)),
        )
    });
    let draft = row
        .is_some_and(|r| r.draft && !selected)
        .then(|| icon(Icon::Pencil, 11.).text_color(style::wait()));
    let no_window = a.detached.then(|| {
        div()
            .flex_none()
            .px(px(5.))
            .border_1()
            .border_color(style::border())
            .rounded(px(4.))
            .text_size(px(10.5))
            .text_color(style::faint())
            .child("No window")
    });
    line_frame(SharedString::from(format!("agent-{}", a.id)), selected)
        .child(
            l1().child(shortcut(n, selected))
                .child(icon(glyph, 14.).text_color(color))
                .child(icon(Icon::Claude, 14.).text_color(style::alpha(
                    style::claude(),
                    if selected { 1. } else { 0.6 },
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(13.))
                        .when(cause.is_some(), |d| d.font_weight(FontWeight::SEMIBOLD))
                        .text_color(match () {
                            _ if selected || cause.is_some() => style::text(),
                            _ if recede => style::muted(),
                            _ => style::text2(),
                        })
                        .child(SharedString::from(title)),
                )
                .children(draft)
                .children(no_window)
                .children(time),
        )
        .children(detail)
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
    cx: &Ctx,
) -> Stateful<Div> {
    let live = lifecycle.as_ref().is_none_or(|l| {
        matches!(
            l,
            TerminalLifecycle::Starting {} | TerminalLifecycle::Running {}
        )
    });
    let tag = lifecycle.as_ref().and_then(shell_tag);
    let flag = match mark {
        Mark::Bell => Some(
            icon(Icon::Bell, 11.)
                .text_color(style::wait())
                .into_any_element(),
        ),
        Mark::Activity => Some(
            div()
                .flex_none()
                .size(px(6.))
                .rounded_full()
                .bg(style::muted())
                .into_any_element(),
        ),
        Mark::None => None,
    };
    let can_act = cx.props.can_act;
    let on_close = cx.on_event.clone();
    let group_name = SharedString::from(format!("ln-{id}"));
    let close = close.filter(|_| can_act).map(|terminal| {
        div()
            .id(SharedString::from(format!("close-{terminal}")))
            .flex_none()
            .size(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .hidden()
            .group_hover(group_name.clone(), |s| s.flex())
            .hover(|s| s.bg(style::sel()))
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_close(SidebarEvent::CloseShell(terminal), window, cx)
            })
            .child(icon(Icon::X, 11.).text_color(style::muted()))
    });
    line_frame(id, selected).group(group_name.clone()).child(
        l1().child(shortcut(n, selected))
            .child(icon(Icon::Terminal, 13.).text_color(if live {
                style::muted()
            } else {
                style::faint()
            }))
            .child(div().flex_none().w(px(14.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(11.5))
                    .font_family(style::MONO)
                    .text_color(match () {
                        _ if selected || mark == Mark::Bell => style::text(),
                        _ => style::muted(),
                    })
                    .child(SharedString::from(name)),
            )
            .children(flag)
            .children(tag.map(|(tag, color)| {
                // The close button takes the tag's place on hover.
                time_label(tag, color).id("tag").when(close.is_some(), |d| {
                    d.group_hover(group_name.clone(), |s| s.hidden())
                })
            }))
            .children((panes > 1).then(|| time_label(format!("{panes} panes"), style::faint())))
            .children(close),
    )
}

/// A compact text button, dimmed and inert while `enabled` is false.
pub fn small_button(id: SharedString, label: &'static str, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(6.))
        .h(px(18.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(11.))
        .text_color(if enabled {
            style::muted()
        } else {
            style::faint()
        })
        .when(enabled, |b| {
            b.cursor_pointer()
                .hover(|s| s.bg(style::hover()).text_color(style::text()))
        })
        .child(label)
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
    }
}

pub fn status_dot(color: Rgba, ring: bool) -> Div {
    div()
        .flex_none()
        .size(px(8.))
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
