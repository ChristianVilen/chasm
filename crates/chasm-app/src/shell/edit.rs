//! Opening a worktree, or a file at a line, in the editor the config's
//! `editor` names, where its `in` says: a terminal split beside the
//! selected pane, a new tab, a popup, or a process of its own.
//!
//! A terminal editor runs at the root of the worktree it opens in: the
//! one asked for (a chat's, for a file it links to), else the one holding
//! the file, else the selected one, so the editor's own file pickers,
//! language servers and `:e` start from the project, wherever the file is.
//! Its pane closes once it exits, as other command panes do, unless
//! `editor.keep` keeps it.
//!
//! Only regular files open in the editor from a link or a view of them
//! ([`Shell::edit_file`]), executable scripts included: anything else, such
//! as a directory or an app bundle, is revealed in the file manager. So is
//! a file the command to open it could run ([`open_in::may_run`]).

use std::path::{Path, PathBuf};

use chasm_config::Place;
use chasm_protocol::WorktreeRef;
use chasm_protocol::layout::{Axis, LayoutAction, PlaceResource, Placement, Side};
use gpui::{App, AppContext, Context, Window};

use super::Shell;
use super::command_popup::PopupCommand;
use crate::open_in;
use crate::workspace;

/// An editor waiting for the window to open in a popup.
pub(super) struct EditPopup {
    pub worktree: WorktreeRef,
    pub run: PopupCommand,
}

/// How a path a link or a view names opens.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Opens {
    /// In the editor.
    Edit,
    /// Revealed in the file manager, never run or opened: a directory,
    /// an app bundle or anything but a regular file.
    Reveal,
    Missing,
}

/// How `path` opens from a link or a view of it.
pub(super) fn opens(path: &Path) -> Opens {
    let Ok(meta) = std::fs::metadata(path) else {
        return Opens::Missing;
    };
    let in_bundle = |path: &Path| {
        path.ancestors().any(|p| {
            p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"))
                && p.join("Contents").is_dir()
        })
    };
    // A link into a bundle is the bundle's too.
    let bundle = in_bundle(path) || std::fs::canonicalize(path).is_ok_and(|p| in_bundle(&p));
    match open_in::viewable_file(path, &meta) && !bundle {
        true => Opens::Edit,
        false => Opens::Reveal,
    }
}

/// The command that opens the file at `path` in the system's own editor
/// for text.
fn system_text_editor(path: &Path) -> Vec<std::ffi::OsString> {
    #[cfg(windows)]
    let opener: &[&str] = &["notepad.exe"];
    #[cfg(unix)]
    let opener: &[&str] = chasm_editor::by_platform!(&["open", "-t"], &["xdg-open"]);
    (opener.iter().map(std::ffi::OsString::from))
        .chain([path.as_os_str().to_owned()])
        .collect()
}

impl Shell {
    /// Opens the file at `path` in the editor at `line`, from a link or a
    /// view of it; reveals it if it isn't a file the editor may open.
    /// `worktree` is the one it was linked from.
    pub(super) fn edit_file(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        worktree: Option<&WorktreeRef>,
        cx: &mut Context<Self>,
    ) {
        if !self.host.id().is_local() {
            return self.edit_on_server(&path.to_string_lossy(), line, false, cx);
        }
        match opens(&path) {
            Opens::Edit => self.edit(path, line, worktree, cx),
            Opens::Reveal => super::reveal(&path, cx),
            Opens::Missing => {
                let shown = crate::paths::tilde(&path.display().to_string());
                self.hint(format!("{shown} doesn't exist"), cx);
            }
        }
    }

    /// Opens `path`, a worktree's directory or a file, in the editor at
    /// `line`, saying why if it can't. `worktree` is the one asked for.
    pub(super) fn edit(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        worktree: Option<&WorktreeRef>,
        cx: &mut Context<Self>,
    ) {
        if !self.host.id().is_local() {
            return self.hint("Open in editor isn't available on remote servers.", cx);
        }
        #[cfg(test)]
        self.edited.push((path.clone(), line));
        if crate::dev_control::enabled() {
            crate::dev_control::edited(&path, line);
        }
        let config = self.app_config(cx);
        let editor = config.map(|c| c.editor).unwrap_or_default();
        let in_worktree = match worktree {
            Some(w) if workspace::gone(&self.model, w) => {
                return self.hint("The requested worktree is no longer listed.", cx);
            }
            Some(w) => Some(w.clone()),
            None => self.worktree_holding(&path),
        };
        let dir = path.is_dir();
        let root = match &in_worktree {
            Some(w) => PathBuf::from(&w.path),
            None if dir => path.clone(),
            None => path.parent().map_or_else(|| path.clone(), Path::to_owned),
        };
        let target = open_in::Target {
            path: &path,
            line,
            column: None,
            root: &root,
            dir,
        };
        #[cfg(test)]
        let stand_in = self.test_editor.clone();
        #[cfg(not(test))]
        let stand_in: Option<open_in::Planned> = None;
        let chosen = match stand_in {
            Some(planned) => Ok(planned),
            // Tests never look for the user's editor.
            None if cx.is_test() => return,
            None => open_in::choose(&editor, target),
        };
        let planned = match chosen {
            Ok(planned) => planned,
            Err(why) => return self.hint(why, cx),
        };
        self.open_planned(path, dir, in_worktree, editor, planned, cx);
    }

    /// Diagnostics can refer to a missing file or an unresponsive mount.
    /// Check it and discover the editor away from the render thread.
    pub(super) fn edit_diagnostic(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if !self.host.id().is_local() {
            return self.edit_on_server(&path.to_string_lossy(), line, false, cx);
        }
        let page = self.diagnostics.as_ref().map(|open| open.view.entity_id());
        let worktree = self.worktree_holding(&path);
        let editor = self.app_config(cx).map(|c| c.editor).unwrap_or_default();
        let testing = cx.is_test();
        let plan = cx.background_spawn(async move {
            if !path.is_file() {
                return Err("The config is missing or is not a regular file.".to_owned());
            }
            let root = worktree
                .as_ref()
                .map_or_else(|| path.parent().unwrap_or(&path), |w| Path::new(&w.path));
            let planned = if testing {
                None
            } else {
                Some(open_in::choose(
                    &editor,
                    open_in::Target {
                        path: &path,
                        line,
                        column: None,
                        root,
                        dir: false,
                    },
                )?)
            };
            Ok((path, worktree, editor, planned))
        });
        cx.spawn(async move |this, cx| {
            let result = plan.await;
            let _ = this.update(cx, |this, cx| {
                if this.diagnostics.as_ref().map(|open| open.view.entity_id()) != page {
                    return;
                }
                match result {
                    Err(why) => this.hint(why, cx),
                    Ok((path, worktree, editor, planned)) => {
                        #[cfg(test)]
                        this.edited.push((path.clone(), line));
                        if let Some(planned) = planned {
                            this.open_planned(path, false, worktree, editor, planned, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn open_planned(
        &mut self,
        path: PathBuf,
        dir: bool,
        in_worktree: Option<WorktreeRef>,
        editor: chasm_config::Editor,
        planned: open_in::Planned,
        cx: &mut Context<Self>,
    ) {
        let terminal_in = (planned.terminal)
            .then(|| in_worktree.or_else(|| self.selected_worktree()))
            .flatten();
        // A terminal is a worktree's. With none, a file outside them,
        // Chasm's config say, opens as the system opens text.
        let argv = match planned.terminal && terminal_in.is_none() && !dir {
            true => system_text_editor(&path),
            false => planned.argv,
        };
        if !dir && open_in::may_run(&argv, &path) {
            return super::reveal(&path, cx);
        }
        if planned.terminal {
            match terminal_in {
                Some(worktree) => {
                    if self.diagnostics.is_some() && !self.hub.read(cx).state().can_act() {
                        return self
                            .hint("Reconnect to chasmd before opening a terminal editor.", cx);
                    }
                    // A page would cover the terminal the editor opens in.
                    self.close_page(cx);
                    return self.edit_in_terminal(&argv, &editor, worktree, cx);
                }
                None if dir => {
                    return self.hint("No worktree to open a terminal editor in.", cx);
                }
                // Tests never start the user's apps.
                None if cx.is_test() => return,
                None => {}
            }
        }
        let to_set = match self.app_config(cx) {
            Some(c) => format!("Set editor in {} to the command to use.", c.path),
            None => "Set editor in Chasm's config.yaml to the command to use.".to_owned(),
        };
        self.launch_editor(argv, to_set, cx);
    }

    /// Why the editor doesn't open this server's files, or its worktrees
    /// (`dir`); `None` where it does, and on this machine.
    pub(super) fn editor_blocked(&self, dir: bool, cx: &App) -> Option<String> {
        open_in::blocked_on(self.host.id(), dir, cx)
    }

    /// Opens `path`, a file or a directory (`dir`) of this shell's server,
    /// in this machine's editor, which connects there itself, saying why if
    /// it can't.
    pub(super) fn edit_on_server(
        &mut self,
        path: &str,
        line: Option<u32>,
        dir: bool,
        cx: &mut Context<Self>,
    ) {
        // An editor's address of a file has no `~`.
        if crate::paths::is_tilded(path) {
            return self.hint("A path from ~ on a server doesn't open in the editor", cx);
        }
        let argv = match open_in::on_server(self.host.id(), path, line, dir, cx) {
            Ok(argv) => argv,
            Err(why) => return self.hint(why, cx),
        };
        #[cfg(test)]
        self.launched.push(open_in::shown(&argv));
        // Tests never start the user's apps.
        if cx.is_test() {
            return;
        }
        let to_set = "Set editor in Chasm's config.yaml to the command to use.";
        self.launch_editor(argv, to_set.to_owned(), cx);
    }

    /// Runs `argv` as a process of its own, and if that fails says so and
    /// `to_set`.
    fn launch_editor(
        &mut self,
        argv: Vec<std::ffi::OsString>,
        to_set: String,
        cx: &mut Context<Self>,
    ) {
        // A demo never starts the user's apps.
        if crate::dev_control::enabled() {
            return;
        }
        let opened = cx.background_spawn(async move { open_in::launch(&argv) });
        cx.spawn(async move |this, cx| {
            if let Err(why) = opened.await {
                let _ = this.update(cx, |this, cx| this.hint(format!("{why}. {to_set}"), cx));
            }
        })
        .detach();
    }

    /// The deepest listed worktree holding `path`.
    fn worktree_holding(&self, path: &Path) -> Option<WorktreeRef> {
        (self.model.projects.iter())
            .flat_map(|p| p.worktrees.iter().map(move |w| (p, w)))
            .filter(|(_, w)| path.starts_with(&w.path))
            .max_by_key(|(_, w)| w.path.len())
            .map(|(p, w)| WorktreeRef {
                project: p.id.clone(),
                path: w.path.clone(),
            })
    }

    /// Runs `argv` in a terminal of `worktree`, where `editor.in` says,
    /// at its root, and selects it.
    pub(super) fn edit_in_terminal(
        &mut self,
        argv: &[std::ffi::OsString],
        editor: &chasm_config::Editor,
        worktree: WorktreeRef,
        cx: &mut Context<Self>,
    ) {
        let (command, env) = match open_in::terminal_command(argv) {
            Ok(command) => command,
            Err(why) => return self.hint(why, cx),
        };
        let name = argv
            .first()
            .and_then(|p| Path::new(p).file_name())
            .map(|n| n.to_string_lossy().into_owned());
        let axis = match editor.place {
            Place::SplitRight => Some(Axis::LeftRight),
            Place::SplitDown => Some(Axis::TopBottom),
            Place::Popup => {
                self.edit_popup = Some(EditPopup {
                    worktree,
                    run: PopupCommand {
                        name: name.unwrap_or_else(|| "editor".to_owned()),
                        command,
                        dir: None,
                        env,
                        size: (editor.size.clone()).unwrap_or_else(|| {
                            chasm_config::SizeSpec::Preset(
                                chasm_config::POPUP_SHELL_PRESET.to_owned(),
                            )
                        }),
                        paste: chasm_config::Paste::Paste,
                        then: None,
                    },
                });
                return cx.notify();
            }
            Place::Auto | Place::Tab | Place::App => None,
        };
        self.uncover_panes(cx);
        // A split is of the pane in view, in the worktree it opens in.
        let beside = (self.loose.is_none() && self.worktree.as_ref() == Some(&worktree))
            .then_some(self.tab.as_ref())
            .flatten()
            .map(|tab| (tab.window.id, tab.window.selected));
        let at = match (axis, beside) {
            (Some(axis), Some((window, pane))) => Placement::Split {
                window,
                pane,
                axis,
                side: Side::After,
            },
            _ => Placement::NewTab {
                name,
                activate: true,
            },
        };
        self.layout(
            LayoutAction::Place {
                target: workspace::target(&worktree),
                resource: PlaceResource::Command {
                    command,
                    cwd: None,
                    remain_on_exit: editor.keep,
                    env,
                },
                at,
            },
            cx,
        );
        self.select_worktree(worktree, cx);
        self.type_in_newest(cx);
        self.focus_selected = true;
    }

    /// Runs `command`, which signs in to something or sets an agent up, in a
    /// popup over `worktree` once the window is at hand, and `then` what
    /// depends on it. It has a few lines to say, so its size doesn't grow with
    /// the window.
    pub(super) fn agent_popup(
        &mut self,
        worktree: chasm_protocol::WorktreeRef,
        cwd: String,
        name: String,
        command: String,
        then: super::command_popup::Then,
        cx: &mut Context<Self>,
    ) {
        self.edit_popup = Some(EditPopup {
            worktree,
            run: super::command_popup::PopupCommand {
                name,
                command,
                dir: Some(chasm_config::Dir::Path(cwd)),
                env: Vec::new(),
                size: chasm_config::SizeSpec::Dims(chasm_config::Dims {
                    width: chasm_config::Dim::Cells(110),
                    height: chasm_config::Dim::Cells(30),
                }),
                paste: chasm_config::Paste::Paste,
                then: Some(then),
            },
        });
        cx.notify();
    }

    /// Opens the editor waiting for a popup, now that the window is at
    /// hand.
    pub(super) fn open_edit_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(EditPopup { worktree, run }) = self.edit_popup.take() {
            self.open_command_popup(worktree, run, window, cx);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn only_regular_files_open_in_the_editor() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes; $(id).txt");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(opens(&file), Opens::Edit);
        let script = dir.path().join("run.sh");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(opens(&script), Opens::Edit);
        assert_eq!(opens(dir.path()), Opens::Reveal);
        let bundle = dir.path().join("Tool.app/Contents");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("Info.plist"), "").unwrap();
        assert_eq!(opens(&bundle.join("Info.plist")), Opens::Reveal);
        let link = dir.path().join("plist.txt");
        std::os::unix::fs::symlink(bundle.join("Info.plist"), &link).unwrap();
        assert_eq!(opens(&link), Opens::Reveal);
        assert_eq!(opens(&dir.path().join("gone")), Opens::Missing);
    }
}
