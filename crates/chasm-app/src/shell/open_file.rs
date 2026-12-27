//! Opening a file of the worktree in view by name, and remembering the
//! files opened.

use std::path::{Path, PathBuf};

use chasm_protocol::WorktreeRef;
use gpui::{AppContext, Context, Window};

use super::Shell;
use super::keys::Open;
use crate::file_picker::{FilePicker, FilePickerEvent};
use crate::prefix::Held;

impl Shell {
    /// Opens the file picker on the worktree in view.
    pub(super) fn pick_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(worktree) = self.selected_worktree() else {
            return;
        };
        let root = Path::new(&worktree.path).to_owned();
        let recent = self.opened_files.of(&worktree.path).to_vec();
        let current = (self.file_in_view(cx))
            .and_then(|(path, ..)| Some(path.strip_prefix(&root).ok()?.to_str()?.to_owned()));
        let restore = window.focused(cx);
        let host = self.host.id().clone();
        let picker = cx.new(|cx| FilePicker::new(host, root.clone(), recent, current, window, cx));
        let events = cx.subscribe_in(
            &picker,
            window,
            move |this, _, event: &FilePickerEvent, window, cx| {
                let Some(open) = this.chooser.take() else {
                    return;
                };
                let key = match event {
                    FilePickerEvent::Chose { key, .. } => key.as_deref(),
                    FilePickerEvent::Dismissed(key) => *key,
                };
                // The key that ended it is still down: its repeats aren't
                // for what gets focus next.
                if let Some(key) = key {
                    this.prefix.held = Some(Held::new(key, window.modifiers()));
                }
                let edit = match event {
                    FilePickerEvent::Chose { edit, .. } => *edit,
                    FilePickerEvent::Dismissed(_) => true,
                };
                // Focus goes back where it was, unless the selection moved
                // meanwhile or the viewer takes it.
                if edit {
                    match open.restore.filter(|_| open.over == this.leaf_in_view()) {
                        Some(handle) => this.refocus = Some(handle),
                        None => this.focus_selected = true,
                    }
                }
                if let FilePickerEvent::Chose { path, line, .. } = event {
                    this.open_in_worktree(root.join(path), *line, edit, &worktree, window, cx);
                }
                this.mark_seen();
                cx.notify();
            },
        );
        self.chooser = Some(Open::new(
            picker.into(),
            restore,
            self.leaf_in_view(),
            events,
        ));
        cx.notify();
    }

    /// Opens the file at `path` of `worktree` at `line`, in the editor with
    /// `edit`, else in the viewer.
    pub(super) fn open_in_worktree(
        &mut self,
        path: PathBuf,
        line: Option<u32>,
        edit: bool,
        worktree: &WorktreeRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if edit {
            self.note_opened(&path, cx);
            return self.edit_file(path, line, Some(worktree), cx);
        }
        self.unmaximise_beside(cx);
        let view = crate::chat::ViewFile {
            worktree: Some(worktree.clone()),
            path,
            line,
        };
        self.view_file(&view, window, cx);
    }

    /// Remembers the file at `path` as opened in the worktree holding it,
    /// to be stored.
    pub(super) fn note_opened(&mut self, path: &Path, cx: &mut Context<Self>) {
        // The deepest: a worktree can be inside another.
        let holding = (self.model.projects.iter().flat_map(|p| &p.worktrees))
            .filter_map(|w| Some((&w.path, path.strip_prefix(&w.path).ok()?.to_str()?)))
            .max_by_key(|(at, _)| at.len());
        if let Some((at, file)) = holding
            && self.opened_files.record(at, file)
        {
            self.ui_dirty = true;
            self.save_ui_state(cx);
        }
    }
}
