//! The minimal sidebar: projects, their worktrees, and a row per live
//! agent with its status and per shell with what it runs.

pub mod model;

use chasm_model::TerminalId;
use chasm_protocol::{ProjectId, SessionStatus, TerminalLifecycle, WorktreeRef};
use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, Rgba, SharedString, Stateful, Window, div,
    prelude::*, px,
};
pub use model::SidebarModel;
use model::{AgentRow, ProjectGroup, ShellRow, WorktreeGroup};

use crate::style;
use crate::workspace::Selection;

pub const WIDTH: f32 = 290.;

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

/// The sidebar.
pub fn render(
    model: &SidebarModel,
    props: &Props,
    on_event: impl Fn(SidebarEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let cx = Ctx {
        props,
        on_event: std::rc::Rc::new(on_event),
    };
    let mut list = div()
        .id("sidebar-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_2()
        .p_2();
    for project in &model.projects {
        list = list.child(project_card(project, &cx));
    }
    if !model.other.is_empty() || !model.other_shells.is_empty() {
        let mut card = card().child(header("Other", None));
        for agent in &model.other {
            card = card.child(agent_row(agent, &cx));
        }
        for shell in &model.other_shells {
            card = card.child(shell_row(shell, &cx));
        }
        list = list.child(card);
    }
    if model.projects.is_empty() && model.other.is_empty() && model.other_shells.is_empty() {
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
    div()
        .id("sidebar")
        .w(px(WIDTH))
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .bg(style::bg())
        .border_r_1()
        .border_color(style::border())
        .child(
            div()
                .flex_none()
                .h(px(40.))
                .px_3()
                .flex()
                .items_center()
                .border_b_1()
                .border_color(style::border())
                .text_size(px(12.))
                .text_color(style::muted())
                .font_weight(FontWeight::SEMIBOLD)
                .child("Agents"),
        )
        .child(list)
}

fn card() -> Div {
    div()
        // Full height inside the scrolling list.
        .flex_none()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .border_1()
        .border_color(style::border())
        .bg(style::panel())
        .overflow_hidden()
}

fn header(name: &str, path: Option<&str>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .pt(px(10.))
        .pb(px(6.))
        .child(
            div()
                .flex_none()
                .text_size(px(13.5))
                .font_weight(FontWeight::BOLD)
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

fn project_card(project: &ProjectGroup, cx: &Ctx) -> Div {
    let mut card = card().child(header(&project.name, Some(&project.root)));
    for worktree in &project.worktrees {
        card = card.child(worktree_row(&project.id, worktree, cx));
        for agent in &worktree.agents {
            card = card.child(agent_row(agent, cx));
        }
        for shell in &worktree.shells {
            card = card.child(shell_row(shell, cx));
        }
    }
    if !project.loose.is_empty() || !project.loose_shells.is_empty() {
        card = card.child(worktree_label("elsewhere", false, style::faint()));
        for agent in &project.loose {
            card = card.child(agent_row(agent, cx));
        }
        for shell in &project.loose_shells {
            card = card.child(shell_row(shell, cx));
        }
    }
    card.child(div().h(px(4.)))
}

fn worktree_row(project: &ProjectId, worktree: &WorktreeGroup, cx: &Ctx) -> AnyElement {
    let target = WorktreeRef {
        project: project.clone(),
        path: worktree.path.clone(),
    };
    let on_event = cx.on_event.clone();
    let id = SharedString::from(format!("new-shell-{}", worktree.path));
    let new_shell = target.clone();
    let can_act = cx.props.can_act;
    // Disabled, it still isn't a click on the row.
    let button =
        small_button(id, "+ shell", can_act).on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if can_act {
                on_event(SidebarEvent::NewShell(new_shell.clone()), window, cx)
            }
        });
    let in_view = cx.props.worktree == Some(&target);
    let on_event = cx.on_event.clone();
    let color = if in_view {
        style::text()
    } else {
        style::text2()
    };
    worktree_label(&worktree.label, worktree.main, color)
        .id(SharedString::from(format!("worktree-{}", worktree.path)))
        .mx_1()
        .pl(px(8.))
        .pr(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(in_view, |d| d.bg(style::alpha(style::accent(), 0.08)))
        .hover(|s| s.bg(style::hover()))
        .on_click(move |_: &ClickEvent, window, cx| {
            on_event(SidebarEvent::SelectWorktree(target.clone()), window, cx)
        })
        .child(button)
        .into_any_element()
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

fn worktree_label(label: &str, main: bool, color: Rgba) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .h(px(24.))
        .px_3()
        .child(
            div()
                .flex_none()
                .w(px(14.))
                .text_size(px(11.))
                .text_color(style::faint())
                .child("⎇"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.))
                .font_family(style::MONO)
                .text_color(color)
                .child(SharedString::from(label.to_owned())),
        )
        .children(main.then(|| {
            div()
                .flex_none()
                .px(px(6.))
                .rounded(px(9.))
                .border_1()
                .border_color(style::edge())
                .text_size(px(10.))
                .text_color(style::muted())
                .child("main")
        }))
}

fn agent_row(agent: &AgentRow, cx: &Ctx) -> AnyElement {
    let (tag, color) = status_tag(&agent.status);
    let is_selected = cx.props.selected == Some(Selection::Agent(agent.id));
    let id = agent.id;
    let on_event = cx.on_event.clone();
    let detail = agent
        .open_request
        .clone()
        .filter(|_| matches!(agent.status, SessionStatus::Blocked {}));
    div()
        .id(SharedString::from(format!("agent-{id}")))
        .flex()
        .items_center()
        .gap_2()
        .h(px(30.))
        .mx_1()
        .pl(px(28.))
        .pr_2()
        .rounded(px(6.))
        .cursor_pointer()
        .when(is_selected, |d| d.bg(style::sel()))
        .when(!is_selected, |d| d.hover(|s| s.bg(style::hover())))
        .on_click(move |_: &ClickEvent, window, cx| {
            on_event(SidebarEvent::Select(Selection::Agent(id)), window, cx)
        })
        .child(status_dot(color, agent.unseen))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(13.))
                .text_color(if is_selected {
                    style::text()
                } else {
                    style::text2()
                })
                .child(SharedString::from(agent.title.clone())),
        )
        .child(
            div()
                .flex_none()
                .max_w(px(110.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(11.5))
                .text_color(color)
                .child(SharedString::from(detail.unwrap_or_else(|| tag.to_owned()))),
        )
        .into_any_element()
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

fn shell_row(shell: &ShellRow, cx: &Ctx) -> AnyElement {
    let id = shell.id;
    let is_selected = cx.props.selected == Some(Selection::Terminal(id));
    let tag = shell_tag(&shell.lifecycle);
    let mark = (cx.props.mark)(id);
    let on_select = cx.on_event.clone();
    let on_close = cx.on_event.clone();
    let can_act = cx.props.can_act;
    let flag = match mark {
        Mark::Bell => Some(
            div()
                .flex_none()
                .text_size(px(11.))
                .text_color(style::wait())
                .child("●"),
        ),
        Mark::Activity => Some(
            div()
                .flex_none()
                .size(px(6.))
                .rounded_full()
                .bg(style::muted()),
        ),
        Mark::None => None,
    };
    let close =
        small_button(SharedString::from(format!("close-{id}")), "×", can_act).when(can_act, |b| {
            b.on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_close(SidebarEvent::CloseShell(id), window, cx)
            })
        });
    div()
        .id(SharedString::from(format!("shell-{id}")))
        .flex()
        .items_center()
        .gap_2()
        .h(px(30.))
        .mx_1()
        .pl(px(26.))
        .pr_1()
        .rounded(px(6.))
        .cursor_pointer()
        .when(is_selected, |d| d.bg(style::sel()))
        .when(!is_selected, |d| d.hover(|s| s.bg(style::hover())))
        .on_click(move |_: &ClickEvent, window, cx| {
            on_select(SidebarEvent::Select(Selection::Terminal(id)), window, cx)
        })
        .child(
            div()
                .flex_none()
                .w(px(16.))
                .whitespace_nowrap()
                .text_size(px(11.))
                .font_family(style::MONO)
                .text_color(if shell.is_live() {
                    style::muted()
                } else {
                    style::faint()
                })
                .child(">_"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(12.5))
                .font_family(style::MONO)
                .text_color(match () {
                    _ if is_selected => style::text(),
                    _ if shell.is_live() => style::text2(),
                    _ => style::muted(),
                })
                .child(SharedString::from(shell.name().to_owned())),
        )
        .children(flag)
        .children(tag.map(|(tag, color)| {
            div()
                .flex_none()
                .text_size(px(11.5))
                .text_color(color)
                .child(SharedString::from(tag))
        }))
        .child(close)
        .into_any_element()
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
