//! Oxocarbon (`nyoom-engineering/oxocarbon.nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, ansi, build_preset};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x161616);
const FG: Rgba = rgb(0xd0d0d0);
const BASE01: Rgba = rgb(0x262626);
const BASE02: Rgba = rgb(0x393939);
const BASE03: Rgba = rgb(0x525252);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `NormalFloat`
        well: rgb(0x131313),
        bg: BG,
        // `NormalFloat`, a step darker so that it shows beside the background
        panel: rgb(0x121212),
        // `Pmenu`
        panel2: BASE01,
        hover: mix(BASE02, 0.50, BASE01),
        // `PmenuSel`
        sel: BASE02,
        border: mix(BASE02, 0.20, BASE01),
        edge: BASE02,
        edge_hover: BASE03,
    },
    text: TextRamp {
        text: FG,
        // `NormalFloat`
        strong: rgb(0xf2f2f2),
        text2: mix(FG, 0.87, BG),
        muted: mix(FG, 0.70, BG),
        faint: BASE03,
    },
    accents: AccentSet {
        accent: rgb(0x78a9ff),
        red: rgb(0xee5396),
        green: rgb(0x42be65),
        // The dark palette has no warm colour but pinks. These two are of the
        // light one.
        yellow: rgb(0xffab91),
        orange: rgb(0xff6f00),
        purple: rgb(0xbe95ff),
        cyan: rgb(0x08bdba),
        ask: rgb(0x78a9ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x78a9ff),
        import: rgb(0x78a9ff),
        return_: rgb(0x78a9ff),
        // `StorageClass`. Upstream has `fn` alone in teal.
        declaration: rgb(0x78a9ff),
        function_keyword: rgb(0x3ddbd9),
        operator: rgb(0x78a9ff),
        punctuation: rgb(0x3ddbd9),
        tag_punctuation: rgb(0x82cfff),
        string: rgb(0xbe95ff),
        escape: rgb(0x82cfff),
        regexp: rgb(0x08bdba),
        number: rgb(0x82cfff),
        boolean: rgb(0x78a9ff),
        constant: rgb(0xbe95ff),
        ty: rgb(0x78a9ff),
        builtin_type: rgb(0x78a9ff),
        function: rgb(0xff7eb6),
        builtin_function: rgb(0xff7eb6),
        macro_: rgb(0x08bdba),
        identifier: FG,
        variable: FG,
        builtin_variable: FG,
        parameter: FG,
        property: FG,
        key: rgb(0xee5396),
        tag: rgb(0x78a9ff),
        attribute: rgb(0x82cfff),
        annotation: rgb(0x82cfff),
        comment: BASE03,
        // `markdownH1`
        heading: rgb(0xee5396),
        list_marker: rgb(0x3ddbd9),
        // `DiffAdded`
        inserted: rgb(0x08bdba),
        deleted: rgb(0xee5396),
        // `DiffChanged`
        changed: rgb(0x78a9ff),
        diff_range: rgb(0x82cfff),
        invalid: rgb(0xee5396),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: FG,
        selection: BASE02,
        // Upstream's `terminal_color_*`, where red is blue and yellow green.
        ansi: ansi([
            0x262626, 0x33b1ff, 0xbe95ff, 0x42be65, 0x78a9ff, 0x82cfff, 0x3ddbd9, 0xf2f2f2,
            0x525252, 0x33b1ff, 0xbe95ff, 0x42be65, 0x78a9ff, 0x82cfff, 0x08bdba, 0xffffff,
        ]),
    },
};

/// Oxocarbon (dark).
pub static OXOCARBON: ColorScheme = build_preset(ThemeId::Oxocarbon, &PALETTE);
