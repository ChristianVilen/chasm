//! Paints a PTY shim's terminal ([`chasm_shim_protocol::Screen`]) in GPUI.
//!
//! [`TerminalView`] holds a screen and paints it on a fixed cell grid with
//! [`TerminalElement`]; [`CellGeometry`] says where the cells landed.

mod element;
mod geometry;
mod grid;
mod theme;
mod view;

pub use element::{TerminalElement, font_metrics};
pub use geometry::{CellGeometry, FontMetrics};
pub use theme::TerminalTheme;
pub use view::{TerminalFont, TerminalView};
