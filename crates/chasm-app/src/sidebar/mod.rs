//! The minimal sidebar: projects, their worktrees, and a row per live
//! agent with its status.

pub mod model;

use chasm_model::SessionId;
use chasm_protocol::SessionStatus;
use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, Rgba, SharedString, Stateful, Window, div,
    prelude::*, px,
};
pub use model::SidebarModel;
use model::{AgentRow, ProjectGroup, WorktreeGroup};

use crate::style;

pub const WIDTH: f32 = 290.;

type OnSelect = std::rc::Rc<dyn Fn(SessionId, &mut Window, &mut App)>;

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

/// The sidebar. `loaded` is false until the first `Index` snapshot.
pub fn render(
    model: &SidebarModel,
    loaded: bool,
    selected: Option<SessionId>,
    on_select: impl Fn(SessionId, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let on_select: OnSelect = std::rc::Rc::new(on_select);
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
        list = list.child(project_card(project, selected, &on_select));
    }
    if !model.other.is_empty() {
        let mut card = card().child(header("Other", None));
        for agent in &model.other {
            card = card.child(agent_row(agent, selected, &on_select));
        }
        list = list.child(card);
    }
    if model.projects.is_empty() && model.other.is_empty() {
        let text = if loaded {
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

fn project_card(project: &ProjectGroup, selected: Option<SessionId>, on_select: &OnSelect) -> Div {
    let mut card = card().child(header(&project.name, Some(&project.root)));
    for worktree in &project.worktrees {
        card = card.child(worktree_row(worktree));
        for agent in &worktree.agents {
            card = card.child(agent_row(agent, selected, on_select));
        }
    }
    if !project.loose.is_empty() {
        card = card.child(worktree_label("elsewhere", false, style::faint()));
        for agent in &project.loose {
            card = card.child(agent_row(agent, selected, on_select));
        }
    }
    card.child(div().h(px(4.)))
}

fn worktree_row(worktree: &WorktreeGroup) -> Div {
    worktree_label(&worktree.label, worktree.main, style::text2())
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

fn agent_row(agent: &AgentRow, selected: Option<SessionId>, on_select: &OnSelect) -> AnyElement {
    let (tag, color) = status_tag(&agent.status);
    let is_selected = selected == Some(agent.id);
    let id = agent.id;
    let on_select = on_select.clone();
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
        .on_click(move |_: &ClickEvent, window, cx| on_select(id, window, cx))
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
