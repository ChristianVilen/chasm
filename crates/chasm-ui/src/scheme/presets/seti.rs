//! Seti (`jesseweed/seti-ui` and `jesseweed/seti-syntax`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, ansi, build_preset};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x0e1112);
const FG: Rgba = rgb(0xbabebd);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `@black-dark`
        well: rgb(0x090b0d),
        bg: BG,
        // `@tree-view-background-color`
        panel: rgb(0x15191b),
        // `@grey-dark`, which rows in menus are on.
        panel2: rgb(0x1f2326),
        // `@tree-view-highlight`
        hover: rgb(0x242c2f),
        // `@steel-highlight`
        sel: rgb(0x293c44),
        // `@base-border-color` is all but black, and wouldn't show on `BG`.
        border: mix(FG, 0.11, BG),
        edge: mix(FG, 0.19, BG),
        edge_hover: mix(FG, 0.30, BG),
    },
    text: TextRamp {
        text: FG,
        // `@white`, the interface's text.
        strong: rgb(0xd4d7d6),
        // `@text-color-subtle`
        text2: rgb(0xaaaaaa),
        muted: mix(FG, 0.70, BG),
        // `@grey`
        faint: rgb(0x4d5a5e),
    },
    accents: AccentSet {
        accent: rgb(0x519aba),
        red: rgb(0xcc3e44),
        green: rgb(0x8dc149),
        yellow: rgb(0xcbcb41),
        orange: rgb(0xe37933),
        purple: rgb(0xa074c4),
        // `@quotes`: upstream has no cyan.
        cyan: rgb(0x9ac4d7),
        ask: rgb(0x519aba),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x8dc149),
        import: rgb(0x8dc149),
        return_: rgb(0x8dc149),
        declaration: rgb(0xd4d7d6),
        function_keyword: rgb(0xd4d7d6),
        operator: rgb(0xcc3e44),
        punctuation: rgb(0x4d5a5e),
        tag_punctuation: FG,
        string: rgb(0x9ac4d7),
        escape: rgb(0xa074c4),
        regexp: rgb(0x519aba),
        number: rgb(0xa074c4),
        boolean: rgb(0xa074c4),
        constant: rgb(0xa074c4),
        ty: rgb(0xa074c4),
        builtin_type: rgb(0xa074c4),
        function: rgb(0xcbcb41),
        builtin_function: rgb(0xcbcb41),
        macro_: rgb(0xcbcb41),
        identifier: rgb(0x519aba),
        variable: rgb(0xcc3e44),
        builtin_variable: rgb(0x7494a3),
        parameter: rgb(0xcbcb41),
        property: rgb(0xcc3e44),
        key: rgb(0x519aba),
        tag: rgb(0x519aba),
        attribute: rgb(0x8dc149),
        annotation: rgb(0xcbcb41),
        comment: rgb(0x4d5a5e),
        heading: rgb(0xe37933),
        list_marker: rgb(0xa2852f),
        inserted: rgb(0x8dc149),
        deleted: rgb(0xcc3e44),
        changed: rgb(0xcbcb41),
        diff_range: rgb(0x519aba),
        invalid: rgb(0xcc3e44),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: rgb(0xcacecd),
        cursor: FG,
        selection: rgb(0x1d5b91),
        // From `mbadolato/iTerm2-Color-Schemes`, as upstream has none.
        ansi: ansi([
            0x323232, 0xc22832, 0x8ec43d, 0xe0c64f, 0x43a5d5, 0x8b57b5, 0x8ec43d, 0xeeeeee,
            0x3f3f3f, 0xc22832, 0x8ec43d, 0xe0c64f, 0x43a5d5, 0x8b57b5, 0x8ec43d, 0xffffff,
        ]),
    },
};

/// Seti (dark).
pub static SETI: ColorScheme = build_preset(ThemeId::Seti, &PALETTE);
