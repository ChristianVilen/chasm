//! Horizon (`jolaleye/horizon-theme-vscode`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const BG: Rgba = rgb(0x1c1e26);
const FG: Rgba = rgb(0xd5d8da);
/// `widget.shadow`
const SHADOW: Rgba = rgb(0x16161c);
/// `selection.background` and, as here, the terminal's cursor, at full strength.
const SLATE: Rgba = rgb(0x6c6f93);

const PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(SHADOW, 0.40, rgb(0x06060c)),
        bg: BG,
        // Upstream's sidebar is the colour of its editor.
        panel: SHADOW,
        // `editorWidget.background`
        panel2: rgb(0x232530),
        // `input.background`
        hover: rgb(0x2e303e),
        sel: mix(SLATE, 0.40, BG),
        border: rgb(0x2e303e),
        edge: mix(SLATE, 0.40, BG),
        edge_hover: mix(SLATE, 0.70, BG),
    },
    text: TextRamp {
        text: FG,
        strong: mix(FG, 0.80, WHITE),
        text2: mix(FG, 0.87, BG),
        // `activityBar.foreground`
        muted: mix(FG, 0.70, BG),
        // `sideBar.foreground`
        faint: rgb(0x797b80),
    },
    accents: AccentSet {
        // `textLink.foreground`
        accent: rgb(0xe95378),
        // `errorForeground`
        red: rgb(0xf43e5c),
        green: rgb(0x29d398),
        yellow: rgb(0xfac29a),
        orange: rgb(0xf09483),
        purple: rgb(0xb877db),
        cyan: rgb(0x59e1e3),
        ask: rgb(0xee64ac),
    },
    // Upstream's are translucent; these are how they look on its editor.
    syntax: SyntaxScheme {
        keyword: rgb(0xa96ec9),
        import: rgb(0xa96ec9),
        return_: rgb(0xa96ec9),
        declaration: rgb(0xa96ec9),
        function_keyword: rgb(0xa96ec9),
        operator: rgb(0xbbbbbb),
        punctuation: rgb(0xbbbbbb),
        tag_punctuation: rgb(0xac4560),
        string: rgb(0xe4a88a),
        escape: rgb(0x24a2ad),
        regexp: rgb(0xdb887a),
        number: rgb(0xdb887a),
        boolean: rgb(0xdb887a),
        constant: rgb(0xdb887a),
        ty: rgb(0xe4b28f),
        builtin_type: rgb(0xe4b28f),
        function: rgb(0x24a2ad),
        builtin_function: rgb(0x24a2ad),
        macro_: rgb(0x24a2ad),
        identifier: rgb(0xd55170),
        variable: rgb(0xd55170),
        builtin_variable: rgb(0xe4b28f),
        parameter: rgb(0xd55170),
        property: rgb(0xd55170),
        key: rgb(0xd55170),
        tag: rgb(0xd55170),
        attribute: rgb(0xdb887a),
        annotation: rgb(0x24a2ad),
        comment: rgb(0x4c4d53),
        heading: rgb(0xd55170),
        list_marker: rgb(0xdb887a),
        inserted: rgb(0x29d398),
        deleted: rgb(0xf43e5c),
        // `gitDecoration.modifiedResourceForeground`
        changed: rgb(0xfab38e),
        diff_range: rgb(0x59e1e3),
        invalid: rgb(0xf43e5c),
    },
    terminal: TerminalSpec {
        background: BG,
        foreground: FG,
        cursor: SLATE,
        selection: rgb(0x343647),
        // From upstream's, with VS Code's defaults for the blacks and whites it
        // leaves out.
        ansi: ansi([
            0x000000, 0xe95678, 0x29d398, 0xfab795, 0x26bbd9, 0xee64ac, 0x59e1e3, 0xe5e5e5,
            0x666666, 0xec6a88, 0x3fdaa4, 0xfbc3a7, 0x3fc4de, 0xf075b5, 0x6be4e6, 0xe5e5e5,
        ]),
    },
};

/// Horizon (dark).
pub static HORIZON: ColorScheme = build_preset(ThemeId::Horizon, &PALETTE);
