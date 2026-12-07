//! A markdown source editor: a soft-wrapping, undoable plain-text editor
//! with light markdown highlighting.

#[macro_use]
pub mod platform;
mod buffer;
mod editor;
mod element;
mod highlight;
mod movement;
pub mod timing;

pub use editor::{
    ClipboardOverride, ContextMenuItem, ContextMenuRenderer, DeleteToLineStart, DismissMenu,
    Editor, EditorEvent, EditorStyle, Ghost, Redo, Right, TrackedId, Undo, flash_alpha, init,
    take_clipboard,
};
