//! Vesper (`raunofreiberg/vesper`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x101010);
const FG: Rgba = rgb(0xffffff);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x060606),
        bg: BG,
        // `tab.activeBackground`: `sideBar.background` is the editor's.
        panel: rgb(0x161616),
        // `input.background`
        panel2: rgb(0x1c1c1c),
        // `list.hoverBackground`
        hover: rgb(0x282828),
        // `editor.selectionBackground`
        sel: rgb(0x333333),
        // `list.activeSelectionBackground`
        border: rgb(0x232323),
        // `editorHoverWidget.border`
        edge: rgb(0x282828),
        edge_hover: mix(FG, 0.18, BG),
    },
    text: TextRamp {
        text: FG,
        strong: WHITE,
        text2: mix(FG, 0.80, BG),
        // `icon.foreground`
        muted: rgb(0xa0a0a0),
        // `titleBar.activeForeground`
        faint: rgb(0x7e7e7e),
    },
    accents: AccentSet {
        accent: rgb(0xffc799),
        // `editorError.foreground`
        red: rgb(0xff8080),
        // `editorGutter.addedBackground`
        green: rgb(0x99ffe4),
        // `editorWarning.foreground`
        yellow: rgb(0xffc799),
        // `statusBar.debuggingBackground`
        orange: rgb(0xff7300),
        // The theme has no purple or pink: these are the terminal's bright blue
        // and magenta.
        purple: rgb(0xb9aeda),
        // Nor a cyan, even in the terminal: strings' mint and the terminal's blue.
        cyan: mix(rgb(0x99ffe4), 0.45, rgb(0xaca1cf)),
        ask: rgb(0xe29eca),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xa0a0a0),
        import: rgb(0xa0a0a0),
        return_: rgb(0xa0a0a0),
        declaration: rgb(0xa0a0a0),
        function_keyword: rgb(0xa0a0a0),
        operator: rgb(0xa0a0a0),
        // `editorBracketHighlight.foreground1` to `6`
        punctuation: rgb(0xa0a0a0),
        tag_punctuation: rgb(0xa0a0a0),
        string: rgb(0x99ffe4),
        escape: rgb(0xa0a0a0),
        regexp: rgb(0xa0a0a0),
        number: rgb(0xffc799),
        boolean: rgb(0xffc799),
        constant: rgb(0xffc799),
        ty: rgb(0xffc799),
        builtin_type: rgb(0xffc799),
        function: rgb(0xffc799),
        builtin_function: rgb(0xffc799),
        macro_: rgb(0xffc799),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xa0a0a0),
        parameter: FG,
        property: FG,
        key: rgb(0xffc799),
        tag: rgb(0xffc799),
        attribute: rgb(0xffc799),
        annotation: rgb(0xffc799),
        comment: rgb(0x575757),
        heading: rgb(0xffc799),
        list_marker: FG,
        inserted: rgb(0x99ffe4),
        deleted: rgb(0xff8080),
        changed: rgb(0xa0a0a0),
        diff_range: rgb(0xaca1cf),
        invalid: rgb(0xff8080),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: FG,
        selection: rgb(0x333333),
        // From `mbadolato/iTerm2-Color-Schemes`, as upstream has none.
        // Colour 0 is the background upstream, so nothing in it would show.
        ansi: ansi([
            0x282828, 0xf5a191, 0x90b99f, 0xe6b99d, 0xaca1cf, 0xe29eca, 0xea83a5, 0xa0a0a0,
            0x7e7e7e, 0xff8080, 0x99ffe4, 0xffc799, 0xb9aeda, 0xecaad6, 0xf591b2, 0xffffff,
        ]),
    },
};

/// Vesper (dark).
pub static VESPER: ColorScheme = build_preset(ThemeId::Vesper, &PALETTE);
