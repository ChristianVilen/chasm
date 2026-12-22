//! Andromeda (`EliverLara/Andromeda`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x23262e);
const FG: Rgba = rgb(0xd5ced9);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Darker still than `widget.shadow`, so that code on added
        // lines keeps its colours.
        well: mix(rgb(0x14151a), 0.60, BLACK),
        bg: BG,
        // `peekViewEditor.background`: upstream's sidebar is the colour of its
        // editor.
        panel: rgb(0x1a1c22),
        // `input.background`
        panel2: rgb(0x2b303b),
        // `editorIndentGuide.background`
        hover: rgb(0x333844),
        // `editor.selectionBackground`
        sel: rgb(0x3d4352),
        border: rgb(0x333844),
        edge: rgb(0x3d4352),
        // `editorIndentGuide.activeBackground`
        edge_hover: rgb(0x585c66),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        // `activityBar.foreground`
        text2: rgb(0xbaafc0),
        // `sideBar.foreground`
        muted: rgb(0x999999),
        // `tab.inactiveForeground`
        faint: rgb(0x746f77),
    },
    accents: AccentSet {
        accent: rgb(0x00e8c6),
        red: rgb(0xee5d43),
        green: rgb(0x96e072),
        yellow: rgb(0xffe66d),
        orange: rgb(0xff9f2e),
        purple: rgb(0xc74ded),
        cyan: rgb(0x00e8c6),
        ask: rgb(0x7cb7ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc74ded),
        import: rgb(0xc74ded),
        return_: rgb(0xc74ded),
        declaration: rgb(0xc74ded),
        function_keyword: rgb(0xc74ded),
        operator: rgb(0xee5d43),
        punctuation: FG,
        tag_punctuation: FG,
        string: rgb(0x96e072),
        escape: rgb(0xee5d43),
        regexp: rgb(0x7cb7ff),
        number: rgb(0xf39c12),
        boolean: rgb(0xee5d43),
        constant: rgb(0xf39c12),
        ty: rgb(0xffe66d),
        builtin_type: rgb(0xc74ded),
        function: rgb(0xffe66d),
        builtin_function: rgb(0xffe66d),
        macro_: rgb(0xffe66d),
        identifier: rgb(0x00e8c6),
        variable: rgb(0x00e8c6),
        // As in JavaScript and Python.
        builtin_variable: rgb(0xff00aa),
        parameter: rgb(0x00e8c6),
        property: rgb(0x00e8c6),
        key: rgb(0x00e8c6),
        tag: rgb(0xf92672),
        attribute: rgb(0xffe66d),
        annotation: rgb(0xffe66d),
        comment: rgb(0x87888f),
        heading: rgb(0xff00aa),
        list_marker: rgb(0x00e8c6),
        inserted: rgb(0x96e072),
        deleted: rgb(0xee5d43),
        changed: rgb(0x7cb7ff),
        diff_range: rgb(0x87888f),
        // `errorForeground`
        invalid: rgb(0xfc644d),
    },
    terminal: TerminalSpec {
        background: BG,
        // VS Code's default.
        foreground: rgb(0xcccccc),
        cursor: rgb(0xffe66d),
        selection: rgb(0x3d4352),
        // From upstream's, with VS Code's defaults for the blacks and whites it
        // leaves out.
        ansi: ansi([
            0x000000, 0xee5d43, 0x96e072, 0xffe66d, 0x7cb7ff, 0xff00aa, 0x00e8c6, 0xe5e5e5,
            0x666666, 0xee5d43, 0x96e072, 0xffe66d, 0x7cb7ff, 0xff00aa, 0x00e8c6, 0xe5e5e5,
        ]),
    },
};

/// Andromeda (dark).
pub static ANDROMEDA: ColorScheme = build_preset(ThemeId::Andromeda, &PALETTE);
