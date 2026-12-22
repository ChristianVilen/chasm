//! 0x96f (`filipjanevski/0x96f-vscode-theme`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x262427);
const FG: Rgba = rgb(0xfcfcfc);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x161516),
        bg: BG,
        // `sideBar.background`
        panel: rgb(0x1c1b1c),
        // `editorWidget.background`
        panel2: rgb(0x322e32),
        // Halfway to `sel`: `list.activeSelectionBackground`, #353035, can't be
        // told from `panel2`.
        hover: rgb(0x3b373b),
        // `menu.selectionBackground`
        sel: rgb(0x454045),
        // `sideBar.border`
        border: rgb(0x151015),
        edge: mix(FG, 0.11, BG),
        edge_hover: mix(FG, 0.20, BG),
    },
    text: TextRamp {
        text: FG,
        strong: WHITE,
        // `sideBar.foreground`
        text2: rgb(0xbcbcbc),
        // `editorLineNumber.foreground`
        muted: rgb(0xa6a6a5),
        // Comments in code.
        faint: rgb(0x757075),
    },
    accents: AccentSet {
        accent: rgb(0x49cae4),
        red: rgb(0xff7272),
        green: rgb(0xbcdf59),
        yellow: rgb(0xffca58),
        orange: rgb(0xfc9d6f),
        purple: rgb(0xa093e2),
        cyan: rgb(0xaee8f4),
        // `editorInfo.foreground`
        ask: rgb(0x49cae4),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xff8787),
        import: rgb(0xff8787),
        return_: rgb(0xff8787),
        declaration: rgb(0xff8787),
        function_keyword: rgb(0xff8787),
        operator: rgb(0xaee8f4),
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0xffd271),
        escape: rgb(0xffd271),
        regexp: rgb(0xffd271),
        number: rgb(0xaea3e6),
        boolean: rgb(0xaee8f4),
        constant: rgb(0xfc9d6f),
        ty: rgb(0xaee8f4),
        builtin_type: rgb(0xaee8f4),
        function: rgb(0xc6e472),
        builtin_function: rgb(0xc6e472),
        macro_: rgb(0xc6e472),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xaee8f4),
        parameter: FG,
        property: rgb(0xc6e472),
        key: rgb(0xc6e472),
        tag: rgb(0x64d2e8),
        attribute: rgb(0xfc9d6f),
        annotation: rgb(0xc6e472),
        comment: rgb(0x757075),
        heading: rgb(0xffd271),
        list_marker: rgb(0xffd271),
        inserted: rgb(0xc6e472),
        deleted: rgb(0xff7272),
        changed: rgb(0xaea3e6),
        diff_range: rgb(0xfc9d6f),
        invalid: rgb(0xff7272),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0xffbd3e),
        selection: rgb(0x4a444b),
        // Colour 0 is the background upstream, so nothing in it would show.
        ansi: ansi([
            0x3e3c3e, 0xff7272, 0xbcdf59, 0xffca58, 0x49cae4, 0xa093e2, 0xaee8f4, 0xfcfcfc,
            0x545452, 0xff8787, 0xc6e472, 0xffd271, 0x64d2e8, 0xaea3e6, 0xbaebf6, 0xffffff,
        ]),
    },
};

/// 0x96f (dark).
pub static HEX_96F: ColorScheme = build_preset(ThemeId::Hex96f, &PALETTE);
