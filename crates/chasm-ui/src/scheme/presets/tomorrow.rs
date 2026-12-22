//! Tomorrow, from the TextMate and iTerm2 themes of
//! `chriskempson/tomorrow-theme` (MIT). Tomorrow Night Blue is as VS Code has it
//! (`microsoft/vscode`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const DAY_BG: Rgba = rgb(0xffffff);
const DAY_FG: Rgba = rgb(0x4d4d4c);
/// `lineHighlight`
const DAY_LINE: Rgba = rgb(0xefefef);
/// `selection`
const DAY_SELECTION: Rgba = rgb(0xd6d6d6);

const DAY_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(DAY_LINE, 0.30, DAY_BG),
        bg: DAY_BG,
        panel: DAY_LINE,
        panel2: mix(DAY_LINE, 0.55, DAY_BG),
        hover: mix(DAY_SELECTION, 0.45, DAY_LINE),
        sel: DAY_SELECTION,
        border: mix(DAY_FG, 0.15, DAY_BG),
        edge: mix(DAY_FG, 0.22, DAY_BG),
        edge_hover: mix(DAY_FG, 0.35, DAY_BG),
    },
    text: TextRamp {
        text: DAY_FG,
        strong: mix(DAY_FG, 0.80, BLACK),
        text2: mix(DAY_FG, 0.91, DAY_BG),
        muted: mix(DAY_FG, 0.82, DAY_BG),
        // The theme's comments
        faint: rgb(0x8e908c),
    },
    accents: AccentSet {
        accent: rgb(0x4271ae),
        red: rgb(0xc82829),
        green: rgb(0x718c00),
        yellow: rgb(0xeab700),
        orange: rgb(0xf5871f),
        purple: rgb(0x8959a8),
        cyan: rgb(0x3e999f),
        ask: rgb(0x4271ae),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x8959a8),
        import: rgb(0x8959a8),
        return_: rgb(0x8959a8),
        declaration: rgb(0x8959a8),
        function_keyword: rgb(0x8959a8),
        operator: rgb(0x3e999f),
        punctuation: DAY_FG,
        tag_punctuation: rgb(0xc82829),
        string: rgb(0x718c00),
        escape: rgb(0xf5871f),
        regexp: rgb(0xc82829),
        number: rgb(0xf5871f),
        boolean: rgb(0xf5871f),
        constant: rgb(0xf5871f),
        ty: rgb(0xc99e00),
        builtin_type: rgb(0xc99e00),
        function: rgb(0x4271ae),
        builtin_function: rgb(0x4271ae),
        macro_: rgb(0x4271ae),
        identifier: DAY_FG,
        variable: rgb(0xc82829),
        builtin_variable: rgb(0xc82829),
        parameter: rgb(0xf5871f),
        property: rgb(0xc82829),
        key: rgb(0xc99e00),
        tag: rgb(0xc82829),
        attribute: rgb(0xc82829),
        annotation: rgb(0x4271ae),
        comment: rgb(0x8e908c),
        heading: rgb(0x718c00),
        list_marker: DAY_FG,
        inserted: rgb(0x718c00),
        deleted: rgb(0xc82829),
        // The gutter's; diffs have none.
        changed: rgb(0x4271ae),
        diff_range: rgb(0x3e999f),
        invalid: rgb(0xc82829),
    },
    terminal: TerminalSpec {
        background: DAY_BG,
        foreground: DAY_FG,
        cursor: DAY_FG,
        selection: DAY_SELECTION,
        // Upstream's `iTerm2/`, but for colours 7 and 15: there they are the
        // background, here TextMate's `invisibles`.
        ansi: ansi([
            0x000000, 0xc82829, 0x718c00, 0xeab700, 0x4271ae, 0x8959a8, 0x3e999f, 0xd1d1d1,
            0x000000, 0xc82829, 0x718c00, 0xeab700, 0x4271ae, 0x8959a8, 0x3e999f, 0xd1d1d1,
        ]),
    },
};

const NIGHT_BG: Rgba = rgb(0x1d1f21);
const NIGHT_FG: Rgba = rgb(0xc5c8c6);
/// `lineHighlight`
const NIGHT_LINE: Rgba = rgb(0x282a2e);
/// `selection`
const NIGHT_SELECTION: Rgba = rgb(0x373b41);

const NIGHT_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(NIGHT_BG, 0.50, BLACK),
        bg: NIGHT_BG,
        // Upstream has no surface for this but the line highlight, on which its
        // red is hard to read.
        panel: mix(NIGHT_BG, 0.85, BLACK),
        panel2: NIGHT_LINE,
        hover: mix(NIGHT_SELECTION, 0.50, NIGHT_LINE),
        sel: NIGHT_SELECTION,
        border: mix(NIGHT_FG, 0.13, NIGHT_BG),
        edge: mix(NIGHT_FG, 0.19, NIGHT_BG),
        edge_hover: mix(NIGHT_FG, 0.31, NIGHT_BG),
    },
    text: TextRamp {
        text: NIGHT_FG,
        strong: mix(NIGHT_FG, 0.80, WHITE),
        text2: mix(NIGHT_FG, 0.86, NIGHT_BG),
        // The theme's comments
        muted: rgb(0x969896),
        faint: mix(rgb(0x969896), 0.75, NIGHT_BG),
    },
    accents: AccentSet {
        accent: rgb(0x81a2be),
        red: rgb(0xcc6666),
        green: rgb(0xb5bd68),
        yellow: rgb(0xf0c674),
        orange: rgb(0xde935f),
        purple: rgb(0xb294bb),
        cyan: rgb(0x8abeb7),
        // The day theme's blue: this one's is close to the grey of drafts.
        ask: rgb(0x4271ae),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xb294bb),
        import: rgb(0xb294bb),
        return_: rgb(0xb294bb),
        declaration: rgb(0xb294bb),
        function_keyword: rgb(0xb294bb),
        operator: rgb(0x8abeb7),
        punctuation: NIGHT_FG,
        tag_punctuation: rgb(0xcc6666),
        string: rgb(0xb5bd68),
        escape: rgb(0xde935f),
        regexp: rgb(0xcc6666),
        number: rgb(0xde935f),
        boolean: rgb(0xde935f),
        constant: rgb(0xde935f),
        ty: rgb(0xf0c674),
        builtin_type: rgb(0xf0c674),
        function: rgb(0x81a2be),
        builtin_function: rgb(0x81a2be),
        macro_: rgb(0x81a2be),
        identifier: NIGHT_FG,
        variable: rgb(0xcc6666),
        builtin_variable: rgb(0xcc6666),
        parameter: rgb(0xde935f),
        property: rgb(0xcc6666),
        key: rgb(0xf0c674),
        tag: rgb(0xcc6666),
        attribute: rgb(0xcc6666),
        annotation: rgb(0x81a2be),
        comment: rgb(0x969896),
        heading: rgb(0xb5bd68),
        list_marker: NIGHT_FG,
        // The gutter's: diffs have the day theme's, too dark here.
        inserted: rgb(0xb5bd68),
        deleted: rgb(0xcc6666),
        changed: rgb(0x81a2be),
        diff_range: rgb(0x8abeb7),
        invalid: rgb(0xcc6666),
    },
    terminal: TerminalSpec {
        background: NIGHT_BG,
        foreground: NIGHT_FG,
        cursor: NIGHT_FG,
        selection: NIGHT_SELECTION,
        // Upstream's `iTerm2/`.
        ansi: ansi([
            0x000000, 0xcc6666, 0xb5bd68, 0xf0c674, 0x81a2be, 0xb294bb, 0x8abeb7, 0xffffff,
            0x000000, 0xcc6666, 0xb5bd68, 0xf0c674, 0x81a2be, 0xb294bb, 0x8abeb7, 0xffffff,
        ]),
    },
};

const EIGHTIES_BG: Rgba = rgb(0x2d2d2d);
const EIGHTIES_FG: Rgba = rgb(0xcccccc);
/// `lineHighlight`
const EIGHTIES_LINE: Rgba = rgb(0x393939);
/// `selection`
const EIGHTIES_SELECTION: Rgba = rgb(0x515151);

const EIGHTIES_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(EIGHTIES_BG, 0.60, BLACK),
        bg: EIGHTIES_BG,
        // Upstream has no surface for this but the line highlight, on which its
        // red and blue are hard to read.
        panel: mix(EIGHTIES_BG, 0.85, BLACK),
        panel2: EIGHTIES_LINE,
        hover: mix(EIGHTIES_SELECTION, 0.30, EIGHTIES_LINE),
        // The whole of the selection leaves the text hard to read.
        sel: mix(EIGHTIES_SELECTION, 0.60, EIGHTIES_LINE),
        border: mix(EIGHTIES_FG, 0.14, EIGHTIES_BG),
        edge: mix(EIGHTIES_FG, 0.20, EIGHTIES_BG),
        edge_hover: mix(EIGHTIES_FG, 0.33, EIGHTIES_BG),
    },
    text: TextRamp {
        text: EIGHTIES_FG,
        strong: mix(EIGHTIES_FG, 0.80, WHITE),
        text2: mix(EIGHTIES_FG, 0.86, EIGHTIES_BG),
        // The theme's comments
        muted: rgb(0x999999),
        faint: mix(rgb(0x999999), 0.75, EIGHTIES_BG),
    },
    accents: AccentSet {
        accent: rgb(0x6699cc),
        red: rgb(0xf2777a),
        green: rgb(0x99cc99),
        yellow: rgb(0xffcc66),
        orange: rgb(0xf99157),
        purple: rgb(0xcc99cc),
        cyan: rgb(0x66cccc),
        ask: rgb(0x6699cc),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xcc99cc),
        import: rgb(0xcc99cc),
        return_: rgb(0xcc99cc),
        declaration: rgb(0xcc99cc),
        function_keyword: rgb(0xcc99cc),
        operator: rgb(0x66cccc),
        punctuation: EIGHTIES_FG,
        tag_punctuation: rgb(0xf2777a),
        string: rgb(0x99cc99),
        escape: rgb(0xf99157),
        regexp: rgb(0x99cc99),
        number: rgb(0xf99157),
        boolean: rgb(0xf99157),
        constant: rgb(0xf99157),
        ty: rgb(0xffcc66),
        builtin_type: rgb(0xffcc66),
        function: rgb(0x6699cc),
        builtin_function: rgb(0x6699cc),
        macro_: rgb(0x6699cc),
        identifier: EIGHTIES_FG,
        variable: rgb(0xf2777a),
        builtin_variable: rgb(0xf2777a),
        parameter: rgb(0xf99157),
        property: rgb(0xf2777a),
        key: rgb(0xffcc66),
        tag: rgb(0xf2777a),
        attribute: rgb(0xf2777a),
        annotation: rgb(0x6699cc),
        comment: rgb(0x999999),
        heading: rgb(0x99cc99),
        list_marker: EIGHTIES_FG,
        // The gutter's: diffs have the day theme's, too dark here.
        inserted: rgb(0x99cc99),
        deleted: rgb(0xf2777a),
        changed: rgb(0x6699cc),
        diff_range: rgb(0x66cccc),
        invalid: rgb(0xf2777a),
    },
    terminal: TerminalSpec {
        background: EIGHTIES_BG,
        foreground: EIGHTIES_FG,
        cursor: EIGHTIES_FG,
        selection: EIGHTIES_SELECTION,
        // Upstream's `iTerm2/`.
        ansi: ansi([
            0x000000, 0xf2777a, 0x99cc99, 0xffcc66, 0x6699cc, 0xcc99cc, 0x66cccc, 0xffffff,
            0x000000, 0xf2777a, 0x99cc99, 0xffcc66, 0x6699cc, 0xcc99cc, 0x66cccc, 0xffffff,
        ]),
    },
};

const BLUE_BG: Rgba = rgb(0x002451);
const BLUE_FG: Rgba = rgb(0xffffff);
/// `editor.lineHighlightBackground`
const BLUE_LINE: Rgba = rgb(0x00346e);
/// `editor.selectionBackground`
const BLUE_SELECTION: Rgba = rgb(0x003f8e);
/// `editorGroup.border`
const BLUE_BORDER: Rgba = rgb(0x404f7d);

const BLUE_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // `activityBar.background`
        well: rgb(0x001733),
        bg: BLUE_BG,
        // `sideBar.background`
        panel: rgb(0x001c40),
        panel2: mix(BLUE_LINE, 0.40, BLUE_BG),
        // Upstream's rows are a translucent white, grey beside the rest.
        hover: BLUE_LINE,
        sel: BLUE_SELECTION,
        border: mix(BLUE_BORDER, 0.50, BLUE_BG),
        edge: BLUE_BORDER,
        edge_hover: mix(BLUE_FG, 0.40, BLUE_BG),
    },
    text: TextRamp {
        text: BLUE_FG,
        strong: WHITE,
        text2: mix(BLUE_FG, 0.87, BLUE_BG),
        muted: mix(BLUE_FG, 0.70, BLUE_BG),
        // The theme's comments
        faint: rgb(0x7285b7),
    },
    accents: AccentSet {
        // `focusBorder`
        accent: rgb(0xbbdaff),
        // The terminal's bright colours: as dots the paler ones of code are hard to
        // tell apart.
        red: rgb(0xff7882),
        green: rgb(0xb8f171),
        yellow: rgb(0xffe580),
        // The terminal has none.
        orange: rgb(0xffc58f),
        purple: rgb(0xd778ff),
        cyan: rgb(0x78ffff),
        ask: rgb(0x80baff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xebbbff),
        import: rgb(0xebbbff),
        return_: rgb(0xebbbff),
        declaration: rgb(0xebbbff),
        function_keyword: rgb(0xebbbff),
        operator: rgb(0x99ffff),
        punctuation: BLUE_FG,
        tag_punctuation: rgb(0xff9da4),
        string: rgb(0xd1f1a9),
        escape: rgb(0xffc58f),
        regexp: rgb(0xff9da4),
        number: rgb(0xffc58f),
        boolean: rgb(0xffc58f),
        constant: rgb(0xffc58f),
        ty: rgb(0xffeead),
        builtin_type: rgb(0xffeead),
        function: rgb(0xbbdaff),
        builtin_function: rgb(0xbbdaff),
        macro_: rgb(0xbbdaff),
        identifier: rgb(0xff9da4),
        variable: rgb(0xff9da4),
        builtin_variable: rgb(0xff9da4),
        parameter: rgb(0xffc58f),
        property: rgb(0xff9da4),
        key: rgb(0xffeead),
        tag: rgb(0xff9da4),
        attribute: rgb(0xff9da4),
        annotation: rgb(0xbbdaff),
        comment: rgb(0x7285b7),
        heading: rgb(0xd1f1a9),
        list_marker: rgb(0xbbdaff),
        // The gutter's: diffs have the day theme's, too dark here.
        inserted: rgb(0xd1f1a9),
        deleted: rgb(0xff9da4),
        changed: rgb(0xbbdaff),
        diff_range: rgb(0x99ffff),
        // The terminal's bright red: upstream's `#a92049` is too dark to read.
        invalid: rgb(0xff7882),
    },
    terminal: TerminalSpec {
        background: BLUE_BG,
        foreground: BLUE_FG,
        cursor: BLUE_FG,
        selection: BLUE_SELECTION,
        // `terminal.ansi*`
        ansi: ansi([
            0x111111, 0xff9da4, 0xd1f1a9, 0xffeead, 0xbbdaff, 0xebbbff, 0x99ffff, 0xcccccc,
            0x333333, 0xff7882, 0xb8f171, 0xffe580, 0x80baff, 0xd778ff, 0x78ffff, 0xffffff,
        ]),
    },
};

/// Tomorrow (light).
pub static TOMORROW: ColorScheme = build_preset(ThemeId::Tomorrow, &DAY_PALETTE);

/// Tomorrow Night (dark).
pub static TOMORROW_NIGHT: ColorScheme = build_preset(ThemeId::TomorrowNight, &NIGHT_PALETTE);

/// Tomorrow Night Eighties (dark).
pub static TOMORROW_NIGHT_EIGHTIES: ColorScheme =
    build_preset(ThemeId::TomorrowNightEighties, &EIGHTIES_PALETTE);

/// Tomorrow Night Blue (dark).
pub static TOMORROW_NIGHT_BLUE: ColorScheme =
    build_preset(ThemeId::TomorrowNightBlue, &BLUE_PALETTE);
