//! Paints a PTY shim's terminal ([`chasm_shim_protocol::Screen`]) in GPUI.
//!
//! [`TerminalView`] holds a screen and paints it on a fixed cell grid with
//! [`TerminalElement`]; [`CellGeometry`] says where the cells landed.
//! [`TerminalPane`] is a live terminal: a view kept up to date by a
//! [`chasm_client::terminal::Viewer`] attached to the terminal's shim; it
//! takes keys and the platform's text input in its [`KEY_CONTEXT`], where
//! [`bind_keys`] binds [`Paste`] and [`Copy`]. The embedder binds
//! a key to [`Find`], which opens a find bar searching the shim's scrollback. The view handles
//! the pointer: mouse reports, scrollback, selection and links.

mod element;
mod find;
mod geometry;
mod grid;
mod ime;
mod keyboard;
mod links;
mod padding;
mod pane;
mod pointer;
mod selection;
mod theme;
mod trace;
mod view;
mod viewport;

pub use chasm_client::terminal::Ran;
pub use chasm_shim_protocol::Rgb;
pub use element::{TerminalElement, font_metrics};
pub use find::{
    CASE_KEY, CloseFind, FIND_CONTEXT, Find, FindKeys, FindNewer, FindOlder, REGEX_KEY, ToggleCase,
    ToggleRegex,
};
pub use geometry::{CellGeometry, FontMetrics};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use keyboard::PastePrimary;
pub use keyboard::{
    Clear, KEY_CONTEXT, PASTE_KEY, Paste, Scroll, SelectAll, bind_keys, key_events,
};
pub use links::{Target as LinkTarget, openable, split_citation};
pub use pane::{
    ReconnectOutcome, START_GRACE, Sending, TerminalEndpoint, TerminalPane, TerminalPaneEvent,
    TerminalSettings, file_drag, restore_drag_hover,
};
pub use pointer::Copy;
pub use selection::Selection;
pub use theme::TerminalTheme;
pub use trace::ENV as TRACE_ENV;
pub use view::{LinkRouter, Missing, SelectedText, TerminalFont, TerminalView, ViewRequest};
