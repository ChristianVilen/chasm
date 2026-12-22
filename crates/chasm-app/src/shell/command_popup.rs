//! Configured popups: a command run once over the window, whose result
//! goes to where the popup was opened from.
//!
//! A popup is the shell's [`Popup`](super::Popup) with a [`CommandRun`]: it
//! shares the window's overlay, focus and dismissal with the popup shell.
//! chasmd runs the command as a terminal in no layout (`RunPopup`), with the
//! environment `CHASM_POPUP_OUTPUT` (a fresh file), `CHASM_POPUP_TARGET`,
//! `CHASM_POPUP_FG`, `CHASM_POPUP_HARNESS` and `CHASM_PANE_DIR`. If it exits 0
//! and wrote something to the file, the text goes, unchanged, to the target
//! fixed when the popup opened: a composer's cursor, a terminal's paste or
//! typed input, or the clipboard when there is none left.

use std::fs;
use std::io::Write as _;

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chasm_client::terminal::Status;
use chasm_config::{Dir, Paste};
use chasm_model::{ActionId, RunSeq, TerminalId};
use chasm_protocol::TerminalLifecycle;
use chasm_protocol::{ActResult, Action, Created};
use gpui::{ClipboardItem, Context, FocusHandle, Focusable as _, WeakEntity, Window};

use super::{Notice, Popup, PopupOf, Shell};
use crate::chat::ChatView;
use crate::keymap::Call;

/// Where a popup's result goes.
pub(super) enum Target {
    /// Nowhere in particular: the clipboard.
    None,
    /// A terminal's pane.
    Terminal(TerminalId),
    /// A chat's composer.
    Composer(WeakEntity<ChatView>),
}

impl Target {
    fn name(&self) -> &'static str {
        match self {
            Target::None => "none",
            Target::Terminal(_) => "terminal",
            Target::Composer(_) => "composer",
        }
    }
}

/// A command popup's run.
pub(super) struct CommandRun {
    pub name: String,
    /// The directory it runs in, as the header shows it.
    pub dir: String,
    pub target: Target,
    pub paste: Paste,
    /// The result file the command writes.
    pub output: PathBuf,
    /// The `RunPopup` waiting for its result.
    pub action: ActionId,
    pub terminal: Option<TerminalId>,
    /// How the command ended, if it failed: the popup stays until a key.
    pub failed: Option<String>,
    /// Its size, in cells.
    pub size: (u16, u16),
    /// Whether chasmd checks again which harnesses can run once it ends.
    pub recheck: bool,
}

/// A command to run in a popup.
pub(super) struct PopupCommand {
    /// What the popup's header calls it.
    pub name: String,
    /// One `-c` argument to the user's shell.
    pub command: String,
    /// Where it runs; the worktree's root without one.
    pub dir: Option<Dir>,
    /// Added to its environment, by names that start with `CHASM_`.
    pub env: Vec<(String, String)>,
    pub size: chasm_config::SizeSpec,
    pub paste: Paste,
    /// Whether chasmd checks again which harnesses can run once it ends,
    /// however it ends: it signs in to one.
    pub recheck: bool,
}

/// A result waiting for its composer to take input again.
pub(super) struct PendingInsert {
    chat: WeakEntity<ChatView>,
    text: String,
    frames: u8,
}

/// Frames a result waits for its composer before going to the clipboard.
const INSERT_FRAMES: u8 = 8;

/// A cell of the popup's terminal in pixels, `(width, height)`, in the
/// terminal font at the text zoom, as its card is sized by.
pub(super) fn cell(window: &gpui::Window, cx: &gpui::App) -> (f32, f32) {
    let font = chasm_terminal_view::TerminalFont::from_theme(cx);
    let metrics = chasm_terminal_view::font_metrics(&font, window);
    let bounds = gpui::Bounds::default();
    let cell =
        chasm_terminal_view::CellGeometry::new(metrics, bounds, window.scale_factor()).cell_size();
    (f32::from(cell.width), f32::from(cell.height))
}

/// What a command popup's card adds to its terminal's size, `(width,
/// height)`: its border, the header, and the padding round the grid
/// (`terminal_padding`). The
/// terminal gets exactly the cells the popup asked for, so the command
/// starts at the size it keeps. A fraction of a pixel more keeps rounding
/// from losing a cell.
pub(super) fn card_chrome(rem: gpui::Pixels) -> (gpui::Pixels, gpui::Pixels) {
    use chasm_ui::tokens::r;
    let border = gpui::px(2.5);
    (
        border + r(24.).to_pixels(rem),
        border + r(32. + 8. + 10.).to_pixels(rem),
    )
}

impl Shell {
    /// Opens the popup `call` names, over the selection, from where focus
    /// is now. Opening one again, or the key that closes a pane, closes it.
    pub(super) fn run_popup(&mut self, call: Call, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(popup) = &self.popup {
            if popup.command.is_some() {
                self.hide_popup(cx);
            }
            return;
        }
        if self.keys_taken() || self.page_open() {
            return;
        }
        let Some(def) = self.interaction.popups.get(&call.name).cloned() else {
            return self.hint("No popup of that name is configured.", cx);
        };
        let Some(worktree) = self.selected_worktree() else {
            return;
        };
        let command = if call.args.is_empty() {
            def.command.clone()
        } else {
            format!("{} {}", def.command, call.args)
        };
        let run = PopupCommand {
            name: call.name,
            command,
            dir: Some(def.dir),
            env: Vec::new(),
            size: def.size,
            paste: def.paste,
            recheck: false,
        };
        self.open_command_popup(worktree, run, window, cx);
    }

    /// Runs `run` in a popup over `worktree`, its result going to where
    /// focus is now.
    pub(super) fn open_command_popup(
        &mut self,
        worktree: chasm_protocol::WorktreeRef,
        run: PopupCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(why) = self.popup_blocked(cx) {
            return self.hint(why, cx);
        }
        let PopupCommand {
            name,
            command,
            dir,
            env: extra,
            size,
            paste,
            recheck,
        } = run;
        let focused = window.focused(cx);
        let (target, pane_dir, fg, harness) = self.popup_target(&worktree, focused.as_ref(), cx);
        let dir = match dir {
            Some(dir) => self.popup_dir(&dir, &worktree, &pane_dir),
            None => worktree.path.clone(),
        };
        let output = match create_output() {
            Ok(path) => path,
            Err(e) => return self.hint(format!("Can't make the popup's result file: {e}"), cx),
        };
        let mut env = vec![
            (
                "CHASM_POPUP_OUTPUT".to_owned(),
                output.display().to_string(),
            ),
            ("CHASM_POPUP_TARGET".to_owned(), target.name().to_owned()),
            ("CHASM_PANE_DIR".to_owned(), pane_dir),
        ];
        if let Some(fg) = fg {
            env.push(("CHASM_POPUP_FG".to_owned(), fg));
        }
        if let Some(harness) = harness {
            env.push(("CHASM_POPUP_HARNESS".to_owned(), harness));
        }
        env.extend(extra);
        let window_cells = window_cells(window.viewport_size(), cell(window, cx));
        let size = size.resolve(&self.interaction.popup_sizes, window_cells);
        let action = Action::RunPopup {
            worktree: worktree.clone(),
            command,
            cwd: dir.clone(),
            env,
            size: Some(size),
        };
        let action = self.hub.update(cx, |hub, _| hub.act(action));
        let restore = focused;
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.notice = None;
        self.popup = Some(Popup {
            of: PopupOf::Worktree(worktree),
            restore,
            over: self.selected(),
            shown: None,
            focus,
            focus_pane: true,
            after: None,
            command: Some(Box::new(CommandRun {
                name,
                dir,
                target,
                paste,
                output,
                action,
                terminal: None,
                failed: None,
                size,
                recheck,
            })),
            start_grace: Some(self.popup_start_grace(cx)),
        });
        cx.notify();
    }

    /// What has focus, as a place for a result: the target, its directory,
    /// the foreground process of a terminal, the harness of a composer.
    fn popup_target(
        &self,
        worktree: &chasm_protocol::WorktreeRef,
        focused: Option<&FocusHandle>,
        cx: &Context<Self>,
    ) -> (Target, String, Option<String>, Option<String>) {
        let none = || (Target::None, worktree.path.clone(), None, None);
        let Some(focused) = focused else {
            return none();
        };
        let terminal = self
            .terminals
            .iter()
            .find(|(_, m)| m.pane.focus_handle(cx) == *focused)
            .map(|(id, _)| *id);
        if let Some(id) = terminal {
            let row = self.model.shell(id);
            let dir = row
                .and_then(|r| r.cwd.clone())
                .unwrap_or_else(|| worktree.path.clone());
            let fg = row.and_then(|r| r.foreground.clone());
            return (Target::Terminal(id), dir, fg, None);
        }
        if let Some(chat) = self.selected_chat()
            && chat.read(cx).composer_focus(cx).as_ref() == Some(focused)
        {
            let agent = self.model.agent(chat.read(cx).session());
            let dir = agent.map_or_else(|| worktree.path.clone(), |a| a.cwd.clone());
            let harness = agent.map(|a| a.harness.as_str().to_owned());
            return (Target::Composer(chat.downgrade()), dir, None, harness);
        }
        none()
    }

    /// Where a popup with `dir` runs: `pane_dir` is the target's directory.
    fn popup_dir(
        &self,
        dir: &Dir,
        worktree: &chasm_protocol::WorktreeRef,
        pane_dir: &str,
    ) -> String {
        let root = (self.model.projects.iter())
            .find(|p| p.id == worktree.project)
            .map(|p| p.root.as_str());
        let home = crate::paths::home_dir();
        resolve_dir(dir, &worktree.path, root, pane_dir, home.as_deref())
    }

    /// The popup's `RunPopup` was answered. Returns whether it was one.
    pub(super) fn command_acked(
        &mut self,
        id: ActionId,
        result: &ActResult,
        cx: &mut Context<Self>,
    ) -> bool {
        let terminal = match result {
            ActResult::Done {
                created: Some(Created::Terminal { terminal }),
                ..
            } => Some(*terminal),
            _ => None,
        };
        if let Some(at) = self.orphaned_popups.iter().position(|a| *a == id) {
            self.orphaned_popups.remove(at);
            if let Some(terminal) = terminal {
                self.close_popup_terminal(terminal, cx);
            }
            return true;
        }
        let Some(command) = self
            .popup
            .as_mut()
            .and_then(|p| p.command.as_mut())
            .filter(|c| c.action == id)
        else {
            return false;
        };
        match (result, terminal) {
            (ActResult::Rejected { reason }, _) => {
                let notice = format!(
                    "Couldn't open the popup: {}",
                    crate::actions::draft::describe(reason)
                );
                self.hide_popup(cx);
                self.notice = Some(Notice::Failed(notice));
            }
            (_, terminal) => command.terminal = terminal,
        }
        cx.notify();
        true
    }

    fn close_popup_terminal(&mut self, terminal: TerminalId, cx: &mut Context<Self>) {
        self.hub
            .update(cx, |hub, _| hub.act(Action::CloseTerminal { terminal }));
    }

    /// Ends a command popup that is no longer shown: the command is hung
    /// up and its result file removed.
    pub(super) fn end_command(&mut self, command: &CommandRun, cx: &mut Context<Self>) {
        let _ = fs::remove_file(&command.output);
        if command.recheck {
            self.hub
                .update(cx, |hub, _| hub.act(Action::RecheckHarnesses {}));
        }
        match command.terminal {
            Some(terminal) => self.close_popup_terminal(terminal, cx),
            // Its terminal is closed once chasmd names it.
            None => self.orphaned_popups.push(command.action),
        }
    }

    /// Shows the command's terminal once it runs, and finishes the popup
    /// when the command ends.
    pub(super) fn reconcile_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(popup) = &self.popup else {
            return;
        };
        let Some(command) = &popup.command else {
            return;
        };
        let Some(id) = command.terminal else {
            return;
        };
        let row = self.model.command_popup(id).cloned();
        let index = self.index_current(cx);
        let ended: Option<(Option<i32>, Option<i32>)> = match (popup.shown, &row) {
            // The view hears the exit before the Index does.
            (Some((_, run)), row) => {
                let mounted = self.terminals.get(&id).filter(|m| m.run == run);
                match mounted.map(|m| m.pane.read(cx).status().clone()) {
                    Some(Status::Exited { status, signal }) => Some((status, signal)),
                    _ => match row.as_ref().map(|r| &r.lifecycle) {
                        Some(TerminalLifecycle::Exited { status, signal }) => {
                            Some((*status, *signal))
                        }
                        _ => None,
                    },
                }
            }
            (None, Some(row)) => match &row.lifecycle {
                TerminalLifecycle::Running {} => {
                    self.show_command(id, row.run, window, cx);
                    None
                }
                // A command that failed before it was shown still shows
                // the screen it left, which its viewer reads from the run.
                TerminalLifecycle::Exited { status, signal } => {
                    if ending(*status, *signal) == Ending::Failed {
                        self.show_command(id, row.run, window, cx);
                    }
                    Some((*status, *signal))
                }
                TerminalLifecycle::Failed { message } | TerminalLifecycle::Blocked { message } => {
                    let notice = format!("The popup's command couldn't run: {message}");
                    self.hide_popup(cx);
                    self.notice = Some(Notice::Failed(notice));
                    return;
                }
                TerminalLifecycle::Waiting {} | TerminalLifecycle::Starting {} => None,
            },
            (None, None) if index => {
                self.hide_popup(cx);
                self.notice = Some(Notice::Failed(
                    "The popup's command ended as it started.".to_owned(),
                ));
                return;
            }
            (None, None) => None,
        };
        if let Some((status, signal)) = ended {
            self.command_ended(status, signal, window, cx);
            return;
        }
        let Some(popup) = &mut self.popup else {
            return;
        };
        if let Some((id, _)) = popup.shown
            && popup.focus_pane
            && let Some(mounted) = self.terminals.get(&id)
        {
            popup.focus_pane = false;
            let pane = mounted.pane.focus_handle(cx);
            if self.prefix.is_armed() {
                self.prefix.retarget(Some(pane));
            } else {
                window.focus(&pane, cx);
            }
        }
    }

    /// Shows run `run` of the command's terminal `id` in the popup.
    fn show_command(
        &mut self,
        id: TerminalId,
        run: RunSeq,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.terminals.get(&id).is_some_and(|m| m.run == run) {
            self.mount(id, run, true, window, cx);
            // The popup's own footer says how the command ended.
            if let Some(mounted) = self.terminals.get(&id) {
                mounted.pane.update(cx, |pane, _| pane.hide_exit_notice());
            }
        }
        if let Some(popup) = &mut self.popup {
            popup.shown = Some((id, run));
            popup.start_grace = None;
        }
    }

    /// The command exited: with status 0 its result goes to the target;
    /// cancelled, the popup closes; otherwise the popup stays, showing how
    /// it ended, until a key.
    fn command_ended(
        &mut self,
        status: Option<i32>,
        signal: Option<i32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ending(status, signal) {
            Ending::Succeeded => return self.finish_command(cx),
            Ending::Cancelled => return self.hide_popup(cx),
            Ending::Failed => {}
        }
        let Some(popup) = &mut self.popup else {
            return;
        };
        let Some(command) = popup.command.as_mut() else {
            return;
        };
        if command.failed.is_none() {
            command.failed = Some(failure(&command.name, status, signal));
            // A key anywhere in the popup closes it.
            window.focus(&popup.focus, cx);
            cx.notify();
        }
    }

    /// Closes the popup and gives what the command wrote to the target.
    fn finish_command(&mut self, cx: &mut Context<Self>) {
        let Some(command) = self.popup.as_ref().and_then(|p| p.command.as_ref()) else {
            return;
        };
        let text = fs::read(&command.output)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        let (target, paste) = match &command.target {
            Target::None => (Target::None, command.paste),
            Target::Terminal(id) => (Target::Terminal(*id), command.paste),
            Target::Composer(chat) => (Target::Composer(chat.clone()), command.paste),
        };
        self.hide_popup(cx);
        if !text.is_empty() {
            self.deliver(target, paste, text, cx);
        }
    }

    /// Inserts a result into its composer once that is active, which it
    /// is again a frame after the popup closed; if it doesn't come back
    /// (the chat closed or moved on), the text goes to the clipboard.
    pub(super) fn flush_insert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut pending) = self.pending_insert.take() else {
            return;
        };
        let chat = pending.chat.upgrade();
        if let Some(chat) = chat.filter(|c| c.read(cx).composer_focus(cx).is_some()) {
            // This runs while the window draws, where an edit's effects,
            // such as the composer turning a mention into a chip, wait
            // until the draw is over: inserting here would draw the text
            // raw once, before its chip.
            let text = pending.text;
            self.unmaximise_browser(cx);
            window.defer(cx, move |window, cx| {
                chat.update(cx, |chat, cx| chat.insert_text(&text, window, cx));
            });
            return;
        }
        pending.frames += 1;
        if pending.frames < INSERT_FRAMES && pending.chat.upgrade().is_some() {
            self.pending_insert = Some(pending);
            cx.notify();
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(pending.text));
        self.toast("Copied the popup's result", None, cx);
    }

    /// Puts `text` where the popup was opened from, or on the clipboard.
    pub(super) fn deliver(
        &mut self,
        target: Target,
        paste: Paste,
        text: String,
        cx: &mut Context<Self>,
    ) {
        match target {
            // The composer takes input again once the window has settled
            // without the popup, as `flush_insert` finds.
            Target::Composer(chat) => {
                self.pending_insert = Some(PendingInsert {
                    chat,
                    text,
                    frames: 0,
                });
                cx.notify();
                return;
            }
            Target::Terminal(id) => {
                let live = self
                    .terminals
                    .get(&id)
                    .filter(|m| !matches!(m.pane.read(cx).status(), Status::Exited { .. }))
                    .map(|m| m.pane.clone());
                if let Some(pane) = live {
                    pane.update(cx, |pane, cx| match paste {
                        Paste::Paste => pane.paste_text(text, cx),
                        Paste::Typed => pane.type_text(&text, cx),
                    });
                    return;
                }
            }
            Target::None => {}
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast("Copied the popup's result", None, cx);
    }
}

/// Where a popup with `dir` runs, given its worktree's path, its project's
/// root if known, and the directory of the pane it opened from.
fn resolve_dir(
    dir: &Dir,
    worktree: &str,
    project_root: Option<&str>,
    pane_dir: &str,
    home: Option<&Path>,
) -> String {
    match dir {
        Dir::Pane => pane_dir.to_owned(),
        Dir::Worktree => worktree.to_owned(),
        Dir::Project => project_root.unwrap_or(worktree).to_owned(),
        Dir::Path(path) => {
            // `~` without a home has no meaning, so the pane's directory stands.
            let Some(path) = crate::paths::expand_tilde(path, home) else {
                return pane_dir.to_owned();
            };
            if path.is_absolute() {
                path
            } else {
                Path::new(pane_dir).join(path)
            }
            .display()
            .to_string()
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Ending {
    Succeeded,
    /// The user backed out: status 130, as fzf and shells exit on Esc or
    /// ctrl-c, or killed by SIGINT.
    Cancelled,
    Failed,
}

fn ending(status: Option<i32>, signal: Option<i32>) -> Ending {
    const SIGINT: i32 = 2;
    match (status, signal) {
        (_, Some(SIGINT)) | (Some(130), None) => Ending::Cancelled,
        (Some(0), None) => Ending::Succeeded,
        _ => Ending::Failed,
    }
}

/// How a command that didn't succeed ended, as the popup shows it.
fn failure(name: &str, status: Option<i32>, signal: Option<i32>) -> String {
    match (status, signal) {
        (_, Some(signal)) => format!("{name} was killed by signal {signal}"),
        (Some(status), None) => format!("{name} exited with status {status}"),
        (None, None) => format!("{name} exited"),
    }
}

fn cells(pixels: f32, cell: f32) -> u16 {
    (pixels / cell).clamp(1., f32::from(u16::MAX)) as u16
}

/// The window's size in cells of `cell`, as a popup's size is a share of.
pub(super) fn window_cells(viewport: gpui::Size<gpui::Pixels>, cell: (f32, f32)) -> (u16, u16) {
    (
        cells(f32::from(viewport.width), cell.0),
        cells(f32::from(viewport.height), cell.1),
    )
}

/// The card of a popup whose terminal is `size` cells of `cell`, `(width,
/// height)`: the terminal and the card's `chrome`, within the window.
pub(super) fn card_size(
    size: (u16, u16),
    cell: (f32, f32),
    chrome: (gpui::Pixels, gpui::Pixels),
    viewport: gpui::Size<gpui::Pixels>,
) -> (gpui::Pixels, gpui::Pixels) {
    (
        (gpui::px(f32::from(size.0) * cell.0) + chrome.0).min(viewport.width * 0.96),
        (gpui::px(f32::from(size.1) * cell.1) + chrome.1).min(viewport.height * 0.96),
    )
}

/// A new, empty, private file for a popup's result.
fn create_output() -> std::io::Result<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    for attempt in 0..16 {
        let path = std::env::temp_dir().join(format!(
            "chasm-popup-{}-{nanos}-{attempt}",
            std::process::id()
        ));
        match chasm_core::os::private_file()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.flush()?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn dirs_resolve_against_the_pane_worktree_project_and_home() {
        let home = Some(Path::new("/home/me"));
        let go = |dir: Dir, root| {
            resolve_dir(&dir, "/w/tree", root, "/w/tree/sub", home).replace('\\', "/")
        };
        assert_eq!(go(Dir::Pane, None), "/w/tree/sub");
        assert_eq!(go(Dir::Worktree, Some("/w")), "/w/tree");
        assert_eq!(go(Dir::Project, Some("/w")), "/w");
        // A project that isn't known falls back to the worktree.
        assert_eq!(go(Dir::Project, None), "/w/tree");
        assert_eq!(go(Dir::Path("/etc".into()), None), "/etc");
        assert_eq!(go(Dir::Path("~/notes".into()), None), "/home/me/notes");
        assert_eq!(go(Dir::Path("../up".into()), None), "/w/tree/sub/../up");
    }

    #[test]
    fn status_130_and_sigint_cancel_and_other_failures_stay() {
        assert_eq!(ending(Some(0), None), Ending::Succeeded);
        assert_eq!(ending(Some(130), None), Ending::Cancelled);
        assert_eq!(ending(None, Some(2)), Ending::Cancelled);
        assert_eq!(ending(Some(1), None), Ending::Failed);
        assert_eq!(ending(Some(127), None), Ending::Failed);
        assert_eq!(ending(None, Some(9)), Ending::Failed);
        assert_eq!(ending(Some(0), Some(15)), Ending::Failed);
    }

    #[test]
    fn failures_name_the_status_or_the_signal() {
        assert_eq!(
            failure("fzf", Some(130), None),
            "fzf exited with status 130"
        );
        assert_eq!(failure("fzf", None, Some(9)), "fzf was killed by signal 9");
        assert_eq!(
            failure("fzf", Some(0), Some(15)),
            "fzf was killed by signal 15"
        );
        assert_eq!(failure("fzf", None, None), "fzf exited");
    }

    #[test]
    fn a_card_adds_its_border_header_and_padding_to_the_terminals_size() {
        // 2 px of border and half a pixel against rounding, with 12 px of
        // padding each side; then the header's 32 px and 8 and 10 px of
        // padding above and below.
        let (w, h) = card_chrome(gpui::px(16.));
        assert_eq!((f32::from(w), f32::from(h)), (26.5, 52.5));
        // The padding grows with the text size, the border doesn't.
        let (w, _) = card_chrome(gpui::px(32.));
        assert_eq!(f32::from(w), 50.5);
    }

    #[test]
    fn the_popup_shell_follows_its_size_and_the_window() {
        let chrome = card_chrome(gpui::px(16.));
        let cell = (8., 16.);
        let px = |w: f32, h: f32| gpui::size(gpui::px(w), gpui::px(h));
        let shell = |spec: &chasm_config::SizeSpec, viewport| {
            let size = spec.resolve(&Default::default(), window_cells(viewport, cell));
            let (w, h) = card_size(size, cell, chrome, viewport);
            (f32::from(w), f32::from(h))
        };
        let default = chasm_protocol::Interaction::default().popup_shell_size;
        // `big` is 80% of the window's cells, plus the card round them:
        // on a large window that is far past the old 1000 × 620 px.
        assert_eq!(shell(&default, px(2400., 1400.)), (1946.5, 1156.5));
        assert_eq!(shell(&default, px(1200., 800.)), (986.5, 692.5));
        // A size in cells is exact, until the window clips it.
        let cells = chasm_config::SizeSpec::Dims(chasm_config::Dims {
            width: chasm_config::Dim::Cells(100),
            height: chasm_config::Dim::Cells(30),
        });
        assert_eq!(shell(&cells, px(2400., 1400.)), (826.5, 532.5));
        assert_eq!(shell(&cells, px(600., 400.)), (576., 384.));
    }

    #[test]
    fn sizes_in_pixels_become_whole_cells_within_u16() {
        assert_eq!(cells(80., 8.), 10);
        assert_eq!(cells(85., 8.), 10);
        assert_eq!(cells(0., 8.), 1);
        assert_eq!(cells(1e9, 1.), u16::MAX);
    }

    #[cfg(unix)]
    #[test]
    fn output_files_are_private_empty_and_distinct() {
        let a = create_output().unwrap();
        let b = create_output().unwrap();
        assert_ne!(a, b);
        for path in [&a, &b] {
            let meta = fs::metadata(path).unwrap();
            assert_eq!(meta.len(), 0);
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            fs::remove_file(path).unwrap();
        }
    }
}
