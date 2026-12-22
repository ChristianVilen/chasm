//! Nightfly (`bluz71/vim-nightfly-colors`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x011627);
const FG: Rgba = rgb(0xc3ccdc);
const REGAL_BLUE: Rgba = rgb(0x1d3b53);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x01111e),
        bg: BG,
        // `CursorLine`
        panel: rgb(0x092236),
        // `deep_blue`
        panel2: rgb(0x0e293f),
        hover: mix(REGAL_BLUE, 0.50, rgb(0x0e293f)),
        // `Visual`
        sel: REGAL_BLUE,
        border: mix(REGAL_BLUE, 0.60, BG),
        edge: REGAL_BLUE,
        // `FloatBorder`
        edge_hover: rgb(0x334e65),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        // `TabLine`
        text2: rgb(0xa1aab8),
        muted: mix(FG, 0.70, BG),
        // `graphite_blue`
        faint: rgb(0x768799),
    },
    accents: AccentSet {
        accent: rgb(0x82aaff),
        red: rgb(0xfc514e),
        green: rgb(0xa1cd5e),
        yellow: rgb(0xe3d18a),
        orange: rgb(0xf78c6c),
        purple: rgb(0xc792ea),
        cyan: rgb(0x7fdbca),
        ask: rgb(0x82aaff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc792ea),
        import: rgb(0xff5874),
        return_: rgb(0xc792ea),
        declaration: rgb(0xc792ea),
        function_keyword: rgb(0xc792ea),
        operator: rgb(0xff5874),
        punctuation: FG,
        tag_punctuation: rgb(0xa1cd5e),
        string: rgb(0xecc48d),
        escape: rgb(0xff5874),
        regexp: rgb(0x7fdbca),
        number: rgb(0xf78c6c),
        boolean: rgb(0xff5874),
        constant: rgb(0x7fdbca),
        ty: rgb(0x21c7a8),
        builtin_type: rgb(0x21c7a8),
        function: rgb(0x82aaff),
        builtin_function: rgb(0x82aaff),
        macro_: rgb(0x7fdbca),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xa1cd5e),
        parameter: rgb(0xe39aa6),
        property: rgb(0xb0b2f4),
        key: rgb(0xb0b2f4),
        tag: rgb(0x82aaff),
        attribute: rgb(0x7fdbca),
        annotation: rgb(0x82aaff),
        comment: rgb(0x7c8f8f),
        // The first two levels in Markdown
        heading: rgb(0xb0b2f4),
        list_marker: rgb(0xff5874),
        inserted: rgb(0xa1cd5e),
        deleted: rgb(0xfc514e),
        changed: rgb(0x87bcff),
        diff_range: rgb(0x82aaff),
        invalid: rgb(0xfc514e),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0xa1aab8),
        selection: REGAL_BLUE,
        // The editor's own table; the files in `extras/` have fewer colours
        ansi: ansi([
            0x1d3b53, 0xfc514e, 0xa1cd5e, 0xe3d18a, 0x82aaff, 0xc792ea, 0x7fdbca, 0xc3ccdc,
            0x7c8f8f, 0xff5874, 0x21c7a8, 0xecc48d, 0x87bcff, 0xae81ff, 0x85dc85, 0xd6deeb,
        ]),
    },
};

/// Nightfly (dark).
pub static NIGHTFLY: ColorScheme = build_preset(ThemeId::Nightfly, &PALETTE);
