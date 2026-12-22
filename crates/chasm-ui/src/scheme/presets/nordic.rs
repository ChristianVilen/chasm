//! Nordic (`AlexvZyl/nordic.nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x242933);
const GRAY1: Rgba = rgb(0x2e3440);
const GRAY2: Rgba = rgb(0x3b4252);
const GRAY4: Rgba = rgb(0x4c566a);
const FG: Rgba = rgb(0xc0c8d8);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Darker than any upstream background, so that reds and blues stay close to
        // upstream on a diff's tints.
        well: mix(rgb(0x191d24), 0.70, BLACK),
        bg: BG,
        // `NormalFloat` and `CodeBlock`
        panel: rgb(0x1e222a),
        panel2: GRAY1,
        hover: mix(GRAY1, 0.50, GRAY2),
        // `PmenuSel`
        sel: GRAY2,
        // Upstream's borders are the darker `black0`, which code blocks and the
        // sidebar are too dark to show.
        border: mix(GRAY1, 0.70, GRAY2),
        // `gray3`
        edge: rgb(0x434c5e),
        edge_hover: GRAY4,
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        text2: mix(FG, 0.87, BG),
        muted: mix(FG, 0.70, BG),
        // `gray5`
        faint: rgb(0x60728a),
    },
    accents: AccentSet {
        // `Link`
        accent: rgb(0x81a1c1),
        red: rgb(0xbf616a),
        green: rgb(0xa3be8c),
        yellow: rgb(0xebcb8b),
        orange: rgb(0xd08770),
        purple: rgb(0xb48ead),
        cyan: rgb(0x8fbcbb),
        // `Builtin`
        ask: rgb(0x5e81ac),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xd08770),
        import: rgb(0xbf616a),
        return_: rgb(0xd08770),
        declaration: rgb(0xd08770),
        function_keyword: rgb(0xd08770),
        operator: FG,
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0xa3be8c),
        escape: rgb(0xbe9db8),
        regexp: rgb(0xebcb8b),
        number: rgb(0xbe9db8),
        boolean: rgb(0xbe9db8),
        constant: rgb(0xbe9db8),
        ty: rgb(0xebcb8b),
        builtin_type: rgb(0xebcb8b),
        function: rgb(0x88c0d0),
        builtin_function: rgb(0x88c0d0),
        macro_: rgb(0xbf616a),
        identifier: FG,
        variable: FG,
        builtin_variable: rgb(0x5e81ac),
        parameter: FG,
        property: rgb(0x8fbcbb),
        key: rgb(0x8fbcbb),
        tag: rgb(0x81a1c1),
        attribute: rgb(0xebcb8b),
        annotation: rgb(0xbf616a),
        comment: GRAY4,
        heading: rgb(0xebcb8b),
        list_marker: rgb(0xebcb8b),
        inserted: rgb(0xa3be8c),
        deleted: rgb(0xbf616a),
        changed: rgb(0x81a1c1),
        diff_range: rgb(0x88c0d0),
        invalid: rgb(0xc5727a),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: FG,
        // From `platforms/ghostty`: `Visual` is darker than the background
        selection: GRAY1,
        // The editor's own table. `platforms/ghostty` has blue as colour 5 and
        // magenta as 6.
        ansi: ansi([
            0x191d24, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x5e81ac, 0xb48ead, 0x8fbcbb, 0xc0c8d8,
            0x3b4252, 0xc5727a, 0xb1c89d, 0xefd49f, 0x88c0d0, 0xbe9db8, 0x9fc6c5, 0xd8dee9,
        ]),
    },
};

/// Nordic (dark).
pub static NORDIC: ColorScheme = build_preset(ThemeId::Nordic, &PALETTE);
