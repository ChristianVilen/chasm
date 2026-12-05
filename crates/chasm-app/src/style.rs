//! The shell's colors and fonts, from the HTML prototype's dark palette.

use gpui::{Rgba, rgb};

pub fn bg() -> Rgba {
    rgb(0x131417)
}
pub fn panel() -> Rgba {
    rgb(0x191a1e)
}
pub fn panel2() -> Rgba {
    rgb(0x202227)
}
pub fn hover() -> Rgba {
    rgb(0x25272d)
}
pub fn sel() -> Rgba {
    rgb(0x2b2e36)
}
pub fn border() -> Rgba {
    rgb(0x2b2d33)
}
pub fn edge() -> Rgba {
    rgb(0x3a3d46)
}
pub fn text() -> Rgba {
    rgb(0xd9dbe0)
}
pub fn text2() -> Rgba {
    rgb(0xb4b7bf)
}
pub fn muted() -> Rgba {
    rgb(0x8d919b)
}
pub fn faint() -> Rgba {
    rgb(0x666a74)
}
pub fn run() -> Rgba {
    rgb(0x6fcf97)
}
pub fn wait() -> Rgba {
    rgb(0xf2b155)
}
pub fn fail() -> Rgba {
    rgb(0xef6b73)
}

pub const MONO: &str = "Menlo";
