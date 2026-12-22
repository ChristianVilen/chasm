//! Cobalt2 (`wesbos/cobalt2-vscode`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x193549);
const FG: Rgba = rgb(0xffffff);
/// `editor.lineHighlightBackground`
const LINE: Rgba = rgb(0x1f4662);
const PANEL: Rgba = rgb(0x122738);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Darker still than `panel.background`, so that code on added
        // lines keeps its colours.
        well: mix(PANEL, 0.70, BLACK),
        bg: BG,
        // `sideBar.background`
        panel: rgb(0x15232d),
        panel2: mix(LINE, 0.45, BG),
        hover: LINE,
        // Upstream selects text with this blue, too loud for a whole row.
        sel: mix(rgb(0x0050a4), 0.45, LINE),
        border: LINE,
        // `scrollbarSlider.activeBackground`
        edge: rgb(0x355166),
        // `scrollbarSlider.hoverBackground`
        edge_hover: rgb(0x437da3),
    },
    text: TextRamp {
        text: FG,
        strong: WHITE,
        text2: mix(rgb(0xe1efff), 0.85, BG),
        // `foreground`, that of all but the editor.
        muted: rgb(0xaaaaaa),
        // `gitDecoration.ignoredResourceForeground`
        faint: rgb(0x808080),
    },
    accents: AccentSet {
        accent: rgb(0xffc600),
        red: rgb(0xff628c),
        green: rgb(0x3ad900),
        yellow: rgb(0xffc600),
        orange: rgb(0xff7200),
        purple: rgb(0xfb94ff),
        cyan: rgb(0x80fcff),
        ask: rgb(0x0088ff),
    },
    syntax: SyntaxScheme {
        // Yellow in TypeScript, orange in the other languages.
        keyword: rgb(0xff9d00),
        import: rgb(0xff9d00),
        return_: rgb(0xff9d00),
        // That of `const` and `let`.
        declaration: rgb(0xffc600),
        function_keyword: rgb(0xfb94ff),
        operator: rgb(0xff9d00),
        punctuation: rgb(0xe1efff),
        tag_punctuation: rgb(0xe1efff),
        string: rgb(0xa5ff90),
        escape: rgb(0xff628c),
        regexp: rgb(0xa5ff90),
        number: rgb(0xff628c),
        boolean: rgb(0xff628c),
        constant: rgb(0xff628c),
        ty: rgb(0x80ffbb),
        builtin_type: rgb(0x80ffbb),
        function: rgb(0xffc600),
        builtin_function: rgb(0xff9d00),
        macro_: rgb(0xffc600),
        identifier: FG,
        variable: rgb(0xe1efff),
        builtin_variable: rgb(0xfb94ff),
        parameter: rgb(0xe1efff),
        // As the semantic tokens have it.
        property: rgb(0x9effff),
        key: rgb(0xffc600),
        tag: rgb(0x9effff),
        attribute: rgb(0xffc600),
        annotation: rgb(0xffc600),
        comment: rgb(0x0088ff),
        heading: rgb(0xffc600),
        list_marker: rgb(0xffc600),
        inserted: rgb(0xa5ff90),
        deleted: rgb(0xff628c),
        changed: rgb(0xffc600),
        diff_range: rgb(0x9effff),
        invalid: rgb(0xf44542),
    },
    terminal: TerminalSpec {
        background: PANEL,
        foreground: FG,
        cursor: rgb(0xffc600),
        selection: rgb(0x0050a4),
        ansi: ansi([
            0x000000, 0xff628c, 0x3ad900, 0xffc600, 0x0088ff, 0xfb94ff, 0x80fcff, 0xffffff,
            0x0050a4, 0xff628c, 0x3ad900, 0xffc600, 0x0088ff, 0xfb94ff, 0x80fcff, 0xffffff,
        ]),
    },
};

/// Cobalt2 (dark).
pub static COBALT2: ColorScheme = build_preset(ThemeId::Cobalt2, &PALETTE);
