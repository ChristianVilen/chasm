//! The menus of a file and of an image, in a chat, its viewer, the changes
//! panel and the terminal.

use chasm_protocol::WorktreeRef;
use chasm_ui::menu::MenuItem;
use gpui::{SharedString, prelude::*};

use crate::file_actions::{Discards, FileDiff, FileTarget, ImageSource};

/// Where a worktree opens outside Chasm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenIn {
    Editor,
    FileManager,
}

/// What an item of a file's or an image's menu does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FilePick {
    Copy(String),
    /// Copies a changed file's diff.
    CopyDiff(FileDiff),
    /// Copies the image file at that path.
    CopyImage(std::path::PathBuf),
    OpenIn(OpenIn),
    /// Opens the menu's changed file whole in the changes panel.
    OpenWhole,
    /// Opens the diff of the turn that changed the menu's file.
    OpenDiff,
    /// Discards the uncommitted changes of the worktree's file at that
    /// path, or all of them.
    Discard(WorktreeRef, Option<String>),
}

pub const OPEN_IN_EDITOR: &str = "Open in editor";

/// The key that opens a file whole, as it is shown.
pub const WHOLE_KEY: &str = "O";

fn item(
    label: impl Into<SharedString>,
    detail: Option<String>,
    pick: FilePick,
) -> MenuItem<FilePick> {
    MenuItem::action(label, pick).when_some(detail, MenuItem::detail)
}

fn disabled(
    label: impl Into<SharedString>,
    detail: Option<String>,
    pick: FilePick,
) -> MenuItem<FilePick> {
    item(label, detail, pick).enabled(false)
}

fn separator() -> MenuItem<FilePick> {
    MenuItem::separator()
}

/// A changed or linked file's menu: copy its path from its worktree's
/// root, its whole path unless that is the path, and a changed file's
/// diff, open it in the editor unless it is a video, and reveal it in the
/// file manager. A file
/// gone from disk can only be copied. `editor_blocked` is why the editor
/// doesn't open a server's file, if it doesn't.
pub fn file_menu(file: &FileTarget, editor_blocked: Option<String>) -> Vec<MenuItem<FilePick>> {
    let remote = !file.host.is_local();
    let gone = || Some("missing".to_owned());
    let there = |label: &str, how| {
        if remote {
            disabled(
                label.to_owned(),
                Some("remote".into()),
                FilePick::OpenIn(how),
            )
        } else if file.exists {
            item(label.to_owned(), None, FilePick::OpenIn(how))
        } else {
            disabled(label.to_owned(), gone(), FilePick::OpenIn(how))
        }
    };
    let copy_label = if remote {
        "Copy remote path"
    } else {
        "Copy path"
    };
    let mut items = Vec::new();
    if let Some(label) = file.whole {
        let key = WHOLE_KEY.to_owned();
        // The panel shows a server's files too.
        items.push(match file.exists || remote {
            true => item(label, Some(key), FilePick::OpenWhole),
            false => disabled(label, gone(), FilePick::OpenWhole),
        });
        items.push(separator());
    }
    items.push(item(copy_label, None, FilePick::Copy(file.path.clone())));
    if !file.is_absolute() {
        items.push(item(
            if remote {
                "Copy absolute remote path"
            } else {
                "Copy absolute path"
            },
            None,
            FilePick::Copy(file.absolute()),
        ));
    }
    if file.changed {
        items.push(match &file.diff {
            Some(diff) => item("Copy diff", None, FilePick::CopyDiff(diff.clone())),
            None => disabled(
                "Copy diff",
                None,
                FilePick::CopyDiff(FileDiff::Ready(String::new())),
            ),
        });
    }
    items.push(separator());
    if !crate::attachments::video::is_video_path(std::path::Path::new(&file.path)) {
        items.push(match editor_blocked {
            Some(why) => disabled(OPEN_IN_EDITOR, Some(why), FilePick::OpenIn(OpenIn::Editor)),
            None if remote => item(OPEN_IN_EDITOR, None, FilePick::OpenIn(OpenIn::Editor)),
            None => there(OPEN_IN_EDITOR, OpenIn::Editor),
        });
    }
    items.push(there(crate::open_in::REVEAL, OpenIn::FileManager));
    // The lookup finishes after the menu opens. Keep earlier items in order.
    if file.turn.is_some() {
        items.push(item("Open diff", None, FilePick::OpenDiff));
    }
    if let Some(discards) = &file.discards {
        items.push(separator());
        items.push(discard("Discard changes", discards, Some(&file.path)));
    }
    items
}

pub fn discard(label: &str, of: &Discards, path: Option<&str>) -> MenuItem<FilePick> {
    let pick = FilePick::Discard(of.worktree.clone(), path.map(str::to_owned));
    match &of.blocked {
        Some(why) => disabled(label.to_owned(), Some(why.clone()), pick),
        None => item(label.to_owned(), None, pick),
    }
}

/// An image's menu: copy the image file at `image`, then the menu of
/// the file the chat names, or for one the user sent, reveal the store's
/// copy, whose path means nothing to them.
pub fn image_menu(
    image: &std::path::Path,
    source: &ImageSource,
    editor_blocked: Option<String>,
) -> Vec<MenuItem<FilePick>> {
    let mut items = vec![item(
        "Copy Image",
        None,
        FilePick::CopyImage(image.to_owned()),
    )];
    match source {
        ImageSource::Named(file) => {
            items.push(separator());
            items.extend(file_menu(file, editor_blocked));
        }
        ImageSource::Sent { exists } => {
            let reveal = FilePick::OpenIn(OpenIn::FileManager);
            items.push(separator());
            items.push(match exists {
                true => item(crate::open_in::REVEAL, None, reveal),
                false => disabled(crate::open_in::REVEAL, Some("missing".into()), reveal),
            });
        }
        ImageSource::Tool => {}
    }
    items
}
