//! A list to pick from, with a search field over it: the window chooser
//! (every worktree and its tabs, as tmux's choose-tree) and the picker of
//! a worktree to open a shell in.
//!
//! The rows and their filtering don't need GPUI; the shell acts on what
//! is chosen.

use chasm_client::WorkspaceView;
use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_model::WindowId;
use chasm_protocol::WorktreeRef;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, Rgba, ScrollHandle, SharedString, Subscription, Window, actions, div, font,
    prelude::*, px,
};

use crate::icons::{Icon, icon};
use crate::sidebar::{self, SidebarModel};
use crate::style;
use crate::workspace;

actions!(chooser, [Next, Previous, Confirm, Dismiss]);

/// The chooser's key context.
pub const KEY_CONTEXT: &str = "Chooser";

/// After the editor's bindings, so these win in its search field.
pub fn init(cx: &mut App) {
    let field = format!("{KEY_CONTEXT} > Editor");
    for ctx in [Some(KEY_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("down", Next, ctx),
            KeyBinding::new("ctrl-n", Next, ctx),
            KeyBinding::new("up", Previous, ctx),
            KeyBinding::new("ctrl-p", Previous, ctx),
            KeyBinding::new("enter", Confirm, ctx),
            KeyBinding::new("escape", Dismiss, ctx),
        ]);
    }
}

/// What a row leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Shows the worktree: its active tab, or its offer of a new one.
    Worktree(WorktreeRef),
    /// Shows that tab of the worktree.
    Tab(WorktreeRef, WindowId),
    /// Opens a shell in a new tab of the worktree.
    NewShell(WorktreeRef),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub target: Target,
    /// The project's name, which heads its rows.
    pub project: String,
    /// A tab's mark: its most pressing agent's status, or none for a
    /// shell's.
    pub glyph: Option<(Icon, Rgba)>,
    /// A tab's pane count.
    pub panes: usize,
    /// The tab's number in its strip, for a tab.
    pub number: Option<usize>,
    /// The tab's name, or the worktree's branch.
    pub title: String,
    /// The project, and for a tab its worktree's branch.
    pub detail: String,
    pub path: String,
    /// What the window shows now.
    pub current: bool,
    /// A worktree's tab count, in the window chooser.
    pub tabs: Option<usize>,
}

/// Every listed worktree, each followed by its tabs in strip order. A
/// worktree with no tabs is listed too.
pub fn window_rows(
    model: &SidebarModel,
    view: Option<&WorkspaceView>,
    current: Option<&WorktreeRef>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    for project in &model.projects {
        for group in &project.worktrees {
            let worktree = WorktreeRef {
                project: project.id.clone(),
                path: group.path.clone(),
            };
            let tabs = view
                .and_then(|v| v.layouts.get(&worktree))
                .map_or_else(Vec::new, |l| {
                    workspace::tabs(l, model, |_| sidebar::Mark::default())
                });
            let here = current == Some(&worktree);
            rows.push(Row {
                target: Target::Worktree(worktree.clone()),
                project: project.name.clone(),
                glyph: None,
                panes: 0,
                number: None,
                title: group.label.clone(),
                detail: project.name.clone(),
                path: sidebar::tilde(&group.path),
                current: here && tabs.is_empty(),
                tabs: Some(tabs.len()),
            });
            for tab in tabs {
                rows.push(Row {
                    target: Target::Tab(worktree.clone(), tab.id),
                    project: project.name.clone(),
                    glyph: tab.agent.as_ref().map(|a| sidebar::agent_glyph(Some(a))),
                    panes: tab.panes.len(),
                    number: Some(tab.number),
                    title: tab.name,
                    detail: format!("{} › {}", project.name, group.label),
                    path: sidebar::tilde(&group.path),
                    current: here && tab.active,
                    tabs: None,
                });
            }
        }
    }
    rows
}

/// Every listed worktree, to open a shell in.
pub fn shell_rows(model: &SidebarModel, current: Option<&WorktreeRef>) -> Vec<Row> {
    model
        .projects
        .iter()
        .flat_map(|project| {
            project.worktrees.iter().map(move |group| {
                let worktree = WorktreeRef {
                    project: project.id.clone(),
                    path: group.path.clone(),
                };
                Row {
                    current: current == Some(&worktree),
                    target: Target::NewShell(worktree),
                    project: project.name.clone(),
                    glyph: None,
                    panes: 0,
                    number: None,
                    title: group.label.clone(),
                    detail: project.name.clone(),
                    path: sidebar::tilde(&group.path),
                    tabs: None,
                }
            })
        })
        .collect()
}

/// The rows that match `query`, by index, in order: each of its words is
/// somewhere in a row's project, branch, tab name or path, in any case.
pub fn filter(rows: &[Row], query: &str) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    rows.iter()
        .enumerate()
        .filter(|(_, row)| {
            let text = format!("{} {} {}", row.detail, row.title, row.path).to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        })
        .map(|(ix, _)| ix)
        .collect()
}

/// What ended the chooser, with the key that did, if one did: it is
/// still down when the chooser goes.
pub enum ChooserEvent {
    Chose(Target, Option<&'static str>),
    Dismissed(Option<&'static str>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Windows,
    NewShell,
}

pub struct Chooser {
    mode: Mode,
    rows: Vec<Row>,
    query: Entity<Editor>,
    /// The rows that match, by index.
    shown: Vec<usize>,
    /// The highlighted one of those.
    selected: usize,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _edits: Subscription,
}

impl EventEmitter<ChooserEvent> for Chooser {}

impl Focusable for Chooser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Chooser {
    pub fn new(mode: Mode, rows: Vec<Row>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.set_markdown(false, cx);
            editor.set_style(query_style(), cx);
            editor
        });
        let edits = cx.subscribe(&query, |this, _, event, cx| {
            if matches!(event, EditorEvent::Edited) {
                this.refilter(cx);
            }
        });
        window.focus(&query.read(cx).focus_handle(cx), cx);
        let shown: Vec<usize> = (0..rows.len()).collect();
        // It opens on what the window shows.
        let selected = rows.iter().position(|r| r.current).unwrap_or(0);
        let scroll = ScrollHandle::new();
        scroll.scroll_to_item(selected);
        Self {
            mode,
            rows,
            query,
            shown,
            selected,
            scroll,
            focus: cx.focus_handle(),
            _edits: edits,
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        self.shown = filter(&self.rows, self.query.read(cx).text());
        self.selected = 0;
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.shown.len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + by).rem_euclid(n as isize) as usize;
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    fn choose(&mut self, at: usize, key: Option<&'static str>, cx: &mut Context<Self>) {
        if let Some(row) = self.shown.get(at).and_then(|ix| self.rows.get(*ix)) {
            cx.emit(ChooserEvent::Chose(row.target.clone(), key));
        }
    }

    /// A row, under its project's heading if it is the first shown of
    /// that project: one item of the list, so it scrolls into view whole.
    fn row(&self, at: usize, row: &Row, cx: &Context<Self>) -> impl IntoElement + use<> {
        let selected = at == self.selected;
        let tab = matches!(row.target, Target::Tab(..));
        let heading = match at.checked_sub(1) {
            None => Some(true),
            Some(prev) => self
                .shown
                .get(prev)
                .and_then(|ix| self.rows.get(*ix))
                .is_none_or(|p| p.project != row.project)
                .then_some(false),
        };
        // A tab shown without its worktree's row above says whose it is.
        let orphan = match &row.target {
            Target::Tab(worktree, _) => !self.shown[..at]
                .iter()
                .rev()
                .map(|ix| &self.rows[*ix].target)
                .find(|t| !matches!(t, Target::Tab(w, _) if w == worktree))
                .is_some_and(|t| matches!(t, Target::Worktree(w) if w == worktree)),
            _ => false,
        };
        let mark = match (&row.glyph, tab) {
            (Some((glyph, color)), _) => icon(*glyph, style::icon::I13).text_color(*color),
            (None, true) => icon(Icon::Terminal, style::icon::I13).text_color(style::muted()),
            (None, false) => icon(Icon::Branch, style::icon::I13).text_color(if selected {
                style::muted()
            } else {
                style::faint()
            }),
        };
        let count = match (tab, row.tabs) {
            (true, _) if row.panes > 1 => Some(format!("{} panes", row.panes)),
            (false, Some(0)) => Some("no tabs".to_owned()),
            (false, Some(1)) => Some("1 tab".to_owned()),
            (false, Some(n)) => Some(format!("{n} tabs")),
            _ => None,
        };
        let line = div()
            .id(("chooser-row", at))
            .flex_none()
            .h(px(34.))
            .pl(px(if tab { 52. } else { 30. }))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(style::radius::R7)
            .cursor_pointer()
            .when(selected, |d| d.bg(style::sel()))
            .when(!selected, |d| d.hover(|s| s.bg(style::hover())))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.choose(at, None, cx);
                }),
            )
            .when(tab, |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(10.))
                        .flex()
                        .justify_end()
                        .text_size(style::size::S11)
                        .font_family(style::mono())
                        .text_color(style::muted())
                        .child(SharedString::from(
                            row.number.map(|n| n.to_string()).unwrap_or_default(),
                        )),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(if tab { 30. } else { 16. }))
                    .flex()
                    .justify_center()
                    .child(mark),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(style::text())
                    .map(|d| {
                        // A worktree is named by its branch, a shell's tab
                        // by what it runs.
                        if !tab || row.glyph.is_none() {
                            d.font_family(style::mono()).text_size(style::size::S12)
                        } else {
                            d.text_size(style::size::S13)
                        }
                    })
                    .child(SharedString::from(row.title.clone())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(style::size::S11_5)
                    .font_family(style::mono())
                    .text_color(style::faint())
                    .when(!tab, |d| d.child(SharedString::from(row.path.clone())))
                    .when(orphan, |d| d.child(SharedString::from(row.detail.clone()))),
            )
            .when(row.current, |d| {
                d.child(tag(if tab { "here" } else { "current" }))
            })
            .children(count.map(|c| {
                div()
                    .flex_none()
                    .text_size(style::size::S11_5)
                    .text_color(style::faint())
                    .child(SharedString::from(c))
            }));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .children(heading.map(|first| {
                div()
                    .flex_none()
                    .px(px(10.))
                    .pt(px(if first { 4. } else { 8. }))
                    .pb(px(4.))
                    .text_size(style::size::S10_5)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(style::faint())
                    .child(SharedString::from(row.project.to_uppercase()))
            }))
            .child(line)
    }
}

/// A pill naming where the window is now.
pub(crate) fn tag(text: &'static str) -> impl IntoElement {
    div()
        .flex_none()
        .h(px(17.))
        .px(px(6.))
        .flex()
        .items_center()
        .rounded(style::radius::R9)
        .border_1()
        .border_color(style::edge())
        .text_size(style::size::S10_5)
        .text_color(style::muted())
        .child(text)
}

pub(crate) fn query_style() -> EditorStyle {
    let palette = chasm_ui::theme::Palette::dark();
    EditorStyle {
        font: font(chasm_editor::platform::ui_font()),
        font_size: style::size::S14_5,
        line_height: px(20.),
        padding_x: px(0.),
        padding_top: px(0.),
        padding_bottom: px(0.),
        text: style::text().into(),
        heading: style::text().into(),
        caret: style::accent().into(),
        grow_rows: Some((1, 1)),
        ..palette.editor_style()
    }
}

pub(crate) fn key_hint(keys: &[&'static str], what: &'static str) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .children(keys.iter().map(|key| {
            div()
                .min_w(px(17.))
                .h(px(17.))
                .px(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(style::radius::R4)
                .border_1()
                .border_color(style::edge())
                .bg(style::panel2())
                .text_size(style::size::S10_5)
                .font_weight(FontWeight::MEDIUM)
                .text_color(style::muted())
                .child(*key)
        }))
        .child(what)
}

impl Render for Chooser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (placeholder, enter, empty) = match self.mode {
            Mode::Windows => (
                "Choose a window: project, branch, tab or path",
                "show",
                "No window or worktree matches.",
            ),
            Mode::NewShell => (
                "New shell in…  project, branch or path",
                "open shell",
                "No worktree matches.",
            ),
        };
        let typed = !self.query.read(cx).text().is_empty();
        let rows: Vec<_> = self
            .shown
            .iter()
            .enumerate()
            .filter_map(|(at, ix)| Some(self.row(at, self.rows.get(*ix)?, cx)))
            .collect();
        let none = rows.is_empty();
        let max_h = window.viewport_size().height * 0.5;
        div()
            .id("chooser-backdrop")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .on_action(
                cx.listener(|this, _: &Confirm, _, cx| {
                    this.choose(this.selected, Some("enter"), cx)
                }),
            )
            .on_action(
                cx.listener(|_, _: &Dismiss, _, cx| {
                    cx.emit(ChooserEvent::Dismissed(Some("escape")))
                }),
            )
            .occlude()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(window.viewport_size().height * 0.13)
            .bg(style::modal_scrim())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.emit(ChooserEvent::Dismissed(None))),
            )
            .child(
                div()
                    .id("chooser")
                    .w(px(760.))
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
                            .h(px(48.))
                            .px(px(16.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                icon(
                                    if self.mode == Mode::Windows {
                                        Icon::Search
                                    } else {
                                        Icon::Terminal
                                    },
                                    style::icon::I14,
                                )
                                .text_color(style::faint()),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.query.clone())
                                    .when(!typed, |d| {
                                        d.child(
                                            div()
                                                .absolute()
                                                .top_0()
                                                .left_0()
                                                .text_size(style::size::S14_5)
                                                .text_color(style::faint())
                                                .child(placeholder),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .id("chooser-list")
                            .track_scroll(&self.scroll)
                            .max_h(max_h)
                            .overflow_y_scroll()
                            .p(px(6.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .border_t_1()
                            .border_color(style::border())
                            .when(none, |d| {
                                d.child(
                                    div()
                                        .px(px(14.))
                                        .py(px(18.))
                                        .text_size(style::size::S12_5)
                                        .text_color(style::faint())
                                        .child(empty),
                                )
                            })
                            .children(rows),
                    )
                    .child(
                        div()
                            .flex_none()
                            .h(px(32.))
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .border_t_1()
                            .border_color(style::border())
                            .bg(style::panel_low())
                            .text_size(style::size::S11_5)
                            .text_color(style::faint())
                            .child(key_hint(&["↑", "↓"], "choose"))
                            .child(key_hint(&["↵"], enter))
                            .child(div().flex_1())
                            .child(key_hint(&["esc"], "close")),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chasm_model::PaneId;
    use chasm_protocol::layout::{Binding, LayoutRev, Node, Window as LayoutWindow, WorktreeLayout};
    use chasm_protocol::{ProjectId, ProjectRow, Row as IndexRow, WorktreeRow};

    use super::*;

    fn ulid<T: std::str::FromStr>(n: u16) -> T
    where
        T::Err: std::fmt::Debug,
    {
        format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
    }

    fn wt(path: &str) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: path.into(),
        }
    }

    fn model() -> SidebarModel {
        let worktree = |path: &str, branch: &str, main: bool| {
            IndexRow::Worktree(WorktreeRow {
                project: ProjectId("p".into()),
                path: path.into(),
                branch: Some(branch.into()),
                head: None,
                main,
                locked: false,
                prunable: false,
                diff: None,
                pr: None,
            })
        };
        let rows = [
            IndexRow::Project(ProjectRow {
                id: ProjectId("p".into()),
                name: "acme".into(),
                root: "/a".into(),
                common_git_dir: "/a/.git".into(),
                last_harness: None,
            }),
            worktree("/a", "main", true),
            worktree("/b", "feat-login", false),
            worktree("/c", "fix-crash", false),
        ];
        SidebarModel::build(&rows, |c: &str| PathBuf::from(c))
    }

    fn window(n: u16, name: &str) -> LayoutWindow {
        let pane: PaneId = ulid(300 + n);
        LayoutWindow {
            id: ulid(200 + n),
            name: Some(name.into()),
            root: Node::leaf(
                pane,
                Binding::Terminal {
                    terminal: ulid(500 + n),
                },
            ),
            selected: pane,
            zoomed: false,
        }
    }

    /// /a with tabs "server" and "logs", the second active; /b and /c
    /// have none.
    fn view() -> WorkspaceView {
        let mut layout = WorktreeLayout::new(wt("/a"), LayoutRev(1));
        layout.windows = vec![window(1, "server"), window(2, "logs")];
        layout.active = Some(ulid(202));
        WorkspaceView {
            ui_state: None,
            layouts: [(wt("/a"), layout)].into_iter().collect(),
            selection: None,
        }
    }

    fn titles(rows: &[Row], shown: &[usize]) -> Vec<String> {
        shown.iter().map(|ix| rows[*ix].title.clone()).collect()
    }

    #[test]
    fn lists_every_worktree_with_its_tabs() {
        let view = view();
        let rows = window_rows(&model(), Some(&view), Some(&wt("/a")));
        let all: Vec<usize> = (0..rows.len()).collect();
        assert_eq!(
            titles(&rows, &all),
            ["main", "server", "logs", "feat-login", "fix-crash"]
        );
        assert_eq!(rows[1].target, Target::Tab(wt("/a"), ulid(201)));
        assert_eq!(rows[2].number, Some(2));
        // The active tab of the shown worktree is current.
        let current: Vec<bool> = rows.iter().map(|r| r.current).collect();
        assert_eq!(current, [false, false, true, false, false]);
        // A worktree without tabs is listed, and says so.
        assert_eq!(rows[3].target, Target::Worktree(wt("/b")));
        assert_eq!(rows[3].tabs, Some(0));
    }

    #[test]
    fn lists_worktrees_before_the_workspace_arrives() {
        let rows = window_rows(&model(), None, None);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| matches!(r.target, Target::Worktree(_))));
    }

    #[test]
    fn filters_by_every_word_in_any_case() {
        let view = view();
        let rows = window_rows(&model(), Some(&view), None);
        assert_eq!(titles(&rows, &filter(&rows, "")).len(), rows.len());
        assert_eq!(titles(&rows, &filter(&rows, "LOGS")), ["logs"]);
        // A tab matches by its worktree's branch and project too.
        assert_eq!(
            titles(&rows, &filter(&rows, "acme main")),
            ["main", "server", "logs"]
        );
        assert_eq!(titles(&rows, &filter(&rows, "fix")), ["fix-crash"]);
        // By path.
        assert_eq!(titles(&rows, &filter(&rows, "/b")), ["feat-login"]);
        assert!(filter(&rows, "nothing").is_empty());
    }

    #[test]
    fn new_shell_lists_worktrees_only() {
        let rows = shell_rows(&model(), Some(&wt("/b")));
        assert_eq!(
            rows.iter().map(|r| r.target.clone()).collect::<Vec<_>>(),
            [
                Target::NewShell(wt("/a")),
                Target::NewShell(wt("/b")),
                Target::NewShell(wt("/c")),
            ]
        );
        assert!(rows[1].current);
        assert_eq!(titles(&rows, &filter(&rows, "login")), ["feat-login"]);
    }
}
