//! Apprentice (`romainl/Apprentice`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x262626);
const ALMOST_BLACK: Rgba = rgb(0x1c1c1c);
const DARK_GREY: Rgba = rgb(0x303030);
const GREY: Rgba = rgb(0x444444);
const FG: Rgba = rgb(0xbcbcbc);

const LIGHT_BLUE: Rgba = rgb(0x87afd7);
const LIGHT_PURPLE: Rgba = rgb(0x8787af);
const LIGHT_GREEN: Rgba = rgb(0x87af87);
const GREEN: Rgba = rgb(0x5f875f);
const YELLOW: Rgba = rgb(0xffffaf);
const AQUA: Rgba = rgb(0x5f8787);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Darker than any upstream background, so that greens and reds stay close to
        // upstream on a diff's tints.
        well: mix(ALMOST_BLACK, 0.60, BLACK),
        bg: BG,
        // `ColorColumn`, `LineNr` and `SignColumn`
        panel: ALMOST_BLACK,
        // `CursorLine`
        panel2: DARK_GREY,
        hover: mix(GREY, 0.35, DARK_GREY),
        // `Pmenu` is `grey` itself, on which text would have to be lighter.
        sel: mix(GREY, 0.75, DARK_GREY),
        border: mix(GREY, 0.45, BG),
        // `VertSplit`
        edge: GREY,
        // `NonText`
        edge_hover: rgb(0x585858),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.60, WHITE),
        text2: mix(FG, 0.88, BG),
        muted: mix(FG, 0.75, BG),
        faint: rgb(0x6c6c6c),
    },
    // The brighter of each pair of colours, as the darker ones are too dim for text
    accents: AccentSet {
        accent: LIGHT_BLUE,
        red: rgb(0xaf5f5f),
        green: LIGHT_GREEN,
        yellow: YELLOW,
        orange: rgb(0xff8700),
        purple: LIGHT_PURPLE,
        cyan: rgb(0x5fafaf),
        ask: LIGHT_BLUE,
    },
    syntax: SyntaxScheme {
        keyword: LIGHT_BLUE,
        import: LIGHT_BLUE,
        return_: LIGHT_BLUE,
        declaration: LIGHT_BLUE,
        function_keyword: LIGHT_BLUE,
        operator: LIGHT_BLUE,
        punctuation: GREEN,
        tag_punctuation: rgb(0x5f875f),
        string: LIGHT_GREEN,
        escape: GREEN,
        regexp: GREEN,
        number: rgb(0xff8700),
        boolean: rgb(0xff8700),
        constant: rgb(0xff8700),
        ty: LIGHT_PURPLE,
        builtin_type: LIGHT_PURPLE,
        function: YELLOW,
        builtin_function: YELLOW,
        macro_: AQUA,
        identifier: FG,
        variable: FG,
        builtin_variable: GREEN,
        parameter: FG,
        property: FG,
        key: rgb(0x5f87af),
        tag: LIGHT_BLUE,
        attribute: LIGHT_BLUE,
        annotation: AQUA,
        comment: rgb(0x6c6c6c),
        heading: GREEN,
        list_marker: GREEN,
        inserted: LIGHT_GREEN,
        deleted: rgb(0xaf5f5f),
        changed: YELLOW,
        diff_range: AQUA,
        invalid: rgb(0xaf5f5f),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: FG,
        // `Visual` is `LIGHT_BLUE` under dark text; this is as much of it as
        // light text can be read on.
        selection: mix(LIGHT_BLUE, 0.25, BG),
        ansi: ansi([
            0x1c1c1c, 0xaf5f5f, 0x5f875f, 0x87875f, 0x5f87af, 0x5f5f87, 0x5f8787, 0x6c6c6c,
            0x444444, 0xff8700, 0x87af87, 0xffffaf, 0x87afd7, 0x8787af, 0x5fafaf, 0xffffff,
        ]),
    },
};

/// Apprentice (dark).
pub static APPRENTICE: ColorScheme = build_preset(ThemeId::Apprentice, &PALETTE);
