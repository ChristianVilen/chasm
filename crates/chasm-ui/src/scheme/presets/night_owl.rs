//! Night Owl and Light Owl (`sdras/night-owl-vscode-theme`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const NIGHT_OWL_BG: Rgba = rgb(0x011627);
const NIGHT_OWL_FG: Rgba = rgb(0xd6deeb);

const NIGHT_OWL_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x010d17),
        bg: NIGHT_OWL_BG,
        // `tab.inactiveBackground`
        panel: rgb(0x01111d),
        // `input.background`
        panel2: rgb(0x0b253a),
        // `contrastBorder`
        hover: rgb(0x122d42),
        // `editor.selectionBackground`
        sel: rgb(0x1d3b53),
        // `contrastBorder`
        border: rgb(0x122d42),
        edge: rgb(0x1d3b53),
        // `tab.inactiveForeground`, weakened.
        edge_hover: mix(rgb(0x5f7e97), 0.50, NIGHT_OWL_BG),
    },
    text: TextRamp {
        text: NIGHT_OWL_FG,
        strong: mix(NIGHT_OWL_FG, 0.80, WHITE),
        text2: mix(NIGHT_OWL_FG, 0.45, rgb(0x89a4bb)),
        // `sideBar.foreground`
        muted: rgb(0x89a4bb),
        // `tab.inactiveForeground`
        faint: rgb(0x5f7e97),
    },
    accents: AccentSet {
        accent: rgb(0x82aaff),
        red: rgb(0xef5350),
        green: rgb(0x22da6e),
        // Bright yellow: the terminal's plain one is a green.
        yellow: rgb(0xffeb95),
        orange: rgb(0xf78c6c),
        purple: rgb(0xc792ea),
        // Bright cyan: the plain one is close to `green`.
        cyan: rgb(0x7fdbca),
        ask: rgb(0x82aaff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc792ea),
        import: rgb(0xc792ea),
        return_: rgb(0xc792ea),
        declaration: rgb(0xc792ea),
        function_keyword: rgb(0xc792ea),
        operator: rgb(0xc792ea),
        punctuation: NIGHT_OWL_FG,
        tag_punctuation: rgb(0x7fdbca),
        string: rgb(0xecc48d),
        escape: rgb(0xf78c6c),
        regexp: rgb(0x5ca7e4),
        number: rgb(0xf78c6c),
        boolean: rgb(0xff5874),
        constant: rgb(0x82aaff),
        ty: rgb(0xffcb8b),
        builtin_type: rgb(0xc5e478),
        function: rgb(0x82aaff),
        builtin_function: rgb(0xc5e478),
        macro_: rgb(0x82aaff),
        identifier: NIGHT_OWL_FG,
        variable: NIGHT_OWL_FG,
        builtin_variable: rgb(0x7fdbca),
        parameter: rgb(0xd7dbe0),
        property: rgb(0xbaebe2),
        key: rgb(0x7fdbca),
        tag: rgb(0xcaece6),
        attribute: rgb(0xc5e478),
        annotation: rgb(0xc5e478),
        comment: rgb(0x637777),
        heading: rgb(0x82b1ff),
        list_marker: rgb(0xd9f5dd),
        inserted: rgb(0xc5e478),
        // Translucent upstream, too dark to read.
        deleted: rgb(0xef5350),
        changed: rgb(0xa2bffc),
        diff_range: rgb(0x21c7a8),
        invalid: rgb(0xef5350),
    },
    terminal: TerminalSpec {
        background: NIGHT_OWL_BG,
        foreground: NIGHT_OWL_FG,
        cursor: rgb(0x80a4c2),
        selection: rgb(0x093b5e),
        // `terminal.ansi*`, but for colour 0: upstream it is the background, so
        // nothing in it would show.
        ansi: ansi([
            0x1b2e3f, 0xef5350, 0x22da6e, 0xc5e478, 0x82aaff, 0xc792ea, 0x21c7a8, 0xffffff,
            0x575656, 0xef5350, 0x22da6e, 0xffeb95, 0x82aaff, 0xc792ea, 0x7fdbca, 0xffffff,
        ]),
    },
};

const LIGHT_OWL_BG: Rgba = rgb(0xfbfbfb);
const LIGHT_OWL_FG: Rgba = rgb(0x403f53);

const LIGHT_OWL_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: WHITE,
        bg: LIGHT_OWL_BG,
        // `tab.activeBackground`, #f6f6f6, a shade darker to be told from the
        // background.
        panel: rgb(0xf5f5f5),
        // `editorWidget.background`
        panel2: rgb(0xf0f0f0),
        // `list.inactiveSelectionBackground`
        hover: rgb(0xe0e7ea),
        // `list.activeSelectionBackground`
        sel: rgb(0xd3e8f8),
        // `panel.border`
        border: rgb(0xd9d9d9),
        edge: mix(LIGHT_OWL_FG, 0.25, LIGHT_OWL_BG),
        edge_hover: mix(LIGHT_OWL_FG, 0.37, LIGHT_OWL_BG),
    },
    text: TextRamp {
        text: LIGHT_OWL_FG,
        strong: mix(LIGHT_OWL_FG, 0.80, BLACK),
        text2: mix(LIGHT_OWL_FG, 0.87, LIGHT_OWL_BG),
        muted: mix(LIGHT_OWL_FG, 0.75, LIGHT_OWL_BG),
        faint: rgb(0x939dbb),
    },
    accents: AccentSet {
        accent: rgb(0x4876d6),
        red: rgb(0xde3d3b),
        green: rgb(0x08916a),
        yellow: rgb(0xe0af02),
        // Between the red and the yellow: upstream has no orange.
        orange: rgb(0xdf761e),
        // That of keywords: the terminal's magenta is close to `red`.
        purple: rgb(0x994cc3),
        // That of properties: the terminal's cyan is close to `green`.
        cyan: rgb(0x0c969b),
        ask: rgb(0x4876d6),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x994cc3),
        import: rgb(0x994cc3),
        return_: rgb(0x994cc3),
        declaration: rgb(0x994cc3),
        function_keyword: rgb(0x994cc3),
        operator: rgb(0x994cc3),
        punctuation: LIGHT_OWL_FG,
        tag_punctuation: rgb(0x994cc3),
        string: rgb(0xc96765),
        escape: rgb(0xaa0982),
        regexp: rgb(0x5ca7e4),
        number: rgb(0xaa0982),
        boolean: rgb(0xbc5454),
        constant: rgb(0x4876d6),
        ty: rgb(0x111111),
        builtin_type: rgb(0x4876d6),
        function: rgb(0x4876d6),
        builtin_function: rgb(0x4876d6),
        macro_: rgb(0x4876d6),
        identifier: LIGHT_OWL_FG,
        variable: LIGHT_OWL_FG,
        builtin_variable: rgb(0x0c969b),
        parameter: LIGHT_OWL_FG,
        property: rgb(0x0c969b),
        key: rgb(0x0c969b),
        tag: rgb(0x994cc3),
        attribute: rgb(0x4876d6),
        annotation: rgb(0x4876d6),
        comment: rgb(0x939dbb),
        heading: rgb(0x4876d6),
        list_marker: rgb(0x111111),
        inserted: rgb(0x4876d6),
        // Translucent upstream, too pale to read.
        deleted: rgb(0xef5350),
        changed: rgb(0xa2bffc),
        diff_range: rgb(0x2aa298),
        invalid: rgb(0xc96765),
    },
    terminal: TerminalSpec {
        background: rgb(0xf6f6f6),
        foreground: LIGHT_OWL_FG,
        cursor: rgb(0x90a7b2),
        selection: rgb(0xe0e0e0),
        // `terminal.ansi*`
        ansi: ansi([
            0x403f53, 0xde3d3b, 0x08916a, 0xe0af02, 0x288ed7, 0xd6438a, 0x2aa298, 0x93a1a1,
            0x403f53, 0xde3d3b, 0x08916a, 0xdaaa01, 0x288ed7, 0xd6438a, 0x2aa298, 0x93a1a1,
        ]),
    },
};

/// Night Owl (dark).
pub static NIGHT_OWL: ColorScheme = build_preset(ThemeId::NightOwl, &NIGHT_OWL_PALETTE);

/// Light Owl (light).
pub static LIGHT_OWL: ColorScheme = build_preset(ThemeId::LightOwl, &LIGHT_OWL_PALETTE);
