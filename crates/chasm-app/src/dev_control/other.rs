//! Window requests on builds without an AppKit or headless backend.

use super::ScreenFrame;
use anyhow::{Result, bail};
use gpui::{AnyWindowHandle, App, AsyncApp, Pixels, Size, Window};

const UNSUPPORTED: &str = "dev control needs macOS or a Linux build with --features demo-capture";

pub(super) fn resize(window: &mut Window, size: Size<Pixels>, _: &mut App) {
    window.resize(size);
}

pub(super) fn ordered_in(_window: &Window) -> Result<bool> {
    bail!(UNSUPPORTED)
}

pub(super) fn request_frame(_window: AnyWindowHandle, _cx: &mut AsyncApp) -> Result<()> {
    bail!(UNSUPPORTED)
}

pub(super) async fn set_active(_: AnyWindowHandle, _: bool, _: &mut AsyncApp) -> Result<()> {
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

pub(super) fn screen_frame(_window: &Window) -> Result<ScreenFrame> {
    bail!(UNSUPPORTED)
}
