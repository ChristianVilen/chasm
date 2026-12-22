//! SynthWave '84 (`robb0wen/synthwave-vscode`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x262335);
const FG: Rgba = rgb(0xffffff);
/// `editorGroup.border`
const BORDER: Rgba = rgb(0x495495);
/// `menu.background`
const MENU: Rgba = rgb(0x463465);
const RAISED: Rgba = rgb(0x34294f);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Darker still than `activityBar.background`, so that code on added
        // lines keeps its colours.
        well: mix(rgb(0x171520), 0.50, BLACK),
        bg: BG,
        // `sideBar.background`
        panel: rgb(0x241b2f),
        // `statusBarItem.prominentHoverBackground`
        panel2: RAISED,
        hover: mix(MENU, 0.45, RAISED),
        sel: MENU,
        // `editorGroup.border` is too bright to go round every block.
        border: mix(BORDER, 0.35, BG),
        edge: mix(BORDER, 0.65, BG),
        edge_hover: BORDER,
    },
    text: TextRamp {
        text: FG,
        strong: WHITE,
        // `editorLineNumber.activeForeground`
        text2: rgb(0xd4d3d7),
        // `sideBar.foreground`
        muted: rgb(0xa8a7ae),
        // `editorLineNumber.foreground`
        faint: rgb(0x888690),
    },
    accents: AccentSet {
        accent: rgb(0xff7edb),
        red: rgb(0xfe4450),
        green: rgb(0x72f1b8),
        yellow: rgb(0xfede5d),
        orange: rgb(0xff8b39),
        // `editorIndentGuide.activeBackground`
        purple: rgb(0xa148ab),
        cyan: rgb(0x03edf9),
        ask: rgb(0xff7edb),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xfede5d),
        import: rgb(0xfede5d),
        return_: rgb(0xfede5d),
        declaration: rgb(0xfede5d),
        function_keyword: rgb(0xfede5d),
        // All but `=`, which is nearly white upstream.
        operator: rgb(0xfede5d),
        punctuation: FG,
        tag_punctuation: rgb(0x36f9f6),
        string: rgb(0xff8b39),
        escape: rgb(0x36f9f6),
        regexp: rgb(0xf97e72),
        number: rgb(0xf97e72),
        boolean: rgb(0xf97e72),
        constant: rgb(0xf97e72),
        ty: rgb(0xfe4450),
        builtin_type: rgb(0xfe4450),
        function: rgb(0x36f9f6),
        builtin_function: rgb(0x36f9f6),
        macro_: rgb(0x36f9f6),
        identifier: rgb(0xff7edb),
        variable: rgb(0xff7edb),
        builtin_variable: rgb(0xfe4450),
        parameter: rgb(0xff7edb),
        property: rgb(0xff7edb),
        key: rgb(0x72f1b8),
        tag: rgb(0x72f1b8),
        attribute: rgb(0xfede5d),
        annotation: rgb(0x36f9f6),
        comment: rgb(0x848bbd),
        heading: rgb(0xff7edb),
        list_marker: rgb(0xff7edb),
        inserted: rgb(0x72f1b8),
        deleted: rgb(0xfe4450),
        // `minimapGutter.modifiedBackground`
        changed: rgb(0xb893ce),
        diff_range: rgb(0x03edf9),
        invalid: rgb(0xfe4450),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: rgb(0x03edf9),
        selection: rgb(0x413f4e),
        // From upstream's, with VS Code's defaults for the blacks and whites it
        // leaves out.
        ansi: ansi([
            0x000000, 0xfe4450, 0x72f1b8, 0xf3e70f, 0x03edf9, 0xff7edb, 0x03edf9, 0xe5e5e5,
            0x666666, 0xfe4450, 0x72f1b8, 0xfede5d, 0x03edf9, 0xff7edb, 0x03edf9, 0xe5e5e5,
        ]),
    },
};

/// SynthWave '84 (dark).
pub static SYNTHWAVE_84: ColorScheme = build_preset(ThemeId::Synthwave84, &PALETTE);
