//! Vague (`vague-theme/vague.nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x141415);
const FG: Rgba = rgb(0xcdcdcd);
const LINE: Rgba = rgb(0x252530);
const VISUAL: Rgba = rgb(0x333738);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Upstream has nothing darker than its background.
        well: mix(BG, 0.80, BLACK),
        bg: BG,
        // `NormalFloat`
        panel: rgb(0x1c1c24),
        // `Pmenu`
        panel2: LINE,
        hover: mix(VISUAL, 0.50, LINE),
        sel: VISUAL,
        border: mix(VISUAL, 0.20, LINE),
        edge: VISUAL,
        edge_hover: mix(rgb(0x606079), 0.50, VISUAL),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        text2: mix(FG, 0.87, BG),
        muted: mix(FG, 0.70, BG),
        faint: rgb(0x606079),
    },
    accents: AccentSet {
        accent: rgb(0x6e94b2),
        red: rgb(0xd8647e),
        green: rgb(0x7fa563),
        yellow: rgb(0xf3be7c),
        orange: rgb(0xe0a363),
        purple: rgb(0xbb9dbd),
        // `builtin`, as `constant`, the ANSI cyan, is close to the purple
        cyan: rgb(0xb4d4cf),
        // `hint`
        ask: rgb(0x7e98e8),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x6e94b2),
        import: rgb(0x6e94b2),
        return_: rgb(0x6e94b2),
        declaration: rgb(0x6e94b2),
        function_keyword: rgb(0x6e94b2),
        operator: rgb(0x90a0b5),
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0xe8b589),
        escape: rgb(0x6e94b2),
        regexp: rgb(0x6e94b2),
        number: rgb(0xe0a363),
        boolean: rgb(0xe0a363),
        // Upstream's for `true` and `nil`. Names in capitals are #aeaed1 there.
        constant: rgb(0xaeaed1),
        ty: rgb(0x9bb4bc),
        builtin_type: rgb(0xb4d4cf),
        function: rgb(0xc48282),
        builtin_function: rgb(0xc48282),
        macro_: rgb(0x6e94b2),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0xb4d4cf),
        parameter: rgb(0xbb9dbd),
        property: rgb(0xb4d4cf),
        key: rgb(0xc3c3d5),
        tag: rgb(0xb4d4cf),
        attribute: rgb(0xaeaed1),
        annotation: rgb(0x6e94b2),
        comment: rgb(0x606079),
        heading: rgb(0x6e94b2),
        list_marker: rgb(0xc48282),
        inserted: rgb(0x7fa563),
        deleted: rgb(0xd8647e),
        changed: rgb(0xf3be7c),
        diff_range: rgb(0x6e94b2),
        invalid: rgb(0xd8647e),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: FG,
        selection: VISUAL,
        // Upstream's `terminal.lua`
        ansi: ansi([
            0x252530, 0xd8647e, 0x7fa563, 0xf3be7c, 0x6e94b2, 0xbb9dbd, 0xaeaed1, 0xcdcdcd,
            0x606079, 0xe08398, 0x99b782, 0xf5cb96, 0x8ba9c1, 0xc9b1ca, 0xbebeda, 0xd7d7d7,
        ]),
    },
};

/// Vague (dark).
pub static VAGUE: ColorScheme = build_preset(ThemeId::Vague, &PALETTE);
