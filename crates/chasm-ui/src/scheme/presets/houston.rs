//! Houston (`withastro/houston-vscode`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x17191e);
const FG: Rgba = rgb(0xeef0f9);
const SIDEBAR: Rgba = rgb(0x23262d);
const RAISED: Rgba = rgb(0x343841);
/// `editorLineNumber.foreground`
const DIM: Rgba = rgb(0x545864);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(BG, 0.80, BLACK),
        bg: BG,
        // `sideBar.background`
        panel: SIDEBAR,
        // `editor.inactiveSelectionBackground`
        panel2: rgb(0x2a2d34),
        // `list.hoverBackground`
        hover: RAISED,
        // `list.activeSelectionBackground`
        sel: rgb(0x2d4860),
        // `editorGroup.border`
        border: RAISED,
        edge: mix(DIM, 0.50, RAISED),
        edge_hover: DIM,
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.60, WHITE),
        // `sideBar.foreground`
        text2: rgb(0xbfc1c9),
        muted: mix(FG, 0.65, BG),
        // `tab.inactiveForeground`
        faint: rgb(0x858b98),
    },
    accents: AccentSet {
        // `button.background`
        accent: rgb(0x4bf3c8),
        // `editorError.foreground`
        red: rgb(0xf4587e),
        green: rgb(0x23d18b),
        yellow: rgb(0xffd493),
        // `notificationsWarningIcon.foreground`
        orange: rgb(0xff8551),
        purple: rgb(0xcc75f4),
        cyan: rgb(0x00daef),
        ask: rgb(0x54b9ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x54b9ff),
        import: rgb(0x54b9ff),
        return_: rgb(0x54b9ff),
        declaration: rgb(0x54b9ff),
        function_keyword: rgb(0x54b9ff),
        operator: FG,
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0xffd493),
        escape: FG,
        regexp: FG,
        number: rgb(0xffd493),
        boolean: rgb(0xffd493),
        constant: rgb(0xacafff),
        ty: rgb(0xacafff),
        builtin_type: rgb(0xacafff),
        function: rgb(0x00daef),
        builtin_function: FG,
        macro_: rgb(0x00daef),
        identifier: rgb(0x4bf3c8),
        variable: rgb(0x4bf3c8),
        builtin_variable: rgb(0xacafff),
        parameter: rgb(0x4bf3c8),
        property: rgb(0x4bf3c8),
        key: rgb(0x4bf3c8),
        tag: rgb(0x54b9ff),
        attribute: rgb(0xacafff),
        annotation: rgb(0x00daef),
        comment: rgb(0x909299),
        heading: rgb(0x4bf3c8),
        list_marker: rgb(0x4bf3c8),
        // As in `gitDecoration`: `markup.deleted` is this green upstream.
        inserted: rgb(0x4bf3c8),
        deleted: rgb(0xf4587e),
        changed: rgb(0xffd493),
        diff_range: rgb(0x00daef),
        invalid: rgb(0xf4587e),
    },
    terminal: TerminalSpec {
        // `panel.background`, as upstream gives the terminal none of its own.
        background: SIDEBAR,
        foreground: rgb(0xcccccc),
        cursor: rgb(0xffffff),
        selection: rgb(0x5a5c62),
        ansi: ansi([
            0x17191e, 0xdc3657, 0x23d18b, 0xffc368, 0x2b7eca, 0xad5dca, 0x24c0cf, 0xeef0f9,
            0x545864, 0xf4587e, 0x4bf3c8, 0xffd493, 0x54b9ff, 0xcc75f4, 0x00daef, 0xfafafa,
        ]),
    },
};

/// Houston (dark).
pub static HOUSTON: ColorScheme = build_preset(ThemeId::Houston, &PALETTE);
