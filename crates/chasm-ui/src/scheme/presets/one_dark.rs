//! Official One Dark palette (`navarasu/onedark.nvim` / Atom One Dark, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, mix, rgb};

const BG_BLACK: Rgba = rgb(0x181a1f);
const BG_D: Rgba = rgb(0x21252b);
const BG0: Rgba = rgb(0x282c34);
const BG1: Rgba = rgb(0x31353f);
const BG2: Rgba = rgb(0x393f4a);
const BG3: Rgba = rgb(0x3b3f4c);

const FG: Rgba = rgb(0xabb2bf);
const LIGHT_GREY: Rgba = rgb(0x848b98);
const GREY: Rgba = rgb(0x5c6370);

const ONE_DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: BG_BLACK,
        bg: BG0,
        panel: BG_D,
        panel2: BG1,
        hover: BG2,
        sel: BG3,
        border: mix(BG1, 0.50, BG2),
        edge: BG2,
        edge_hover: GREY,
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.72, WHITE),
        text2: mix(FG, 0.76, LIGHT_GREY),
        muted: LIGHT_GREY,
        faint: GREY,
    },
    accents: AccentSet {
        accent: rgb(0x61afef),
        red: rgb(0xe86671),
        green: rgb(0x98c379),
        yellow: rgb(0xe5c07b),
        orange: rgb(0xd19a66),
        purple: rgb(0xc678dd),
        cyan: rgb(0x56b6c2),
        ask: rgb(0x61afef),
        variable: rgb(0xe86671),
    },
    terminal: TerminalSpec {
        background: BG0,
        foreground: FG,
        cursor: rgb(0x61afef),
        selection: BG3,
        // Derived from upstream One Dark swatches (`navarasu/onedark.nvim`)
        // with `#dcdcdc` for bright white (ANSI 15).
        ansi: ansi([
            0x181a1f, 0xe86671, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
            0x5c6370, 0xe86671, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xdcdcdc,
        ]),
    },
};

/// One Dark.
pub static ONE_DARK: ColorScheme = build_preset(ThemeId::OneDark, &ONE_DARK_PALETTE);
