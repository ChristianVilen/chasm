//! Dev control's window requests outside macOS, where they drive no
//! window: each fails, saying so.

use anyhow::{Result, bail};
use gpui::{AnyWindowHandle, AsyncApp, Window};

const UNSUPPORTED: &str = "dev control drives the window through AppKit, only on macOS";

pub(super) fn ordered_in(_window: &Window) -> Result<bool> {
    bail!(UNSUPPORTED)
}

pub(super) fn request_frame(_window: AnyWindowHandle, _cx: &mut AsyncApp) -> Result<()> {
    bail!(UNSUPPORTED)
}

pub(super) fn float(_window: &Window) -> Result<()> {
    bail!(UNSUPPORTED)
}

pub(super) fn hide(_window: &Window) -> Result<()> {
    bail!(UNSUPPORTED)
}

pub(super) fn ignore_pointer(_window: &Window, _ignore: bool) -> Result<()> {
    bail!(UNSUPPORTED)
}

pub(super) fn to_corner(_window: &Window) -> Result<()> {
    bail!(UNSUPPORTED)
}

/// The window's number and its frame, title bar included.
pub(super) struct ScreenFrame {
    pub number: isize,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

pub(super) fn screen_frame(_window: &Window) -> Result<ScreenFrame> {
    bail!(UNSUPPORTED)
}
