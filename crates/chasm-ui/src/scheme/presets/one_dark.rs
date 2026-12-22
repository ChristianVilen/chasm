//! One Dark, from Atom's `one-dark-syntax` and `one-dark-ui` and, where Atom
//! leaves a choice, its VS Code port (`Binaryify/OneDark-Pro`). All are MIT.

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, ansi, build_preset};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

// Atom's surfaces, from its darkest border to its selection.
const UI_BORDER: Rgba = rgb(0x181a1f);
const LEVEL_3: Rgba = rgb(0x21252b);
const BG: Rgba = rgb(0x282c34);
const LEVEL_3_HOVER: Rgba = rgb(0x2f333d);
const LEVEL_1: Rgba = rgb(0x353b45);
const SELECTION: Rgba = rgb(0x3e4451);

const FG: Rgba = rgb(0xabb2bf);
/// Atom's interface text.
const UI_FG: Rgba = rgb(0x9da5b4);
const UI_FG_HIGHLIGHT: Rgba = rgb(0xd7dae0);
/// OneDark-Pro's comments: Atom's `#5c6370` is under 3:1 on [`BG`].
const COMMENT: Rgba = rgb(0x7f848e);

const RED: Rgba = rgb(0xe06c75);
const GREEN: Rgba = rgb(0x98c379);
const YELLOW: Rgba = rgb(0xe5c07b);
const ORANGE: Rgba = rgb(0xd19a66);
const BLUE: Rgba = rgb(0x61afef);
const PURPLE: Rgba = rgb(0xc678dd);
const CYAN: Rgba = rgb(0x56b6c2);

const ONE_DARK_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: UI_BORDER,
        bg: BG,
        panel: LEVEL_3,
        panel2: LEVEL_3_HOVER,
        hover: LEVEL_1,
        sel: SELECTION,
        // OneDark-Pro's menu separator. Atom's borders are darker than what
        // they bound.
        border: rgb(0x343a45),
        edge: SELECTION,
        edge_hover: rgb(0x5c6370),
    },
    text: TextRamp {
        text: FG,
        strong: UI_FG_HIGHLIGHT,
        text2: UI_FG,
        muted: mix(UI_FG, 0.60, COMMENT),
        faint: COMMENT,
    },
    accents: AccentSet {
        accent: BLUE,
        red: RED,
        green: GREEN,
        yellow: YELLOW,
        orange: ORANGE,
        purple: PURPLE,
        cyan: CYAN,
        ask: BLUE,
    },
    syntax: SyntaxScheme {
        keyword: PURPLE,
        import: PURPLE,
        return_: PURPLE,
        declaration: PURPLE,
        function_keyword: PURPLE,
        operator: CYAN,
        punctuation: FG,
        tag_punctuation: FG,
        string: GREEN,
        escape: CYAN,
        // Atom's; OneDark-Pro has red.
        regexp: CYAN,
        number: ORANGE,
        boolean: ORANGE,
        constant: ORANGE,
        ty: YELLOW,
        // OneDark-Pro's in most languages; Atom has purple.
        builtin_type: YELLOW,
        function: BLUE,
        builtin_function: CYAN,
        macro_: ORANGE,
        identifier: FG,
        variable: RED,
        // OneDark-Pro's, which keeps `this` apart from its members; Atom has
        // red.
        builtin_variable: YELLOW,
        parameter: RED,
        property: RED,
        key: RED,
        tag: RED,
        attribute: ORANGE,
        annotation: CYAN,
        comment: COMMENT,
        heading: RED,
        list_marker: RED,
        inserted: GREEN,
        deleted: RED,
        changed: YELLOW,
        diff_range: CYAN,
        invalid: RED,
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0x528bff),
        selection: SELECTION,
        // OneDark-Pro's table, verbatim. Atom has none.
        ansi: ansi([
            0x3f4451, 0xe05561, 0x8cc265, 0xd18f52, 0x4aa5f0, 0xc162de, 0x42b3c2, 0xd7dae0,
            0x4f5666, 0xff616e, 0xa5e075, 0xf0a45d, 0x4dc4ff, 0xde73ff, 0x4cd1e0, 0xe6e6e6,
        ]),
    },
};

/// One Dark.
pub static ONE_DARK: ColorScheme = build_preset(ThemeId::OneDark, &ONE_DARK_PALETTE);
