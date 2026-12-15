//! A soft-wrapping, undoable plain-text editor.

#[macro_use]
pub mod platform;
mod buffer;
mod chips;
mod editor;
mod element;
mod movement;
pub(crate) mod timing;

pub use chips::Chip;
pub use editor::{
    ChipTip, ClipboardOverride, ContextMenuItem, ContextMenuRenderer, DeleteToLineStart,
    DismissMenu, Editor, EditorEvent, EditorStyle, PasteAsText, Redo, Right, Undo, action_for,
    init, take_clipboard,
};
