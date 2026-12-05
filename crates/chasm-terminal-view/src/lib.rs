//! Paints a PTY shim's terminal ([`chasm_shim_protocol::Screen`]) in GPUI.
//!
//! [`TerminalView`] holds a screen and paints it on a fixed cell grid with
//! [`TerminalElement`]; [`CellGeometry`] says where the cells landed.
//! [`TerminalPane`] is a live terminal: a view kept up to date by a
//! [`chasm_client::terminal::Viewer`] attached to the terminal's shim.

mod element;
mod geometry;
mod grid;
mod pane;
mod theme;
mod view;

pub use element::{TerminalElement, font_metrics};
pub use geometry::{CellGeometry, FontMetrics};
pub use pane::{TerminalPane, TerminalPaneEvent};
pub use theme::TerminalTheme;
pub use view::{TerminalFont, TerminalView};
