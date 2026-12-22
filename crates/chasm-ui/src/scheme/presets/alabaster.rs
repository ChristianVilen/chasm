//! Alabaster (`tonsky/vscode-theme-alabaster`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0xf7f7f7);
const FG: Rgba = rgb(0x000000);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: WHITE,
        bg: BG,
        // `sideBar.background`
        panel: rgb(0xf0f0f0),
        panel2: mix(FG, 0.035, BG),
        // `list.inactiveSelectionBackground`
        hover: rgb(0xe6e6e6),
        // `list.activeSelectionBackground`
        sel: rgb(0xdddddd),
        border: mix(FG, 0.09, BG),
        edge: mix(FG, 0.14, BG),
        edge_hover: mix(FG, 0.24, BG),
    },
    text: TextRamp {
        text: FG,
        strong: BLACK,
        text2: mix(FG, 0.87, BG),
        // `statusBar.foreground`
        muted: rgb(0x474747),
        faint: rgb(0x777777),
    },
    accents: AccentSet {
        accent: rgb(0x325cc0),
        red: rgb(0xaa3731),
        green: rgb(0x448c27),
        // `editor.findMatchHighlightBackground`: the terminal's yellow, #cb9000, is near
        // the orange once dark enough to read.
        yellow: rgb(0xffd863),
        // `markup.changed` in the same author's Sublime Text scheme
        orange: rgb(0xec8013),
        purple: rgb(0x7a3e9d),
        cyan: rgb(0x0083b2),
        // `terminal.ansiBrightMagenta`
        ask: rgb(0xe64ce6),
    },
    syntax: SyntaxScheme {
        keyword: FG,
        import: FG,
        return_: FG,
        declaration: FG,
        function_keyword: FG,
        operator: FG,
        punctuation: rgb(0x777777),
        tag_punctuation: rgb(0x777777),
        string: rgb(0x448c27),
        escape: rgb(0x777777),
        regexp: rgb(0x448c27),
        number: rgb(0x7a3e9d),
        boolean: rgb(0x7a3e9d),
        constant: rgb(0x7a3e9d),
        ty: rgb(0x325cc0),
        builtin_type: FG,
        function: rgb(0x325cc0),
        builtin_function: FG,
        macro_: FG,
        identifier: FG,
        variable: FG,
        builtin_variable: FG,
        parameter: FG,
        property: FG,
        // Keys in JSON are strings, which upstream colours alike.
        key: rgb(0x448c27),
        tag: rgb(0x325cc0),
        attribute: FG,
        annotation: FG,
        comment: rgb(0xaa3731),
        heading: rgb(0x325cc0),
        list_marker: rgb(0x777777),
        inserted: rgb(0x448c27),
        deleted: rgb(0xaa3731),
        changed: rgb(0xcb9000),
        diff_range: rgb(0x0083b2),
        invalid: rgb(0x660000),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0x007acc),
        selection: rgb(0xbfdbfe),
        ansi: ansi([
            0x000000, 0xaa3731, 0x448c27, 0xcb9000, 0x325cc0, 0x7a3e9d, 0x0083b2, 0xbbbbbb,
            0x777777, 0xf05050, 0x60cb00, 0xffbc5d, 0x007acc, 0xe64ce6, 0x00aacb, 0xffffff,
        ]),
    },
};

/// Alabaster (light).
pub static ALABASTER: ColorScheme = build_preset(ThemeId::Alabaster, &PALETTE);
