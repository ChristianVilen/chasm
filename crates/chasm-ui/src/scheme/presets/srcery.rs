//! Srcery (`srcery-colors/srcery-vim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x121110);
const GRAY3: Rgba = rgb(0x312f2c);
const GRAY4: Rgba = rgb(0x3b3935);
const FG: Rgba = rgb(0xfce8c3);
const COLOR_WHITE: Rgba = rgb(0xc5b088);
const BRIGHT_BLACK: Rgba = rgb(0x917e6b);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `hard_black`
        well: rgb(0x0e0d0c),
        bg: BG,
        // `TabLineFill`
        panel: rgb(0x1c1b19),
        // `Pmenu`
        panel2: rgb(0x262522),
        hover: GRAY3,
        // `PmenuSel`
        sel: GRAY4,
        // `FloatBorder`
        border: GRAY3,
        edge: GRAY4,
        // `gray6`
        edge_hover: rgb(0x504d47),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        text2: COLOR_WHITE,
        muted: mix(COLOR_WHITE, 0.50, BRIGHT_BLACK),
        faint: BRIGHT_BLACK,
    },
    accents: AccentSet {
        accent: rgb(0x68a8e4),
        red: rgb(0xef2f27),
        green: rgb(0x519f50),
        yellow: rgb(0xfbb829),
        orange: rgb(0xff8700),
        // Bright magenta: magenta is close to the red.
        purple: rgb(0xff5c8f),
        cyan: rgb(0x0aaeb3),
        ask: rgb(0x68a8e4),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xef2f27),
        import: rgb(0xf75341),
        return_: rgb(0xef2f27),
        declaration: rgb(0xef2f27),
        function_keyword: rgb(0xef2f27),
        operator: COLOR_WHITE,
        punctuation: BRIGHT_BLACK,
        tag_punctuation: rgb(0x917e6b),
        string: rgb(0x98bc37),
        escape: rgb(0xfbb829),
        regexp: rgb(0xfbb829),
        number: rgb(0xff5c8f),
        boolean: rgb(0xff5c8f),
        constant: rgb(0xff5c8f),
        ty: rgb(0x68a8e4),
        builtin_type: rgb(0x68a8e4),
        function: rgb(0xfbb829),
        builtin_function: rgb(0xfbb829),
        macro_: rgb(0xfed06e),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xef2f27),
        parameter: FG,
        property: rgb(0x68a8e4),
        key: rgb(0x68a8e4),
        tag: rgb(0x2c78bf),
        attribute: rgb(0xfbb829),
        annotation: rgb(0xff8700),
        comment: BRIGHT_BLACK,
        // The first level in Markdown
        heading: rgb(0x68a8e4),
        list_marker: rgb(0xef2f27),
        inserted: rgb(0x519f50),
        deleted: rgb(0xef2f27),
        changed: rgb(0xfbb829),
        diff_range: rgb(0x2c78bf),
        // `DiagnosticError`
        invalid: rgb(0xf75341),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0xfbb829),
        // `Visual`
        selection: GRAY3,
        // Colour 0 is the background upstream, so nothing in it would show:
        // this is `gray4`.
        ansi: ansi([
            0x3b3935, 0xef2f27, 0x519f50, 0xfbb829, 0x2c78bf, 0xe02c6d, 0x0aaeb3, 0xc5b088,
            0x917e6b, 0xf75341, 0x98bc37, 0xfed06e, 0x68a8e4, 0xff5c8f, 0x2be4d0, 0xfce8c3,
        ]),
    },
};

/// Srcery (dark).
pub static SRCERY: ColorScheme = build_preset(ThemeId::Srcery, &PALETTE);
