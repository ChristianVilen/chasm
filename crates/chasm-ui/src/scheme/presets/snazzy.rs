//! Snazzy (`sindresorhus/hyper-snazzy`, MIT), with the code colours of
//! `alexanderbast/vscode-snazzy` (MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x282a36);
const FG: Rgba = rgb(0xeff0eb);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x1b1c25),
        bg: BG,
        // Hyper's `borderColor`
        panel: rgb(0x222430),
        panel2: mix(FG, 0.05, BG),
        // Hyper's `selectionColor`, which is translucent.
        hover: rgb(0x3e404a),
        // `list.activeSelectionBackground`
        sel: rgb(0x54555e),
        border: mix(FG, 0.09, BG),
        edge: mix(FG, 0.14, BG),
        edge_hover: mix(FG, 0.24, BG),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.60, WHITE),
        text2: mix(FG, 0.87, BG),
        muted: mix(FG, 0.70, BG),
        faint: rgb(0x616263),
    },
    accents: AccentSet {
        accent: rgb(0x57c7ff),
        red: rgb(0xff5c57),
        green: rgb(0x5af78e),
        yellow: rgb(0xf3f99d),
        // Red and yellow: upstream has no orange.
        orange: mix(rgb(0xff5c57), 0.50, rgb(0xf3f99d)),
        purple: rgb(0xff6ac1),
        cyan: rgb(0x9aedfe),
        ask: rgb(0x57c7ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xff6ac1),
        import: rgb(0xff6ac1),
        return_: rgb(0xff6ac1),
        declaration: rgb(0xf3f99d),
        function_keyword: rgb(0xf3f99d),
        operator: rgb(0xff6ac1),
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0x5af78e),
        escape: rgb(0xf3f99d),
        regexp: rgb(0x5af78e),
        number: rgb(0x5af78e),
        boolean: rgb(0x5af78e),
        constant: rgb(0xf3f99d),
        ty: rgb(0x9aedfe),
        builtin_type: rgb(0x9aedfe),
        function: rgb(0x57c7ff),
        builtin_function: rgb(0x57c7ff),
        macro_: rgb(0x57c7ff),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xff6ac1),
        parameter: FG,
        property: FG,
        key: rgb(0xff5c57),
        tag: rgb(0xff5c57),
        attribute: rgb(0xf3f99d),
        annotation: rgb(0x57c7ff),
        comment: rgb(0x616263),
        heading: rgb(0x57c7ff),
        list_marker: rgb(0xf3f99d),
        inserted: rgb(0x5af78e),
        deleted: rgb(0xff5c57),
        changed: rgb(0x57c7ff),
        diff_range: rgb(0xff6ac1),
        invalid: rgb(0xff5c57),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0x97979b),
        selection: rgb(0x3e404a),
        // From `hyper-snazzy`. Colour 0 is the background upstream, so nothing in it would show.
        ansi: ansi([
            0x44464f, 0xff5c57, 0x5af78e, 0xf3f99d, 0x57c7ff, 0xff6ac1, 0x9aedfe, 0xf1f1f0,
            0x686868, 0xff5c57, 0x5af78e, 0xf3f99d, 0x57c7ff, 0xff6ac1, 0x9aedfe, 0xeff0eb,
        ]),
    },
};

/// Snazzy (dark).
pub static SNAZZY: ColorScheme = build_preset(ThemeId::Snazzy, &PALETTE);
