//! A soft-wrapping, undoable plain-text editor.

#[macro_use]
pub mod platform;
mod buffer;
mod chips;
mod editor;
mod element;
mod lists;
mod movement;
pub(crate) mod timing;

pub use chips::Chip;
pub use editor::{
    ChipTip, ClipboardOverride, ContextMenuItem, ContextMenuRenderer, Copy, Cut, Delete,
    DeleteToLineStart, DismissMenu, Editor, EditorEvent, EditorStyle, Paste, PasteAsText, Redo,
    Right, SelectAll, Undo, action_for, init, take_clipboard,
};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use editor::{
    read_primary_text, reserve_primary_generation, write_primary_text,
    write_primary_text_if_current,
};
