//! Tender (`jacoborus/tender.vim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x282828);
const SHADOW: Rgba = rgb(0x323232);
const GREY3: Rgba = rgb(0x444444);
const GREY2: Rgba = rgb(0x666666);
const FG: Rgba = rgb(0xeeeeee);
const PEARL: Rgba = rgb(0xdadada);

const RED: Rgba = rgb(0xf43753);
const YELLOW: Rgba = rgb(0xffc24b);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Darker than any upstream background, so that the red of operators stays close to
        // upstream on a diff's tints.
        well: mix(rgb(0x1d1d1d), 0.60, BLACK),
        bg: BG,
        // `Folded`
        panel: rgb(0x202020),
        // `CursorLine`
        panel2: SHADOW,
        hover: mix(GREY3, 0.50, SHADOW),
        // Between `Visual` and `PMenu`
        sel: mix(rgb(0x335261), 0.60, rgb(0x293b44)),
        border: mix(GREY3, 0.50, BG),
        edge: GREY3,
        edge_hover: GREY2,
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.60, WHITE),
        // `gandalf`
        text2: rgb(0xbbbbbb),
        // `StatusLineNC`
        muted: rgb(0x999999),
        faint: GREY2,
    },
    accents: AccentSet {
        accent: rgb(0x73cef4),
        red: RED,
        green: rgb(0xc9d05c),
        yellow: YELLOW,
        // The palette has no orange.
        orange: mix(RED, 0.50, YELLOW),
        // The palette has no purple: this is the terminal's magenta.
        purple: rgb(0xd3b987),
        cyan: rgb(0x73cef4),
        ask: rgb(0xb3deef),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc9d05c),
        import: rgb(0xc9d05c),
        return_: rgb(0x73cef4),
        declaration: rgb(0x73cef4),
        function_keyword: rgb(0x73cef4),
        operator: RED,
        // As the theme's JavaScript and TypeScript groups have punctuation,
        // parameters and keys
        punctuation: rgb(0xb3deef),
        tag_punctuation: rgb(0x73cef4),
        string: rgb(0xd3b987),
        escape: rgb(0x73cef4),
        regexp: rgb(0x73cef4),
        number: YELLOW,
        boolean: rgb(0xffc24b),
        constant: YELLOW,
        ty: rgb(0x73cef4),
        builtin_type: rgb(0x73cef4),
        function: rgb(0xb3deef),
        builtin_function: rgb(0x73cef4),
        macro_: rgb(0xc9d05c),
        identifier: rgb(0xdadada),
        variable: PEARL,
        builtin_variable: rgb(0x73cef4),
        parameter: YELLOW,
        property: PEARL,
        key: rgb(0xb3deef),
        tag: rgb(0x73cef4),
        attribute: rgb(0x73cef4),
        annotation: rgb(0xc9d05c),
        comment: GREY2,
        heading: rgb(0xb3deef),
        list_marker: YELLOW,
        inserted: rgb(0xc9d05c),
        deleted: RED,
        changed: rgb(0xb3deef),
        diff_range: rgb(0xc9d05c),
        invalid: RED,
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: FG,
        selection: rgb(0x293b44),
        // Colour 0 is the background upstream, so nothing in it would show:
        // this is `grey3`.
        ansi: ansi([
            0x444444, 0xf43753, 0xc9d05c, 0xffc24b, 0xb3deef, 0xd3b987, 0x73cef4, 0xeeeeee,
            0x1d1d1d, 0xf43753, 0xc9d05c, 0xffc24b, 0xb3deef, 0xd3b987, 0x73cef4, 0xffffff,
        ]),
    },
};

/// Tender (dark).
pub static TENDER: ColorScheme = build_preset(ThemeId::Tender, &PALETTE);
