//! Sonokai (`sainnhe/sonokai`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x2c2e34);
const FG: Rgba = rgb(0xe2e2e3);
const GREY: Rgba = rgb(0x7f8490);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `black`
        well: rgb(0x181819),
        bg: BG,
        // `bg_dim`, as `NvimTreeNormal`
        panel: rgb(0x222327),
        // `bg1`
        panel2: rgb(0x33353f),
        // `bg3`
        hover: rgb(0x3b3e48),
        // `bg4`, as `Visual`
        sel: rgb(0x414550),
        // `bg3`: upstream splits windows with `black`, darker than the panel.
        border: rgb(0x3b3e48),
        // `grey_dim`
        edge: rgb(0x595f6f),
        edge_hover: GREY,
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        text2: mix(FG, 0.72, GREY),
        muted: mix(FG, 0.38, GREY),
        faint: GREY,
    },
    accents: AccentSet {
        accent: rgb(0x76cce0),
        red: rgb(0xfc5d7c),
        green: rgb(0x9ed072),
        yellow: rgb(0xe7c664),
        orange: rgb(0xf39660),
        purple: rgb(0xb39df3),
        cyan: rgb(0x76cce0),
        // Between `purple` and `red`: every colour of upstream's has a status.
        ask: mix(rgb(0xb39df3), 0.50, rgb(0xfc5d7c)),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xfc5d7c),
        import: rgb(0xfc5d7c),
        return_: rgb(0xfc5d7c),
        declaration: rgb(0xfc5d7c),
        function_keyword: rgb(0xfc5d7c),
        operator: rgb(0xfc5d7c),
        punctuation: GREY,
        tag_punctuation: rgb(0xfc5d7c),
        string: rgb(0xe7c664),
        escape: rgb(0x9ed072),
        regexp: rgb(0x9ed072),
        number: rgb(0xb39df3),
        boolean: rgb(0xb39df3),
        constant: FG,
        ty: rgb(0x76cce0),
        builtin_type: rgb(0x76cce0),
        function: rgb(0x9ed072),
        builtin_function: rgb(0x9ed072),
        macro_: rgb(0x9ed072),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xb39df3),
        parameter: FG,
        property: rgb(0xf39660),
        key: rgb(0xf39660),
        tag: rgb(0x76cce0),
        attribute: rgb(0x9ed072),
        annotation: rgb(0x76cce0),
        comment: GREY,
        heading: rgb(0xfc5d7c),
        list_marker: rgb(0xe7c664),
        inserted: rgb(0x9ed072),
        deleted: rgb(0xfc5d7c),
        changed: rgb(0x76cce0),
        diff_range: rgb(0x76cce0),
        invalid: rgb(0xfc5d7c),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: FG,
        selection: rgb(0x414550),
        // Upstream's `g:terminal_color_*`, where cyan is orange
        ansi: ansi([
            0x181819, 0xfc5d7c, 0x9ed072, 0xe7c664, 0x76cce0, 0xb39df3, 0xf39660, 0xe2e2e3,
            0x7f8490, 0xfc5d7c, 0x9ed072, 0xe7c664, 0x76cce0, 0xb39df3, 0xf39660, 0xe2e2e3,
        ]),
    },
};

/// Sonokai (dark).
pub static SONOKAI: ColorScheme = build_preset(ThemeId::Sonokai, &PALETTE);
