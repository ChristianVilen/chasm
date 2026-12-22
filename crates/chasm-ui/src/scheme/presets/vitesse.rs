//! Vitesse (`antfu/vscode-theme-vitesse`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DARK_BG: Rgba = rgb(0x121212);
const DARK_FG: Rgba = rgb(0xcecabe);

const DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x0e0e0e),
        bg: DARK_BG,
        // `editor.lineHighlightBackground`
        panel: rgb(0x181818),
        panel2: mix(DARK_FG, 0.05, DARK_BG),
        // `editor.selectionHighlightBackground`, on `panel`
        hover: rgb(0x252525),
        // `editor.selectionBackground`, on `panel`
        sel: rgb(0x2c2c2c),
        border: mix(DARK_FG, 0.08, DARK_BG),
        edge: mix(DARK_FG, 0.13, DARK_BG),
        edge_hover: mix(DARK_FG, 0.23, DARK_BG),
    },
    text: TextRamp {
        text: DARK_FG,
        strong: mix(DARK_FG, 0.80, WHITE),
        // `sideBar.foreground`
        text2: rgb(0xbfbaaa),
        // `descriptionForeground`
        muted: rgb(0x858480),
        faint: rgb(0x687668),
    },
    accents: AccentSet {
        accent: rgb(0x4d9375),
        red: rgb(0xcb7676),
        green: rgb(0x4d9375),
        yellow: rgb(0xe6cc77),
        orange: rgb(0xd4976c),
        // `meta.diff.range`: the terminal's magenta, #d9739f, is too near the red.
        purple: rgb(0xb392f0),
        cyan: rgb(0x5eaab5),
        // `invalid` and `markup.deleted`
        ask: rgb(0xfdaeb7),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x4d9375),
        import: rgb(0x4d9375),
        return_: rgb(0x4d9375),
        declaration: rgb(0xcb7676),
        function_keyword: rgb(0xcb7676),
        operator: rgb(0x666666),
        punctuation: rgb(0x666666),
        tag_punctuation: rgb(0x666666),
        string: rgb(0xc98a7d),
        escape: rgb(0xc99076),
        regexp: rgb(0xc4704f),
        number: rgb(0x4c9a91),
        boolean: rgb(0x4d9375),
        constant: rgb(0xc99076),
        ty: rgb(0x5da994),
        builtin_type: rgb(0x5da994),
        function: rgb(0x80a665),
        builtin_function: rgb(0xb8a965),
        macro_: rgb(0x80a665),
        identifier: rgb(0xbd976a),
        variable: rgb(0xbd976a),
        builtin_variable: rgb(0xc99076),
        parameter: rgb(0xbd976a),
        // As upstream's `semanticTokenColors` and `meta.object-literal.key` have it.
        property: rgb(0xb8a965),
        key: rgb(0xb8a965),
        tag: rgb(0x4d9375),
        attribute: rgb(0xbd976a),
        annotation: rgb(0x80a665),
        comment: rgb(0x687668),
        heading: rgb(0x4d9375),
        list_marker: rgb(0xd4976c),
        inserted: rgb(0x85e89d),
        deleted: rgb(0xfdaeb7),
        changed: rgb(0xffab70),
        diff_range: rgb(0xb392f0),
        invalid: rgb(0xfdaeb7),
    },
    terminal: TerminalSpec {
        background: DARK_BG,
        foreground: DARK_FG,
        cursor: DARK_FG,
        selection: rgb(0x272727),
        ansi: ansi([
            0x393a34, 0xcb7676, 0x4d9375, 0xe6cc77, 0x6394bf, 0xd9739f, 0x5eaab5, 0xdbd7ca,
            0x777777, 0xcb7676, 0x4d9375, 0xe6cc77, 0x6394bf, 0xd9739f, 0x5eaab5, 0xffffff,
        ]),
    },
};

const LIGHT_BG: Rgba = rgb(0xffffff);
const LIGHT_FG: Rgba = rgb(0x393a34);

const LIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0xfcfcfc),
        bg: LIGHT_BG,
        // `editor.lineHighlightBackground`
        panel: rgb(0xf7f7f7),
        panel2: mix(LIGHT_FG, 0.055, LIGHT_BG),
        hover: mix(LIGHT_FG, 0.10, LIGHT_BG),
        sel: mix(LIGHT_FG, 0.14, LIGHT_BG),
        border: mix(LIGHT_FG, 0.11, LIGHT_BG),
        edge: mix(LIGHT_FG, 0.18, LIGHT_BG),
        edge_hover: mix(LIGHT_FG, 0.30, LIGHT_BG),
    },
    text: TextRamp {
        text: LIGHT_FG,
        strong: mix(LIGHT_FG, 0.80, BLACK),
        // `sideBar.foreground`
        text2: rgb(0x4e4f47),
        muted: mix(LIGHT_FG, 0.80, LIGHT_BG),
        faint: rgb(0xa0ada0),
    },
    accents: AccentSet {
        accent: rgb(0x1c6b48),
        red: rgb(0xab5959),
        green: rgb(0x1e754f),
        yellow: rgb(0xbda437),
        // `markup.changed`: the list markers' orange, #a65e2b, is too near the red.
        orange: rgb(0xe36209),
        // `meta.diff.range`: the terminal's magenta, #a13865, is too near the red.
        purple: rgb(0x6f42c1),
        cyan: rgb(0x2993a3),
        // `terminal.ansiBlue`
        ask: rgb(0x296aa3),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x1e754f),
        import: rgb(0x1e754f),
        return_: rgb(0x1e754f),
        declaration: rgb(0xab5959),
        function_keyword: rgb(0xab5959),
        operator: rgb(0x999999),
        punctuation: rgb(0x999999),
        tag_punctuation: rgb(0x999999),
        string: rgb(0xb56959),
        escape: rgb(0xa65e2b),
        regexp: rgb(0xab5e3f),
        number: rgb(0x2f798a),
        boolean: rgb(0x1e754f),
        constant: rgb(0xa65e2b),
        ty: rgb(0x2e8f82),
        builtin_type: rgb(0x2e8f82),
        function: rgb(0x59873a),
        builtin_function: rgb(0x998418),
        macro_: rgb(0x59873a),
        identifier: rgb(0xb07d48),
        variable: rgb(0xb07d48),
        builtin_variable: rgb(0xa65e2b),
        parameter: rgb(0xb07d48),
        // As upstream's `semanticTokenColors` and `meta.object-literal.key` have it.
        property: rgb(0x998418),
        key: rgb(0x998418),
        tag: rgb(0x1e754f),
        attribute: rgb(0xb07d48),
        annotation: rgb(0x59873a),
        comment: rgb(0xa0ada0),
        heading: rgb(0x1c6b48),
        list_marker: rgb(0xa65e2b),
        inserted: rgb(0x22863a),
        deleted: rgb(0xb31d28),
        changed: rgb(0xe36209),
        diff_range: rgb(0x6f42c1),
        invalid: rgb(0xb31d28),
    },
    terminal: TerminalSpec {
        background: LIGHT_BG,
        foreground: LIGHT_FG,
        cursor: LIGHT_FG,
        selection: rgb(0xeaeaea),
        ansi: ansi([
            0x121212, 0xab5959, 0x1e754f, 0xbda437, 0x296aa3, 0xa13865, 0x2993a3, 0xdbd7ca,
            0xaaaaaa, 0xab5959, 0x1e754f, 0xbda437, 0x296aa3, 0xa13865, 0x2993a3, 0xdddddd,
        ]),
    },
};

/// Vitesse Dark (dark).
pub static VITESSE_DARK: ColorScheme = build_preset(ThemeId::VitesseDark, &DARK_PALETTE);

/// Vitesse Light (light).
pub static VITESSE_LIGHT: ColorScheme = build_preset(ThemeId::VitesseLight, &LIGHT_PALETTE);
