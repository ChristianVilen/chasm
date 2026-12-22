//! Shades of Purple (`ahmadawais/shades-of-purple-vscode`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x2d2b55);
const FG: Rgba = rgb(0xffffff);
const DEEP: Rgba = rgb(0x1e1e3f);
/// Punctuation in comments and Markdown.
const DIM: Rgba = rgb(0x494685);
/// `foreground`, that of all but the editor.
const LAVENDER: Rgba = rgb(0xa599e9);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `terminal.background`
        well: DEEP,
        bg: BG,
        // `sideBar.background`
        panel: rgb(0x222244),
        // Upstream marks rows with the colour of the editor, which says nothing
        // beside it.
        panel2: mix(DIM, 0.35, BG),
        hover: mix(DIM, 0.65, BG),
        sel: DIM,
        border: mix(DIM, 0.50, BG),
        edge: DIM,
        edge_hover: mix(LAVENDER, 0.50, DIM),
    },
    text: TextRamp {
        text: FG,
        strong: WHITE,
        text2: mix(LAVENDER, 0.50, FG),
        muted: LAVENDER,
        faint: mix(LAVENDER, 0.80, BG),
    },
    accents: AccentSet {
        accent: rgb(0xfad000),
        // `markup.deleted`: `errorForeground` turns pink once readable.
        red: rgb(0xf16e6b),
        green: rgb(0x3ad900),
        yellow: rgb(0xfad000),
        orange: rgb(0xff9d00),
        purple: rgb(0xb362ff),
        cyan: rgb(0x80fcff),
        ask: rgb(0xfb94ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xff9d00),
        import: rgb(0xff9d00),
        return_: rgb(0xff9d00),
        declaration: rgb(0xff9d00),
        function_keyword: rgb(0xff9d00),
        operator: rgb(0xff9d00),
        punctuation: rgb(0xe1efff),
        tag_punctuation: rgb(0x9effff),
        string: rgb(0xa5ff90),
        escape: rgb(0xff628c),
        // As in JavaScript.
        regexp: rgb(0xfb94ff),
        number: rgb(0xff628c),
        boolean: rgb(0xff628c),
        constant: rgb(0xff628c),
        ty: rgb(0x80ffbb),
        builtin_type: rgb(0x80ffbb),
        function: rgb(0xfad000),
        builtin_function: rgb(0xfad000),
        macro_: rgb(0xfad000),
        identifier: rgb(0x9effff),
        variable: rgb(0x9effff),
        builtin_variable: rgb(0xfb94ff),
        parameter: rgb(0x9effff),
        property: rgb(0xfad000),
        key: rgb(0xfad000),
        tag: rgb(0x9effff),
        attribute: rgb(0xfad000),
        annotation: rgb(0xfad000),
        comment: rgb(0xb362ff),
        heading: rgb(0xfad000),
        list_marker: rgb(0xfad000),
        inserted: rgb(0x8efa00),
        deleted: rgb(0xf16e6b),
        changed: rgb(0xfad000),
        diff_range: rgb(0x9effff),
        invalid: rgb(0xec3a37),
    },
    terminal: TerminalSpec {
        background: DEEP,
        foreground: FG,
        cursor: rgb(0xfad000),
        // `editor.selectionBackground`
        selection: rgb(0x6d42a5),
        ansi: ansi([
            0x000000, 0xec3a37, 0x3ad900, 0xfad000, 0x7857fe, 0xff2c70, 0x80fcff, 0xffffff,
            0x5c5c61, 0xec3a37, 0x3ad900, 0xfad000, 0x6943ff, 0xfb94ff, 0x80fcff, 0xffffff,
        ]),
    },
};

/// Shades of Purple (dark).
pub static SHADES_OF_PURPLE: ColorScheme = build_preset(ThemeId::ShadesOfPurple, &PALETTE);
