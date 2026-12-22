//! Moonfly (`bluz71/vim-moonfly-colors`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x080808);
const FG: Rgba = rgb(0xc6c6c6);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x040404),
        bg: BG,
        // `TabLineSel` and `ColorColumn`
        panel: rgb(0x121212),
        // `Pmenu` and `NormalFloat`
        panel2: rgb(0x212121),
        // `TabLine`
        hover: rgb(0x292929),
        // `Visual`
        sel: rgb(0x323437),
        // `grey11`
        border: rgb(0x1c1c1c),
        // `grey18`
        edge: rgb(0x2e2e2e),
        // `grey27`
        edge_hover: rgb(0x444444),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        // `grey70`, `grey62` and `grey50`
        text2: rgb(0xb2b2b2),
        muted: rgb(0x9e9e9e),
        faint: rgb(0x808080),
    },
    accents: AccentSet {
        accent: rgb(0x80a0ff),
        red: rgb(0xff5d5d),
        green: rgb(0x8cc85f),
        yellow: rgb(0xe3c78a),
        orange: rgb(0xde935f),
        purple: rgb(0xcf87e8),
        cyan: rgb(0x79dac8),
        ask: rgb(0x80a0ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xcf87e8),
        import: rgb(0xe65e72),
        return_: rgb(0xcf87e8),
        declaration: rgb(0xcf87e8),
        function_keyword: rgb(0xcf87e8),
        operator: rgb(0xe65e72),
        punctuation: FG,
        tag_punctuation: rgb(0x8cc85f),
        string: rgb(0xc6c684),
        escape: rgb(0xe65e72),
        regexp: rgb(0x79dac8),
        number: rgb(0xde935f),
        boolean: rgb(0xe65e72),
        constant: rgb(0x79dac8),
        ty: rgb(0x36c692),
        builtin_type: rgb(0x36c692),
        function: rgb(0x74b2ff),
        builtin_function: rgb(0x74b2ff),
        macro_: rgb(0x79dac8),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0x8cc85f),
        parameter: rgb(0xe196a2),
        property: rgb(0xadadf3),
        key: rgb(0xadadf3),
        tag: rgb(0x80a0ff),
        attribute: rgb(0x79dac8),
        annotation: rgb(0x74b2ff),
        comment: rgb(0x949494),
        // The first two levels in Markdown
        heading: rgb(0xadadf3),
        list_marker: rgb(0xe65e72),
        inserted: rgb(0x8cc85f),
        deleted: rgb(0xff5d5d),
        changed: rgb(0x74b2ff),
        diff_range: rgb(0x74b2ff),
        invalid: rgb(0xff5d5d),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0x9e9e9e),
        selection: rgb(0x323437),
        // The editor's own table, which `extras/moonfly-ghostty.conf` shares
        ansi: ansi([
            0x323437, 0xff5d5d, 0x8cc85f, 0xe3c78a, 0x80a0ff, 0xcf87e8, 0x79dac8, 0xc6c6c6,
            0x949494, 0xff5189, 0x36c692, 0xc6c684, 0x74b2ff, 0xae81ff, 0x85dc85, 0xe4e4e4,
        ]),
    },
};

/// Moonfly (dark).
pub static MOONFLY: ColorScheme = build_preset(ThemeId::Moonfly, &PALETTE);
