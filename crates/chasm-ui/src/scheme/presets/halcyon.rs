//! Halcyon (`bchiang7/halcyon-vscode`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x1d2433);
const FG: Rgba = rgb(0xa2aabc);
/// `foreground`, that of all but the editor.
const UI_FG: Rgba = rgb(0x96a6cc);
/// `list.activeSelectionBackground`
const ROW: Rgba = rgb(0x2f3b54);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Darker still than `widget.shadow`, so that code on added
        // lines keeps its colours.
        well: mix(rgb(0x0e1219), 0.70, BLACK),
        bg: BG,
        // `sideBar.background`
        panel: rgb(0x171c28),
        // `list.activeSelectionBackground` at full strength would have the text
        // on it moved well off its colour.
        panel2: mix(ROW, 0.24, BG),
        hover: mix(ROW, 0.48, BG),
        sel: mix(ROW, 0.76, BG),
        // `input.border`
        border: ROW,
        edge: mix(UI_FG, 0.30, BG),
        edge_hover: mix(UI_FG, 0.45, BG),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        text2: mix(UI_FG, 0.94, BG),
        muted: mix(UI_FG, 0.84, BG),
        faint: rgb(0x66728f),
    },
    accents: AccentSet {
        accent: rgb(0xffcc66),
        red: rgb(0xef6b73),
        green: rgb(0xbae67e),
        // `editorWarning.foreground`
        yellow: rgb(0xffd580),
        orange: rgb(0xffae57),
        purple: rgb(0xc3a6ff),
        cyan: rgb(0x5ccfe6),
        // `list.activeSelectionForeground`
        ask: rgb(0xd7dce2),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xffae57),
        import: rgb(0xffae57),
        return_: rgb(0xffae57),
        declaration: rgb(0xc3a6ff),
        function_keyword: rgb(0xc3a6ff),
        operator: rgb(0xffae57),
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0xbae67e),
        escape: rgb(0x5ccfe6),
        regexp: rgb(0xffae57),
        number: rgb(0xc3a6ff),
        boolean: rgb(0xc3a6ff),
        constant: rgb(0xc3a6ff),
        ty: rgb(0xffd580),
        builtin_type: rgb(0xffd580),
        function: rgb(0xffd580),
        builtin_function: rgb(0xffd580),
        macro_: rgb(0xffd580),
        identifier: rgb(0x5ccfe6),
        variable: rgb(0x5ccfe6),
        builtin_variable: rgb(0x5ccfe6),
        // This and `property` are as the semantic tokens have them.
        parameter: rgb(0x5ccfe6),
        property: rgb(0x5ccfe6),
        key: rgb(0x5ccfe6),
        tag: rgb(0x5ccfe6),
        attribute: rgb(0xffae57),
        annotation: rgb(0xffd580),
        comment: rgb(0x66728f),
        heading: rgb(0xbae67e),
        list_marker: FG,
        inserted: rgb(0xbae67e),
        deleted: rgb(0xef6b73),
        changed: rgb(0xc3a6ff),
        diff_range: FG,
        invalid: rgb(0xef6b73),
    },
    terminal: TerminalSpec {
        background: rgb(0x171c28),
        foreground: FG,
        cursor: rgb(0xffcc66),
        selection: rgb(0x303849),
        ansi: ansi([
            0x2f3b54, 0xef6b73, 0xbae67e, 0xffcc66, 0x5ccfe6, 0xc3a6ff, 0x5ccfe6, 0xa2aabc,
            0x444a5e, 0xef6b73, 0xbae67e, 0xffcc66, 0x5ccfe6, 0xc3a6ff, 0x5ccfe6, 0xa2aabc,
        ]),
    },
};

/// Halcyon (dark).
pub static HALCYON: ColorScheme = build_preset(ThemeId::Halcyon, &PALETTE);
