//! Noctis (`liviuschera/noctis`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x052529);
const DARK_FG: Rgba = rgb(0xb2cacd);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `panel.background`
        well: rgb(0x03191b),
        bg: DARK_BG,
        // `sideBar.background`
        panel: rgb(0x041d20),
        // `editorGroupHeader.tabsBackground`: from `editorWidget.background`, a step
        // lighter, rows would have to be so light that text on them is hard to read.
        panel2: rgb(0x062e32),
        // `editorWidget.background`
        hover: rgb(0x073940),
        // `editor.selectionBackground`
        sel: rgb(0x0a464d),
        border: mix(DARK_FG, 0.09, DARK_BG),
        edge: mix(DARK_FG, 0.15, DARK_BG),
        edge_hover: mix(DARK_FG, 0.27, DARK_BG),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.80, WHITE),
        // `sideBar.foreground`
        text2: rgb(0xa5b5b5),
        // `descriptionForeground`
        muted: rgb(0x929ea0),
        faint: rgb(0x5b858b),
    },
    accents: AccentSet {
        // `textLink.foreground` and `badge.background`
        accent: rgb(0x40d4e7),
        red: rgb(0xe66533),
        green: rgb(0x49e9a6),
        yellow: rgb(0xe4b781),
        orange: rgb(0xe69533),
        // `constant.numeric`: the magenta, #df769b, is a pink.
        purple: rgb(0x7060eb),
        cyan: rgb(0x49d6e9),
        ask: rgb(0x49ace9),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xdf769b),
        import: rgb(0xdf769b),
        return_: rgb(0xdf769b),
        declaration: rgb(0xe66533),
        function_keyword: rgb(0xe66533),
        operator: rgb(0xdf769b),
        punctuation: DARK_FG,
        tag_punctuation: rgb(0x5b858b),
        string: rgb(0x49e9a6),
        escape: rgb(0x49ace9),
        regexp: rgb(0x49e9a6),
        number: rgb(0x7060eb),
        boolean: rgb(0x7060eb),
        constant: rgb(0xd5971a),
        ty: rgb(0xd67e5c),
        builtin_type: rgb(0xd67e5c),
        function: rgb(0x16a3b6),
        builtin_function: rgb(0x49d6e9),
        macro_: rgb(0x16a3b6),
        identifier: rgb(0xe4b781),
        variable: rgb(0xe4b781),
        builtin_variable: rgb(0xe66533),
        parameter: rgb(0xe4b781),
        property: rgb(0xe4b781),
        key: rgb(0xe4b781),
        tag: rgb(0xe66533),
        attribute: rgb(0xd5971a),
        annotation: rgb(0x16a3b6),
        comment: rgb(0x5b858b),
        heading: rgb(0xdf769b),
        list_marker: rgb(0xd67e5c),
        inserted: rgb(0x49e9a6),
        deleted: rgb(0xe66533),
        changed: rgb(0xe4b781),
        diff_range: rgb(0x49d6e9),
        invalid: rgb(0xe3541c),
    },
    terminal: TerminalSpec {
        background: rgb(0x03191b),
        foreground: DARK_FG,
        cursor: DARK_FG,
        selection: rgb(0x0a464d),
        ansi: ansi([
            0x324a4d, 0xe66533, 0x49e9a6, 0xe4b781, 0x49ace9, 0xdf769b, 0x49d6e9, 0xb2cacd,
            0x47686c, 0xe97749, 0x60ebb1, 0xe69533, 0x60b6eb, 0xe798b3, 0x60dbeb, 0xc1d4d7,
        ]),
    },
};

const LUX_BG: Rgba = rgb(0xfef8ec);
const LUX_FG: Rgba = rgb(0x005661);

const LUX_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(LUX_BG, 0.40, WHITE),
        bg: LUX_BG,
        // `sideBar.background`
        panel: rgb(0xf9f1e1),
        // `editorWidget.background`
        panel2: rgb(0xf2edde),
        // `list.hoverBackground`
        hover: rgb(0xd2f3f9),
        // `list.activeSelectionBackground`
        sel: rgb(0xb6e1e7),
        border: mix(LUX_FG, 0.10, LUX_BG),
        edge: mix(LUX_FG, 0.16, LUX_BG),
        edge_hover: mix(LUX_FG, 0.29, LUX_BG),
    },
    text: TextRamp {
        text: LUX_FG,
        strong: mix(LUX_FG, 0.80, BLACK),
        text2: mix(LUX_FG, 0.87, LUX_BG),
        // `sideBar.foreground`, darkened to stand apart from `faint`.
        muted: mix(rgb(0x888477), 0.75, BLACK),
        faint: rgb(0x8ca6a6),
    },
    accents: AccentSet {
        // `badge.background`
        accent: rgb(0x0099ad),
        red: rgb(0xe34e1c),
        green: rgb(0x00b368),
        // `constant`: the terminal's yellow, #f49725, is an orange.
        yellow: rgb(0xa88c00),
        orange: rgb(0xf49725),
        // `constant.numeric`: the magenta, #ff5792, is a pink.
        purple: rgb(0x5842ff),
        cyan: rgb(0x00bdd6),
        ask: rgb(0x0094f0),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xff5792),
        import: rgb(0xff5792),
        return_: rgb(0xff5792),
        declaration: rgb(0xe64100),
        function_keyword: rgb(0xe64100),
        operator: rgb(0xff5792),
        punctuation: rgb(0x004d57),
        tag_punctuation: rgb(0x8ca6a6),
        string: rgb(0x00b368),
        escape: rgb(0x0094f0),
        regexp: rgb(0x00b368),
        number: rgb(0x5842ff),
        boolean: rgb(0x5842ff),
        constant: rgb(0xa88c00),
        ty: rgb(0xb3694d),
        builtin_type: rgb(0xb3694d),
        function: rgb(0x0095a8),
        builtin_function: rgb(0x00bdd6),
        macro_: rgb(0x0095a8),
        identifier: rgb(0xfa8900),
        variable: rgb(0xfa8900),
        builtin_variable: rgb(0xe64100),
        parameter: rgb(0xfa8900),
        property: rgb(0xfa8900),
        key: rgb(0xfa8900),
        tag: rgb(0xe64100),
        attribute: rgb(0xa88c00),
        annotation: rgb(0x0095a8),
        comment: rgb(0x8ca6a6),
        heading: rgb(0xff5792),
        list_marker: rgb(0xb3694d),
        inserted: rgb(0x00b368),
        deleted: rgb(0xe64100),
        changed: rgb(0xf49725),
        diff_range: rgb(0x00bdd6),
        invalid: rgb(0xff530f),
    },
    terminal: TerminalSpec {
        background: rgb(0xf6edda),
        foreground: LUX_FG,
        cursor: LUX_FG,
        selection: rgb(0xd8eeec),
        ansi: ansi([
            0x003b42, 0xe34e1c, 0x00b368, 0xf49725, 0x0094f0, 0xff5792, 0x00bdd6, 0x8ca6a6,
            0x004d57, 0xff4000, 0x00d17a, 0xff8c00, 0x0fa3ff, 0xff6b9f, 0x00cbe6, 0xbbc3c4,
        ]),
    },
};

/// Noctis (dark).
pub static NOCTIS: ColorScheme = build_preset(ThemeId::Noctis, &DARK_PALETTE);

/// Noctis Lux (light).
pub static NOCTIS_LUX: ColorScheme = build_preset(ThemeId::NoctisLux, &LUX_PALETTE);
