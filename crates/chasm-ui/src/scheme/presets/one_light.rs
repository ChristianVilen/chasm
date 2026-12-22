//! One Light (`atom/atom`, MIT), with the assignments of `akamud/vscode-theme-
//! onelight` (MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0xfafafa);
const FG: Rgba = rgb(0x383a42);
/// `sideBar.background`
const SIDE_BAR: Rgba = rgb(0xeaeaeb);
/// `list.activeSelectionBackground`, `editorGroup.border`
const SELECTED: Rgba = rgb(0xdbdbdc);
/// Atom's `@mono-2`
const MONO_2: Rgba = rgb(0x696c77);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `input.background`
        well: WHITE,
        bg: BG,
        panel: SIDE_BAR,
        // Atom's `@overlay-background-color`
        panel2: rgb(0xf2f2f2),
        hover: mix(SELECTED, 0.60, SIDE_BAR),
        // A shade below `SELECTED`, to stand clear of `hover`.
        sel: mix(FG, 0.17, BG),
        border: SELECTED,
        edge: mix(FG, 0.21, BG),
        edge_hover: mix(FG, 0.33, BG),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, BLACK),
        text2: mix(FG, 0.50, MONO_2),
        muted: MONO_2,
        faint: rgb(0xa0a1a7),
    },
    accents: AccentSet {
        accent: rgb(0x4078f2),
        red: rgb(0xe45649),
        green: rgb(0x50a14f),
        yellow: rgb(0xc18401),
        // Halfway from red to yellow: Atom's own oranges are its yellow and a
        // brown.
        orange: mix(rgb(0xe45649), 0.50, rgb(0xc18401)),
        purple: rgb(0xa626a4),
        cyan: rgb(0x0184bc),
        ask: rgb(0x4078f2),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xa626a4),
        import: rgb(0xa626a4),
        return_: rgb(0xa626a4),
        declaration: rgb(0xa626a4),
        function_keyword: rgb(0xa626a4),
        operator: rgb(0x0184bc),
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0x50a14f),
        escape: rgb(0x0184bc),
        regexp: rgb(0x0184bc),
        number: rgb(0x986801),
        boolean: rgb(0x986801),
        constant: rgb(0x986801),
        ty: rgb(0xc18401),
        builtin_type: rgb(0x0184bc),
        function: rgb(0x4078f2),
        builtin_function: rgb(0x0184bc),
        macro_: rgb(0x4078f2),
        identifier: FG,
        variable: rgb(0xe45649),
        builtin_variable: rgb(0xe45649),
        parameter: FG,
        property: rgb(0xe45649),
        key: rgb(0xe45649),
        tag: rgb(0xe45649),
        attribute: rgb(0x986801),
        annotation: rgb(0x4078f2),
        comment: rgb(0xa0a1a7),
        heading: rgb(0xe45649),
        list_marker: rgb(0xe45649),
        inserted: rgb(0x50a14f),
        deleted: rgb(0xe45649),
        changed: rgb(0xa626a4),
        diff_range: rgb(0x0184bc),
        invalid: rgb(0xe45649),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0x526fff),
        selection: rgb(0xe5e5e6),
        // From Atom's palette: it has no terminal table.
        ansi: ansi([
            0x383a42, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0x696c77,
            0xa0a1a7, 0xe45649, 0x50a14f, 0xc18401, 0x4078f2, 0xa626a4, 0x0184bc, 0xa0a1a7,
        ]),
    },
};

/// One Light (light).
pub static ONE_LIGHT: ColorScheme = build_preset(ThemeId::OneLight, &PALETTE);
