//! Moonlight II (`atomiks/moonlight-vscode-theme`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x222436);
const FG: Rgba = rgb(0xc8d3f5);
/// `sideBar.background`
const SIDEBAR: Rgba = rgb(0x1e2030);
const RAISED: Rgba = rgb(0x2f334d);
/// `editor.selectionBackground`
const SELECTED: Rgba = rgb(0x40445f);
/// `editorLineNumber.foreground`
const DIM: Rgba = rgb(0x444a73);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `input.background`
        well: rgb(0x191a2a),
        bg: BG,
        panel: SIDEBAR,
        // `dropdown.background`
        panel2: RAISED,
        hover: mix(SELECTED, 0.50, RAISED),
        sel: SELECTED,
        border: mix(DIM, 0.50, BG),
        edge: DIM,
        edge_hover: mix(rgb(0x828bb8), 0.45, DIM),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        // `editorSuggestWidget.foreground`
        text2: rgb(0xa9b8e8),
        // `desaturatedGray`
        muted: rgb(0x979bb6),
        faint: DIM,
    },
    accents: AccentSet {
        accent: rgb(0x7cafff),
        // `editorError.foreground`
        red: rgb(0xff5370),
        green: rgb(0xc3e88d),
        yellow: rgb(0xffc777),
        orange: rgb(0xff966c),
        purple: rgb(0xc4a2ff),
        cyan: rgb(0x78dbff),
        ask: rgb(0xfca7ea),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x78dbff),
        import: rgb(0x78dbff),
        return_: rgb(0x78dbff),
        declaration: rgb(0xc4a2ff),
        function_keyword: rgb(0xc4a2ff),
        operator: rgb(0x78dbff),
        punctuation: rgb(0xa9b8e8),
        tag_punctuation: rgb(0x78dbff),
        string: rgb(0xc3e88d),
        escape: rgb(0x78dbff),
        regexp: rgb(0xb4f9f8),
        number: rgb(0xff966c),
        boolean: rgb(0xff966c),
        constant: rgb(0xff98a4),
        ty: rgb(0xffc777),
        builtin_type: rgb(0xff966c),
        function: rgb(0x7cafff),
        builtin_function: rgb(0x60bdff),
        macro_: rgb(0x7cafff),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xff757f),
        parameter: rgb(0xfca7ea),
        property: rgb(0xa9b8e8),
        key: rgb(0x7cafff),
        tag: rgb(0xff757f),
        attribute: rgb(0xffc777),
        annotation: rgb(0x7cafff),
        comment: rgb(0x7a88cf),
        heading: rgb(0xffc777),
        list_marker: rgb(0x78dbff),
        inserted: rgb(0xc3e88d),
        deleted: rgb(0xff757f),
        changed: rgb(0xc4a2ff),
        diff_range: rgb(0x78dbff),
        invalid: rgb(0xff5370),
    },
    terminal: TerminalSpec {
        // `panel.background`, as upstream gives the terminal none of its own.
        background: SIDEBAR,
        foreground: rgb(0xd5def8),
        cursor: rgb(0x7cafff),
        selection: rgb(0x4b5065),
        ansi: ansi([
            0x000000, 0xff757f, 0xc3e88d, 0xffc777, 0x7cafff, 0xfca7ea, 0x78dbff, 0xc8d3f5,
            0x828bb8, 0xff757f, 0xc3e88d, 0xffc777, 0x7cafff, 0xfca7ea, 0x78dbff, 0xc8d3f5,
        ]),
    },
};

/// Moonlight (dark).
pub static MOONLIGHT: ColorScheme = build_preset(ThemeId::Moonlight, &PALETTE);
