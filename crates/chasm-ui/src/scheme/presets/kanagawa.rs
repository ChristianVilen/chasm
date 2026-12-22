//! Official Kanagawa palettes (`rebelot/kanagawa.nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const SUMI_INK0: Rgba = rgb(0x16161d);
const SUMI_INK2: Rgba = rgb(0x1a1a22);
const SUMI_INK3: Rgba = rgb(0x1f1f28);
const SUMI_INK4: Rgba = rgb(0x2a2a37);
const SUMI_INK5: Rgba = rgb(0x363646);
const SUMI_INK6: Rgba = rgb(0x54546d);
const WAVE_BLUE2: Rgba = rgb(0x2d4f67);

const FUJI_WHITE: Rgba = rgb(0xdcd7ba);
const OLD_WHITE: Rgba = rgb(0xc8c093);
const FUJI_GRAY: Rgba = rgb(0x727169);

const KANAGAWA_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: SUMI_INK0,
        bg: SUMI_INK3,
        panel: SUMI_INK2,
        panel2: SUMI_INK4,
        hover: SUMI_INK5,
        // Upstream selects with its wave blues, too strong for whole rows.
        sel: mix(SUMI_INK5, 0.65, SUMI_INK6),
        border: SUMI_INK5,
        edge: mix(SUMI_INK5, 0.50, SUMI_INK6),
        edge_hover: SUMI_INK6,
    },
    text: TextRamp {
        text: FUJI_WHITE,
        strong: mix(FUJI_WHITE, 0.80, WHITE),
        text2: OLD_WHITE,
        muted: mix(OLD_WHITE, 0.55, FUJI_GRAY),
        faint: FUJI_GRAY,
    },
    accents: AccentSet {
        accent: rgb(0x7e9cd8),
        // Peach red: wave red is close to the pink of `ask`.
        red: rgb(0xff5d62),
        green: rgb(0x98bb6c),
        yellow: rgb(0xe6c384),
        orange: rgb(0xffa066),
        purple: rgb(0x957fb8),
        cyan: rgb(0x7aa89f),
        ask: rgb(0xd27e99),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x957fb8),
        import: rgb(0xe46876),
        return_: rgb(0xff5d62),
        declaration: rgb(0x957fb8),
        function_keyword: rgb(0x957fb8),
        operator: rgb(0xc0a36e),
        punctuation: rgb(0x9cabca),
        tag_punctuation: rgb(0x9cabca),
        string: rgb(0x98bb6c),
        escape: rgb(0xc0a36e),
        regexp: rgb(0xc0a36e),
        number: rgb(0xd27e99),
        boolean: rgb(0xffa066),
        constant: rgb(0xffa066),
        ty: rgb(0x7aa89f),
        // Neovim links built-in types to `Special`.
        builtin_type: rgb(0x7fb4ca),
        function: rgb(0x7e9cd8),
        builtin_function: rgb(0x7fb4ca),
        macro_: rgb(0xe46876),
        identifier: FUJI_WHITE,
        variable: FUJI_WHITE,
        builtin_variable: rgb(0xe46876),
        parameter: rgb(0xb8b4d0),
        property: rgb(0xe6c384),
        key: rgb(0xe6c384),
        tag: rgb(0x7fb4ca),
        attribute: rgb(0xe6c384),
        annotation: rgb(0xffa066),
        comment: FUJI_GRAY,
        heading: rgb(0x7e9cd8),
        list_marker: rgb(0x7fb4ca),
        inserted: rgb(0x76946a),
        deleted: rgb(0xc34043),
        changed: rgb(0xdca561),
        diff_range: rgb(0x957fb8),
        invalid: rgb(0xe82424),
    },
    terminal: TerminalSpec {
        background: SUMI_INK3,
        foreground: FUJI_WHITE,
        cursor: OLD_WHITE,
        selection: WAVE_BLUE2,
        // Upstream's `term` table
        ansi: ansi([
            0x16161d, 0xc34043, 0x76946a, 0xc0a36e, 0x7e9cd8, 0x957fb8, 0x6a9589, 0xc8c093,
            0x727169, 0xe82424, 0x98bb6c, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xdcd7ba,
        ]),
    },
};

/// Kanagawa (Wave, dark).
pub static KANAGAWA: ColorScheme = build_preset(ThemeId::Kanagawa, &KANAGAWA_PALETTE);

const DRAGON_BG: Rgba = rgb(0x181616);
const DRAGON_FG: Rgba = rgb(0xc5c9c5);
const DRAGON_BLACK0: Rgba = rgb(0x0d0c0c);
const DRAGON_BLACK4: Rgba = rgb(0x282727);
const DRAGON_BLACK5: Rgba = rgb(0x393836);
const DRAGON_BLACK6: Rgba = rgb(0x625e5a);
const DRAGON_GRAY: Rgba = rgb(0xa6a69c);
const DRAGON_ASH: Rgba = rgb(0x737c73);

const DRAGON_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: DRAGON_BLACK0,
        bg: DRAGON_BG,
        // As floats and the status line: `dragonBlack1` is green beside the rest.
        panel: DRAGON_BLACK0,
        panel2: DRAGON_BLACK4,
        hover: mix(DRAGON_BLACK4, 0.50, DRAGON_BLACK5),
        // `CursorLine` and the selection of pickers. `Visual` is a wave blue, too
        // strong for whole rows.
        sel: DRAGON_BLACK5,
        border: mix(DRAGON_BLACK4, 0.80, DRAGON_BLACK5),
        edge: mix(DRAGON_BLACK5, 0.50, DRAGON_BLACK6),
        edge_hover: DRAGON_BLACK6,
    },
    text: TextRamp {
        text: DRAGON_FG,
        strong: mix(DRAGON_FG, 0.80, WHITE),
        // Upstream's `fg_dim` is yellow beside the text.
        text2: mix(DRAGON_FG, 0.55, DRAGON_GRAY),
        muted: mix(DRAGON_GRAY, 0.75, DRAGON_ASH),
        faint: DRAGON_ASH,
    },
    accents: AccentSet {
        accent: rgb(0x8ba4b0),
        red: rgb(0xc4746e),
        green: rgb(0x8a9a7b),
        yellow: rgb(0xc4b28a),
        orange: rgb(0xb6927b),
        // These three are the bright ones of the terminal table: the dull ones
        // are too near each other and the grey of drafts.
        purple: rgb(0x938aa9),
        cyan: rgb(0x7aa89f),
        ask: rgb(0x7fb4ca),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x8992a7),
        import: rgb(0xc4746e),
        return_: rgb(0xc4746e),
        declaration: rgb(0x8992a7),
        function_keyword: rgb(0x8992a7),
        operator: rgb(0xc4746e),
        punctuation: rgb(0x9e9b93),
        tag_punctuation: rgb(0x9e9b93),
        string: rgb(0x8a9a7b),
        escape: rgb(0xc4746e),
        regexp: rgb(0xc4746e),
        number: rgb(0xa292a3),
        boolean: rgb(0xb6927b),
        constant: rgb(0xb6927b),
        ty: rgb(0x8ea4a2),
        builtin_type: rgb(0x949fb5),
        function: rgb(0x8ba4b0),
        builtin_function: rgb(0x949fb5),
        macro_: rgb(0xc4746e),
        identifier: DRAGON_FG,
        variable: DRAGON_FG,
        builtin_variable: rgb(0xc4746e),
        parameter: DRAGON_GRAY,
        property: rgb(0xc4b28a),
        key: rgb(0xc4b28a),
        tag: rgb(0x949fb5),
        attribute: rgb(0xc4b28a),
        annotation: rgb(0xb6927b),
        comment: DRAGON_ASH,
        heading: rgb(0x8ba4b0),
        list_marker: rgb(0x949fb5),
        inserted: rgb(0x76946a),
        deleted: rgb(0xc34043),
        changed: rgb(0xdca561),
        diff_range: rgb(0xb6927b),
        invalid: rgb(0xe82424),
    },
    terminal: TerminalSpec {
        background: DRAGON_BG,
        foreground: DRAGON_FG,
        cursor: OLD_WHITE,
        selection: WAVE_BLUE2,
        // Upstream's `term` table
        ansi: ansi([
            0x0d0c0c, 0xc4746e, 0x8a9a7b, 0xc4b28a, 0x8ba4b0, 0xa292a3, 0x8ea4a2, 0xc8c093,
            0xa6a69c, 0xe46876, 0x87a987, 0xe6c384, 0x7fb4ca, 0x938aa9, 0x7aa89f, 0xc5c9c5,
        ]),
    },
};

const LOTUS_BG: Rgba = rgb(0xf2ecbc);
const LOTUS_FG: Rgba = rgb(0x545464);

const LOTUS_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: mix(WHITE, 0.45, LOTUS_BG),
        bg: LOTUS_BG,
        // `lotusWhite2`
        panel: rgb(0xe5ddb0),
        panel2: mix(WHITE, 0.70, LOTUS_BG),
        // `lotusWhite0`
        hover: rgb(0xd5cea3),
        // `Visual`
        sel: rgb(0xc9cbd1),
        // `WinSeparator`
        border: rgb(0xd5cea3),
        edge: mix(LOTUS_FG, 0.20, LOTUS_BG),
        edge_hover: mix(LOTUS_FG, 0.35, LOTUS_BG),
    },
    text: TextRamp {
        text: LOTUS_FG,
        // `fg_dim`
        strong: rgb(0x43436c),
        text2: mix(LOTUS_FG, 0.80, rgb(0x716e61)),
        muted: mix(LOTUS_FG, 0.30, rgb(0x716e61)),
        // `lotusGray3`
        faint: rgb(0x8a8980),
    },
    accents: AccentSet {
        accent: rgb(0x4d699b),
        red: rgb(0xc84053),
        green: rgb(0x6f894e),
        // `lotusYellow2`: `lotusYellow` is hard to tell from the green.
        yellow: rgb(0x836f4a),
        orange: rgb(0xcc6d00),
        purple: rgb(0x624c83),
        cyan: rgb(0x597b75),
        ask: rgb(0xb35b79),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x624c83),
        import: rgb(0xc84053),
        return_: rgb(0xc84053),
        declaration: rgb(0x624c83),
        function_keyword: rgb(0x624c83),
        operator: rgb(0x836f4a),
        punctuation: rgb(0x4e8ca2),
        tag_punctuation: rgb(0x4e8ca2),
        string: rgb(0x6f894e),
        escape: rgb(0x836f4a),
        regexp: rgb(0x836f4a),
        number: rgb(0xb35b79),
        boolean: rgb(0xcc6d00),
        constant: rgb(0xcc6d00),
        ty: rgb(0x597b75),
        builtin_type: rgb(0x6693bf),
        function: rgb(0x4d699b),
        builtin_function: rgb(0x6693bf),
        macro_: rgb(0xc84053),
        identifier: LOTUS_FG,
        variable: LOTUS_FG,
        builtin_variable: rgb(0xc84053),
        parameter: rgb(0x5d57a3),
        property: rgb(0x77713f),
        key: rgb(0x77713f),
        tag: rgb(0x6693bf),
        attribute: rgb(0x77713f),
        annotation: rgb(0xcc6d00),
        comment: rgb(0x8a8980),
        heading: rgb(0x4d699b),
        list_marker: rgb(0x6693bf),
        inserted: rgb(0x6e915f),
        deleted: rgb(0xd7474b),
        changed: rgb(0xde9800),
        diff_range: rgb(0xcc6d00),
        invalid: rgb(0xe82424),
    },
    terminal: TerminalSpec {
        background: LOTUS_BG,
        foreground: LOTUS_FG,
        cursor: rgb(0x43436c),
        selection: rgb(0xc9cbd1),
        // Upstream's `term` table
        ansi: ansi([
            0x1f1f28, 0xc84053, 0x6f894e, 0x77713f, 0x4d699b, 0xb35b79, 0x597b75, 0x545464,
            0x8a8980, 0xd7474b, 0x6e915f, 0x836f4a, 0x6693bf, 0x624c83, 0x5e857a, 0x43436c,
        ]),
    },
};

/// Kanagawa Dragon (dark).
pub static KANAGAWA_DRAGON: ColorScheme = build_preset(ThemeId::KanagawaDragon, &DRAGON_PALETTE);

/// Kanagawa Lotus (light).
pub static KANAGAWA_LOTUS: ColorScheme = build_preset(ThemeId::KanagawaLotus, &LOTUS_PALETTE);
