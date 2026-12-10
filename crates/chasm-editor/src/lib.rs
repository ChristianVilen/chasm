//! A soft-wrapping, undoable plain-text editor.

#[macro_use]
pub mod platform;
mod buffer;
mod editor;
mod element;
mod movement;
pub mod timing;

pub use editor::{
    ClipboardOverride, ContextMenuItem, ContextMenuRenderer, DeleteToLineStart, DismissMenu,
    Editor, EditorEvent, EditorStyle, PasteAsText, Redo, Right, Undo, action_for, init,
    take_clipboard,
};
