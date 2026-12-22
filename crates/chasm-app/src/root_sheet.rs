//! The sheet that adds a project root: a folder whose git repositories,
//! those directly inside it, the project picker lists. The path is typed,
//! pasted, completed with ⇥ or chosen with the system's folder dialog;
//! one line under it says what chasmd finds there, and chasmd checks again
//! when the root is added ([`Action::AddProjectRoot`]).

use std::path::PathBuf;
use std::time::Duration;

use chasm_editor::{Editor, EditorEvent, EditorStyle};
use chasm_protocol::{ActResult, Action, FetchBody, FetchId, FetchReq, Rejection, RootPreview};
use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding,
    SharedString, Subscription, Task, Window, actions, div, prelude::*,
};

use crate::icons::{Icon, icon};
use crate::sheet::{Look, button, button_off, inline_error, note, sheet};
use crate::style;
use crate::style::Typed as _;
use crate::sync::{Fetched, SyncHub};

actions!(root_sheet, [Dismiss, Confirm, Complete]);

const KEY_CONTEXT: &str = "RootSheet";

pub fn init(cx: &mut App) {
    let field = format!("{KEY_CONTEXT} > Editor");
    for ctx in [Some(KEY_CONTEXT), Some(field.as_str())] {
        cx.bind_keys([
            KeyBinding::new("escape", Dismiss, ctx),
            KeyBinding::new("enter", Confirm, ctx),
            KeyBinding::new("tab", Complete, ctx),
        ]);
    }
}

pub enum RootSheetEvent {
    /// The root at `path`, absolute, was added, with `repos` repositories
    /// directly inside it.
    Added {
        path: String,
        repos: usize,
    },
    Dismissed,
    /// Asks for the config file in the editor.
    OpenConfig,
}

/// What chasmd said of the path in the field.
enum Preview {
    /// Nothing typed.
    Idle,
    Checking,
    Said(RootPreview),
    Failed(String),
}

pub struct RootSheet {
    hub: Entity<SyncHub>,
    field: Entity<Editor>,
    /// The path the preview is of, expanded.
    asked: Option<PathBuf>,
    preview: Preview,
    /// Waits for typing to pause, then asks chasmd.
    debounce: Option<Task<()>>,
    /// The preview question in flight; any other answer is stale.
    req: Option<FetchId>,
    /// Adding is on its way.
    adding: bool,
    /// Why chasmd couldn't write the root into the config file: the root,
    /// as shown, and the reason.
    unwritten: Option<(String, String)>,
    /// Why the folder dialog couldn't open.
    no_dialog: bool,
    focus: FocusHandle,
    completing: Option<Task<()>>,
    _edits: Subscription,
}

impl EventEmitter<RootSheetEvent> for RootSheet {}

impl Focusable for RootSheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn field_style() -> EditorStyle {
    EditorStyle {
        font_size: style::ty::CODE.design_size(),
        line_height: style::ty::CODE.design_line(),
        ..chasm_ui::find_bar::query_style()
    }
}

/// `typed`, `~` expanded, without a trailing `/`; `None` for nothing or a
/// path that isn't absolute.
fn expand(typed: &str) -> Option<PathBuf> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    let path = crate::paths::expand_tilde(typed, crate::paths::home_dir().as_deref())
        .unwrap_or_else(|| PathBuf::from(typed));
    if !path.is_absolute() {
        return None;
    }
    let shown = path.to_string_lossy();
    Some(PathBuf::from(crate::paths::trim_dir(&shown)))
}

/// The names of `repos`, the first three and how many more.
pub fn some_names(repos: &[String]) -> String {
    match repos.len() {
        0..=3 => and_list(repos),
        n => format!("{} and {} more", repos[..3].join(", "), n - 3),
    }
}

fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// "1 repository", "4 repositories".
pub fn repositories(n: usize) -> String {
    match n {
        1 => "1 repository".to_owned(),
        n => format!("{n} repositories"),
    }
}

impl RootSheet {
    /// Whether a path is typed that isn't added yet.
    pub fn has_path(&self, cx: &App) -> bool {
        !self.field.read(cx).text().trim().is_empty()
    }

    pub fn new(
        hub: Entity<SyncHub>,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = cx.new(|cx| chasm_ui::theme::editor(path, |_| field_style(), cx));
        field.update(cx, |e, cx| {
            e.sync_placeholder("~/path/to/folder");
            e.select_range(path.len()..path.len(), cx);
        });
        let edits = cx.subscribe(&field, |this: &mut Self, _, event, cx| {
            if matches!(event, EditorEvent::Edited) {
                this.unwritten = None;
                this.ask(cx);
            }
        });
        window.focus(&field.read(cx).focus_handle(cx), cx);
        let mut this = Self {
            hub,
            field,
            asked: None,
            preview: Preview::Idle,
            debounce: None,
            req: None,
            adding: false,
            unwritten: None,
            no_dialog: false,
            focus: cx.focus_handle(),
            completing: None,
            _edits: edits,
        };
        this.ask(cx);
        this
    }

    /// Asks chasmd what the path typed would list, once typing pauses.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let path = expand(self.field.read(cx).text());
        if path == self.asked && !matches!(self.preview, Preview::Idle) {
            return;
        }
        self.asked = path.clone();
        let Some(path) = path else {
            self.preview = Preview::Idle;
            self.debounce = None;
            self.req = None;
            cx.notify();
            return;
        };
        self.preview = Preview::Checking;
        self.req = None;
        cx.notify();
        self.debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            this.update(cx, |this, cx| {
                let me = cx.weak_entity();
                let req = FetchReq::RootPreview {
                    path: path.to_string_lossy().into_owned(),
                };
                this.req = Some(
                    this.hub
                        .update(cx, |hub, _| hub.fetch_to(req, me, Self::fetched)),
                );
            })
            .ok();
        }));
    }

    fn fetched(&mut self, fetched: &Fetched, cx: &mut Context<Self>) {
        if Some(fetched.req) != self.req {
            return;
        }
        self.preview = match &fetched.body {
            Ok(FetchBody::RootPreview { preview }) => Preview::Said(preview.clone()),
            Ok(other) => Preview::Failed(format!("unexpected answer {other:?}")),
            Err(e) => Preview::Failed(crate::sheet::fetch_error(e)),
        };
        cx.notify();
    }

    fn can_add(&self) -> bool {
        !self.adding && matches!(self.preview, Preview::Said(RootPreview::Found { .. }))
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        if !self.can_add() || !self.hub.read(cx).state().can_act() {
            return;
        }
        let Some(path) = self.asked.clone() else {
            return;
        };
        let repos = match &self.preview {
            Preview::Said(RootPreview::Found { repos }) => repos.len(),
            _ => 0,
        };
        self.adding = true;
        let path = path.to_string_lossy().into_owned();
        let shown = crate::paths::tilde(&path);
        let action = Action::AddProjectRoot { path: path.clone() };
        let me = cx.weak_entity();
        self.hub.update(cx, |hub, _| {
            hub.act_then(action, me, move |this: &mut Self, _, result, cx| {
                this.adding = false;
                match result {
                    ActResult::Done { .. } => cx.emit(RootSheetEvent::Added { path, repos }),
                    ActResult::Rejected {
                        reason: Rejection::BadProjectRoot { reason },
                    } => this.preview = Preview::Failed(reason),
                    ActResult::Rejected { reason } => {
                        this.unwritten = Some((shown, crate::actions::draft::describe(&reason)))
                    }
                }
                cx.notify();
            })
        });
        cx.notify();
    }

    /// The system's folder dialog, whose choice fills the field. Where
    /// there is none, the field says to type the path.
    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chosen) = crate::folder_dialog::choose("Choose", cx) else {
            self.no_dialog = true;
            window.focus(&self.field.read(cx).focus_handle(cx), cx);
            cx.notify();
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            this.update_in(cx, |this, window, cx| {
                match chosen {
                    Ok(Some(path)) => {
                        let shown = crate::paths::tilde(&path.to_string_lossy());
                        this.field.update(cx, |e, cx| {
                            e.replace_all(&shown, cx);
                            e.select_range(shown.len()..shown.len(), cx);
                        });
                    }
                    Ok(None) => {}
                    Err(()) => this.no_dialog = true,
                }
                window.focus(&this.field.read(cx).focus_handle(cx), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Completes the typed path, as the picker's ⇥ does.
    fn complete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.field.read(cx).text().to_owned();
        let read = cx.background_spawn({
            let typed = typed.clone();
            async move { crate::chooser::complete_path(&typed) }
        });
        self.completing = Some(cx.spawn_in(window, async move |this, cx| {
            let Some(done) = read.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                if this.field.read(cx).text() != typed {
                    return;
                }
                this.field.update(cx, |e, cx| {
                    e.replace_all(&done, cx);
                    e.select_range(done.len()..done.len(), cx);
                });
                window.focus(&this.field.read(cx).focus_handle(cx), cx);
            })
            .ok();
        }));
    }

    fn preview_line(&self) -> Option<gpui::Div> {
        let shown = || {
            self.asked
                .as_ref()
                .map(|p| crate::paths::tilde(&p.to_string_lossy()))
                .unwrap_or_default()
        };
        let (text, tone) = match &self.preview {
            Preview::Idle => {
                return Some(note(
                    "Choose or type a folder to see what Chasm finds in it.",
                    style::faint(),
                ));
            }
            Preview::Checking => return Some(note("Looking…", style::faint())),
            Preview::Failed(why) => return Some(inline_error(why)),
            Preview::Said(said) => match said {
                RootPreview::Found { repos } if repos.is_empty() => (
                    format!("No Git repositories directly inside {}.", shown()),
                    style::wait(),
                ),
                RootPreview::Found { repos } => (
                    format!(
                        "Found {}: {}",
                        repositories(repos.len()),
                        some_names(repos)
                    ),
                    style::run(),
                ),
                RootPreview::Already {} => {
                    (format!("{} is already a project root.", shown()), style::faint())
                }
                RootPreview::Missing {} => {
                    (format!("There's no folder at {}.", shown()), style::fail())
                }
                RootPreview::Unreadable { message } => {
                    (format!("Can't read {}: {message}.", shown()), style::fail())
                }
                RootPreview::Home {} => (
                    "Your home folder is too broad. Choose the folder that holds your repositories."
                        .to_owned(),
                    style::fail(),
                ),
            },
        };
        Some(
            div()
                .debug_selector(|| "root-sheet-preview".to_owned())
                .flex()
                .items_center()
                .gap(style::r(8.))
                .ty(style::ty::LABEL)
                .text_color(style::text2())
                .child(div().flex_none().size(style::r(7.)).rounded_full().bg(tone))
                .child(div().min_w_0().child(SharedString::from(text))),
        )
    }
}

impl Render for RootSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `Found` with no repositories can still be added: a place to make
        // projects in.
        let can = self.can_add();
        let field = div()
            .flex()
            .items_center()
            .gap(style::r(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(style::r(30.))
                    .px(style::r(9.))
                    .flex()
                    .items_center()
                    .rounded(style::radius::R6)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::bg())
                    .children(crate::dev_control::maybe_target(|| "root-sheet-path"))
                    .child(div().flex_1().min_w_0().child(self.field.clone())),
            )
            .child(
                button("root-sheet-browse", "Browse…", Look::Plain)
                    .children(crate::dev_control::maybe_target(|| "root-sheet-browse"))
                    .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
            );
        let unwritten = self.unwritten.clone().map(|(root, reason)| {
            let copied = root.clone();
            div()
                .debug_selector(|| "root-sheet-unwritten".to_owned())
                .flex()
                .flex_col()
                .gap(style::r(8.))
                .child(inline_error(&format!(
                    "Couldn't add it to your config file: {reason}. Add {root} under project_roots yourself."
                )))
                .child(
                    div()
                        .flex()
                        .gap(style::r(8.))
                        .child(
                            button("root-sheet-open-config", "Open config file", Look::Plain)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(RootSheetEvent::OpenConfig)
                                })),
                        )
                        .child(
                            button("root-sheet-copy", "Copy path", Look::Quiet).on_click(
                                move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copied.clone(),
                                    ))
                                },
                            ),
                        ),
                )
        });
        let add = match can {
            true => button("root-sheet-add", "Add root", Look::Plain)
                .children(crate::dev_control::maybe_target(|| "root-sheet-add"))
                .on_click(cx.listener(|this, _, _, cx| this.add(cx))),
            false => button_off(
                "root-sheet-add",
                if self.adding { "Adding…" } else { "Add root" },
                Look::Plain,
            ),
        };
        let buttons = div()
            .flex()
            .gap(style::r(8.))
            .justify_end()
            .child(
                button("root-sheet-cancel", "Cancel", Look::Quiet)
                    .child(
                        div()
                            .ty(style::ty::MICRO)
                            .text_color(style::faint())
                            .child("esc"),
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(RootSheetEvent::Dismissed))),
            )
            .child(add);
        sheet(
            KEY_CONTEXT,
            &self.focus,
            window,
            div()
                .debug_selector(|| "root-sheet".to_owned())
                .children(crate::dev_control::maybe_target(|| "root-sheet"))
                .flex()
                .flex_col()
                .gap(style::r(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(style::r(8.))
                        .child(icon(Icon::Folder, style::icon::I14).text_color(style::muted()))
                        .child(crate::sheet::title("Add project root", "", cx)),
                )
                .child(note(
                    "Chasm lists the Git repositories directly inside this folder.",
                    style::muted(),
                ))
                .child(field)
                .when(self.no_dialog, |d| {
                    d.child(note(
                        "The folder dialog isn't available. Type the path; ⇥ completes it.",
                        style::muted(),
                    ))
                })
                .children(self.preview_line())
                .children(unwritten)
                .child(buttons),
        )
        .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(RootSheetEvent::Dismissed)))
        .on_action(cx.listener(|this, _: &Confirm, _, cx| this.add(cx)))
        .on_action(cx.listener(|this, _: &Complete, window, cx| this.complete(window, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_listed_three_then_how_many_more() {
        let names = |n: usize| (0..n).map(|i| format!("r{i}")).collect::<Vec<_>>();
        assert_eq!(some_names(&names(1)), "r0");
        assert_eq!(some_names(&names(3)), "r0, r1 and r2");
        assert_eq!(some_names(&names(5)), "r0, r1, r2 and 2 more");
        assert_eq!(repositories(1), "1 repository");
        assert_eq!(repositories(4), "4 repositories");
    }

    #[test]
    fn a_typed_path_is_expanded_without_its_trailing_slash() {
        assert_eq!(expand("  "), None);
        assert_eq!(expand("code"), None);
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        assert_eq!(
            expand(&format!("{root}srv/code/")),
            Some(PathBuf::from(root).join("srv/code"))
        );
        assert_eq!(expand(root), Some(PathBuf::from(root)));
    }
}
