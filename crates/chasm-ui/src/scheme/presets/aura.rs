//! Aura (`daltonmenezes/aura-theme`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x15141b);
const FG: Rgba = rgb(0xedecee);
const RED: Rgba = rgb(0xff6767);
const ORANGE: Rgba = rgb(0xffca85);
/// `sideBar.background`
const SIDEBAR: Rgba = rgb(0x110f18);
/// `list.activeSelectionBackground`
const SELECTED: Rgba = rgb(0x2e2b38);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(SIDEBAR, 0.50, BLACK),
        bg: BG,
        panel: SIDEBAR,
        panel2: mix(SELECTED, 0.50, BG),
        // Upstream hovers rows with the stronger of these two and selects them
        // with the weaker.
        hover: SELECTED,
        sel: rgb(0x3b334b),
        // `titleBar.inactiveBackground`
        border: rgb(0x2d2b38),
        // `input.border`
        edge: rgb(0x3b334b),
        // `activityBar.inactiveForeground`
        edge_hover: rgb(0x525156),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        // `sideBar.foreground`
        text2: rgb(0xcdccce),
        // `statusBar.foreground`
        muted: rgb(0xadacae),
        faint: rgb(0x6d6d6d),
    },
    accents: AccentSet {
        accent: rgb(0xa277ff),
        red: RED,
        green: rgb(0x61ffca),
        yellow: ORANGE,
        // Upstream's one orange is its warning colour, so this leans to its red.
        orange: mix(RED, 0.50, ORANGE),
        purple: rgb(0xa277ff),
        cyan: rgb(0x82e2ff),
        ask: rgb(0xf694ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xa277ff),
        import: rgb(0xa277ff),
        return_: rgb(0xa277ff),
        declaration: rgb(0xa277ff),
        function_keyword: rgb(0xa277ff),
        operator: rgb(0xa277ff),
        // Pink for commas and colons upstream, plain for the rest.
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0x61ffca),
        escape: rgb(0x61ffca),
        regexp: rgb(0x61ffca),
        number: rgb(0x61ffca),
        boolean: rgb(0x61ffca),
        constant: rgb(0x61ffca),
        ty: rgb(0x82e2ff),
        builtin_type: rgb(0xa277ff),
        function: rgb(0xffca85),
        builtin_function: rgb(0xffca85),
        macro_: rgb(0xffca85),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xa277ff),
        parameter: FG,
        property: rgb(0xf694ff),
        key: rgb(0xa277ff),
        tag: rgb(0xa277ff),
        attribute: rgb(0xf694ff),
        annotation: rgb(0xffca85),
        comment: rgb(0x6d6d6d),
        heading: rgb(0xffca85),
        list_marker: rgb(0xa277ff),
        inserted: rgb(0x61ffca),
        deleted: rgb(0xff6767),
        changed: rgb(0xffca85),
        diff_range: rgb(0x82e2ff),
        invalid: rgb(0xff6767),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: rgb(0xcdccce),
        cursor: rgb(0xadacae),
        selection: rgb(0x29253c),
        // Upstream's, but for colour 0: there it is the background, so nothing in
        // it would show.
        ansi: ansi([
            0x2e2b38, 0xff6767, 0x61ffca, 0xffca85, 0xa277ff, 0x61ffca, 0xa277ff, 0xcdccce,
            0x2d2d2d, 0xffca85, 0xa277ff, 0xffca85, 0xa277ff, 0x61ffca, 0x61ffca, 0xedecee,
        ]),
    },
};

/// Aura (dark).
pub static AURA: ColorScheme = build_preset(ThemeId::Aura, &PALETTE);
