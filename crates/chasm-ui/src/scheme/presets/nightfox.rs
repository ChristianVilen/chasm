//! Nightfox and its variants (`EdenEast/nightfox.nvim`, MIT).

use chasm_config::ThemeId;
use gpui::Rgba;

use super::{
    AccentSet, BLACK, PresetPalette, SurfaceRamp, TerminalSpec, TextRamp, WHITE, ansi, build_preset,
};
use crate::scheme::{ColorScheme, SyntaxScheme, mix, rgb};

const NIGHTFOX_BG: Rgba = rgb(0x192330);
const NIGHTFOX_FG: Rgba = rgb(0xcdcecf);

const NIGHTFOX_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x0f141c),
        bg: NIGHTFOX_BG,
        // `bg0`: `NvimTreeNormal`
        panel: rgb(0x131a24),
        // `bg2`: `ColorColumn`
        panel2: rgb(0x212e3f),
        // `bg3`: `CursorLine`
        hover: rgb(0x29394f),
        // Short of `PmenuSel`, which would have secondary text lifted.
        sel: mix(rgb(0x3c5372), 0.45, rgb(0x29394f)),
        border: mix(rgb(0x29394f), 0.70, rgb(0x212e3f)),
        edge: mix(rgb(0x39506d), 0.50, rgb(0x29394f)),
        // `bg4`: `TelescopeBorder`
        edge_hover: rgb(0x39506d),
    },
    text: TextRamp {
        text: NIGHTFOX_FG,
        strong: mix(NIGHTFOX_FG, 0.80, WHITE),
        // `StatusLine`
        text2: rgb(0xaeafb0),
        // Between `StatusLine` and `LineNr`
        muted: mix(rgb(0x71839b), 0.50, rgb(0xaeafb0)),
        // `Comment`
        faint: rgb(0x738091),
    },
    accents: AccentSet {
        accent: rgb(0x719cd6),
        red: rgb(0xc94f6d),
        green: rgb(0x81b29a),
        yellow: rgb(0xdbc074),
        orange: rgb(0xf4a261),
        purple: rgb(0x9d79d6),
        cyan: rgb(0x63cdcf),
        ask: rgb(0x719cd6),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xbaa1e2),
        import: rgb(0xdc8ed9),
        return_: rgb(0xc94f6d),
        declaration: rgb(0x9d79d6),
        function_keyword: rgb(0x9d79d6),
        operator: rgb(0xaeafb0),
        punctuation: rgb(0xaeafb0),
        tag_punctuation: rgb(0x7ad5d6),
        string: rgb(0x81b29a),
        escape: rgb(0xe0c989),
        regexp: rgb(0xe0c989),
        number: rgb(0xf4a261),
        boolean: rgb(0xf4a261),
        constant: rgb(0xf6b079),
        ty: rgb(0xdbc074),
        builtin_type: rgb(0x7ad5d6),
        function: rgb(0x86abdc),
        builtin_function: rgb(0xc94f6d),
        macro_: rgb(0xc94f6d),
        identifier: rgb(0xdfdfe0),
        variable: rgb(0xdfdfe0),
        builtin_variable: rgb(0xc94f6d),
        parameter: rgb(0x7ad5d6),
        property: rgb(0x719cd6),
        key: rgb(0x719cd6),
        tag: rgb(0x9d79d6),
        attribute: rgb(0x86abdc),
        annotation: rgb(0xf6b079),
        comment: rgb(0x738091),
        heading: rgb(0x86abdc),
        list_marker: rgb(0x7ad5d6),
        inserted: rgb(0x81b29a),
        deleted: rgb(0xc94f6d),
        changed: rgb(0xdbc074),
        diff_range: rgb(0xf6b079),
        invalid: rgb(0xc94f6d),
    },
    terminal: TerminalSpec {
        background: NIGHTFOX_BG,
        foreground: NIGHTFOX_FG,
        cursor: NIGHTFOX_FG,
        selection: rgb(0x2b3b51),
        ansi: ansi([
            0x393b44, 0xc94f6d, 0x81b29a, 0xdbc074, 0x719cd6, 0x9d79d6, 0x63cdcf, 0xdfdfe0,
            0x575860, 0xd16983, 0x8ebaa4, 0xe0c989, 0x86abdc, 0xbaa1e2, 0x7ad5d6, 0xe4e4e5,
        ]),
    },
};

const CARBONFOX_BG: Rgba = rgb(0x161616);
const CARBONFOX_FG: Rgba = rgb(0xf2f4f8);

const CARBONFOX_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x090909),
        bg: CARBONFOX_BG,
        // `bg0`: `NvimTreeNormal`
        panel: rgb(0x0c0c0c),
        // `bg2`: `ColorColumn`
        panel2: rgb(0x252525),
        // Short of `CursorLine`, which is glaring on the near-black sidebar.
        hover: mix(rgb(0x353535), 0.60, rgb(0x252525)),
        // Between `CursorLine` and `PmenuSel`
        sel: mix(rgb(0x525253), 0.35, rgb(0x353535)),
        // `black`
        border: rgb(0x282828),
        // `bg3`: `CursorLine`
        edge: rgb(0x353535),
        // `bg4`: `TelescopeBorder`
        edge_hover: rgb(0x535353),
    },
    text: TextRamp {
        text: CARBONFOX_FG,
        strong: mix(CARBONFOX_FG, 0.60, WHITE),
        // `StatusLine`
        text2: rgb(0xb6b8bb),
        muted: mix(CARBONFOX_FG, 0.65, CARBONFOX_BG),
        // `Comment`
        faint: rgb(0x6e6f70),
    },
    accents: AccentSet {
        accent: rgb(0x78a9ff),
        red: rgb(0xee5396),
        green: rgb(0x25be6a),
        // Upstream's `yellow` is this teal; no yellow or orange is in it.
        yellow: rgb(0x08bdba),
        // `pink.bright`, further from red than `pink`; upstream's `orange` is
        // a second teal.
        orange: rgb(0xff91c1),
        purple: rgb(0xbe95ff),
        // Upstream's `orange`: its `cyan` is close to the blue of `ask`.
        cyan: rgb(0x3ddbd9),
        ask: rgb(0x78a9ff),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xc8a5ff),
        import: rgb(0xff91c1),
        return_: rgb(0xee5396),
        declaration: rgb(0xbe95ff),
        function_keyword: rgb(0xbe95ff),
        operator: rgb(0xb6b8bb),
        punctuation: rgb(0xb6b8bb),
        tag_punctuation: rgb(0x52bdff),
        string: rgb(0x25be6a),
        escape: rgb(0x2dc7c4),
        regexp: rgb(0x2dc7c4),
        number: rgb(0x3ddbd9),
        boolean: rgb(0x3ddbd9),
        constant: rgb(0x5ae0df),
        ty: rgb(0x08bdba),
        builtin_type: rgb(0x52bdff),
        function: rgb(0x8cb6ff),
        builtin_function: rgb(0xee5396),
        macro_: rgb(0xee5396),
        identifier: rgb(0xdfdfe0),
        variable: rgb(0xdfdfe0),
        builtin_variable: rgb(0xee5396),
        parameter: rgb(0x52bdff),
        property: rgb(0x78a9ff),
        key: rgb(0x78a9ff),
        tag: rgb(0xbe95ff),
        attribute: rgb(0x8cb6ff),
        annotation: rgb(0x5ae0df),
        comment: rgb(0x6e6f70),
        heading: rgb(0x8cb6ff),
        list_marker: rgb(0x52bdff),
        inserted: rgb(0x25be6a),
        deleted: rgb(0xee5396),
        changed: rgb(0x08bdba),
        diff_range: rgb(0x5ae0df),
        invalid: rgb(0xee5396),
    },
    terminal: TerminalSpec {
        background: CARBONFOX_BG,
        foreground: CARBONFOX_FG,
        cursor: CARBONFOX_FG,
        selection: rgb(0x2a2a2a),
        ansi: ansi([
            0x282828, 0xee5396, 0x25be6a, 0x08bdba, 0x78a9ff, 0xbe95ff, 0x33b1ff, 0xdfdfe0,
            0x484848, 0xf16da6, 0x46c880, 0x2dc7c4, 0x8cb6ff, 0xc8a5ff, 0x52bdff, 0xe4e4e5,
        ]),
    },
};

const DUSKFOX_BG: Rgba = rgb(0x232136);
const DUSKFOX_FG: Rgba = rgb(0xe0def4);

const DUSKFOX_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x14121e),
        bg: DUSKFOX_BG,
        // `bg0`: `NvimTreeNormal`
        panel: rgb(0x191726),
        // `bg2`: `ColorColumn`
        panel2: rgb(0x2d2a45),
        // `bg3`: `CursorLine`
        hover: rgb(0x373354),
        // `Visual`
        sel: rgb(0x433c59),
        border: mix(rgb(0x373354), 0.70, rgb(0x2d2a45)),
        edge: mix(rgb(0x4b4673), 0.50, rgb(0x373354)),
        // `bg4`: `TelescopeBorder`
        edge_hover: rgb(0x4b4673),
    },
    text: TextRamp {
        text: DUSKFOX_FG,
        strong: mix(DUSKFOX_FG, 0.80, WHITE),
        // `StatusLine`
        text2: rgb(0xcdcbe0),
        muted: mix(DUSKFOX_FG, 0.70, DUSKFOX_BG),
        // `Comment`
        faint: rgb(0x817c9c),
    },
    accents: AccentSet {
        accent: rgb(0x569fba),
        red: rgb(0xeb6f92),
        green: rgb(0xa3be8c),
        yellow: rgb(0xf6c177),
        orange: rgb(0xea9a97),
        purple: rgb(0xc4a7e7),
        cyan: rgb(0x9ccfd8),
        ask: rgb(0x569fba),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xccb1ed),
        import: rgb(0xf0a6cc),
        return_: rgb(0xeb6f92),
        declaration: rgb(0xc4a7e7),
        function_keyword: rgb(0xc4a7e7),
        operator: rgb(0xcdcbe0),
        punctuation: rgb(0xcdcbe0),
        tag_punctuation: rgb(0xa6dae3),
        string: rgb(0xa3be8c),
        escape: rgb(0xf9cb8c),
        regexp: rgb(0xf9cb8c),
        number: rgb(0xea9a97),
        boolean: rgb(0xea9a97),
        constant: rgb(0xf0a4a2),
        ty: rgb(0xf6c177),
        builtin_type: rgb(0xa6dae3),
        function: rgb(0x65b1cd),
        builtin_function: rgb(0xeb6f92),
        macro_: rgb(0xeb6f92),
        identifier: DUSKFOX_FG,
        variable: DUSKFOX_FG,
        builtin_variable: rgb(0xeb6f92),
        parameter: rgb(0xa6dae3),
        property: rgb(0x569fba),
        key: rgb(0x569fba),
        tag: rgb(0xc4a7e7),
        attribute: rgb(0x65b1cd),
        annotation: rgb(0xf0a4a2),
        comment: rgb(0x817c9c),
        heading: rgb(0x65b1cd),
        list_marker: rgb(0xa6dae3),
        inserted: rgb(0xa3be8c),
        deleted: rgb(0xeb6f92),
        changed: rgb(0xf6c177),
        diff_range: rgb(0xf0a4a2),
        invalid: rgb(0xeb6f92),
    },
    terminal: TerminalSpec {
        background: DUSKFOX_BG,
        foreground: DUSKFOX_FG,
        cursor: DUSKFOX_FG,
        selection: rgb(0x433c59),
        ansi: ansi([
            0x393552, 0xeb6f92, 0xa3be8c, 0xf6c177, 0x569fba, 0xc4a7e7, 0x9ccfd8, 0xe0def4,
            0x47407d, 0xf083a2, 0xb1d196, 0xf9cb8c, 0x65b1cd, 0xccb1ed, 0xa6dae3, 0xe2e0f7,
        ]),
    },
};

const TERAFOX_BG: Rgba = rgb(0x152528);
const TERAFOX_FG: Rgba = rgb(0xe6eaea);

const TERAFOX_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        well: rgb(0x0c1617),
        bg: TERAFOX_BG,
        // `bg0`: `NvimTreeNormal`
        panel: rgb(0x0f1c1e),
        // `bg2`: `ColorColumn`
        panel2: rgb(0x1d3337),
        // `bg3`: `CursorLine`
        hover: rgb(0x254147),
        // Between `CursorLine` and `PmenuSel`, which is glaring on a sidebar.
        sel: mix(rgb(0x425e5e), 0.40, rgb(0x254147)),
        border: mix(rgb(0x254147), 0.70, rgb(0x1d3337)),
        edge: mix(rgb(0x2d4f56), 0.50, rgb(0x254147)),
        // `bg4`: `TelescopeBorder`
        edge_hover: rgb(0x2d4f56),
    },
    text: TextRamp {
        text: TERAFOX_FG,
        strong: mix(TERAFOX_FG, 0.80, WHITE),
        // `StatusLine`
        text2: rgb(0xcbd9d8),
        muted: mix(TERAFOX_FG, 0.70, TERAFOX_BG),
        // `Comment`
        faint: rgb(0x6d7f8b),
    },
    accents: AccentSet {
        accent: rgb(0x5a93aa),
        red: rgb(0xe85c51),
        green: rgb(0x7aa4a1),
        // `yellow.bright`: `yellow` is close to `orange`.
        yellow: rgb(0xfdb292),
        orange: rgb(0xff8349),
        purple: rgb(0xad5c7c),
        cyan: rgb(0xa1cdd8),
        ask: rgb(0x5a93aa),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0xb97490),
        import: rgb(0xd38d97),
        return_: rgb(0xe85c51),
        declaration: rgb(0xad5c7c),
        function_keyword: rgb(0xad5c7c),
        operator: rgb(0xcbd9d8),
        punctuation: rgb(0xcbd9d8),
        tag_punctuation: rgb(0xafd4de),
        string: rgb(0x7aa4a1),
        escape: rgb(0xfdb292),
        regexp: rgb(0xfdb292),
        number: rgb(0xff8349),
        boolean: rgb(0xff8349),
        constant: rgb(0xff9664),
        ty: rgb(0xfda47f),
        builtin_type: rgb(0xafd4de),
        function: rgb(0x73a3b7),
        builtin_function: rgb(0xe85c51),
        macro_: rgb(0xe85c51),
        identifier: rgb(0xebebeb),
        variable: rgb(0xebebeb),
        builtin_variable: rgb(0xe85c51),
        parameter: rgb(0xafd4de),
        property: rgb(0x5a93aa),
        key: rgb(0x5a93aa),
        tag: rgb(0xad5c7c),
        attribute: rgb(0x73a3b7),
        annotation: rgb(0xff9664),
        comment: rgb(0x6d7f8b),
        heading: rgb(0x73a3b7),
        list_marker: rgb(0xafd4de),
        inserted: rgb(0x7aa4a1),
        deleted: rgb(0xe85c51),
        changed: rgb(0xfda47f),
        diff_range: rgb(0xff9664),
        invalid: rgb(0xe85c51),
    },
    terminal: TerminalSpec {
        background: TERAFOX_BG,
        foreground: TERAFOX_FG,
        cursor: TERAFOX_FG,
        selection: rgb(0x293e40),
        ansi: ansi([
            0x2f3239, 0xe85c51, 0x7aa4a1, 0xfda47f, 0x5a93aa, 0xad5c7c, 0xa1cdd8, 0xebebeb,
            0x4e5157, 0xeb746b, 0x8eb2af, 0xfdb292, 0x73a3b7, 0xb97490, 0xafd4de, 0xeeeeee,
        ]),
    },
};

const DAWNFOX_BG: Rgba = rgb(0xfaf4ed);
const DAWNFOX_FG: Rgba = rgb(0x575279);

const DAWNFOX_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Lighter than anything upstream has: its colours need the least
        // darkening to read on it.
        well: rgb(0xfcfaf6),
        bg: DAWNFOX_BG,
        // Halfway to `NvimTreeNormal`, on which code would darken further.
        panel: mix(rgb(0xebe5df), 0.50, DAWNFOX_BG),
        panel2: rgb(0xfefcfa),
        // `CursorLine`
        hover: rgb(0xebdfe4),
        // `Visual`
        sel: rgb(0xd0d8d8),
        border: mix(rgb(0xbdbfc9), 0.40, DAWNFOX_BG),
        edge: mix(rgb(0xbdbfc9), 0.70, DAWNFOX_BG),
        // `LineNr`
        edge_hover: rgb(0xa8a3b3),
    },
    text: TextRamp {
        text: DAWNFOX_FG,
        strong: mix(DAWNFOX_FG, 0.80, BLACK),
        // `StatusLine`
        text2: rgb(0x625c87),
        // `Comment`, darkened: greyer than `purple`, which text of the
        // foreground's hue would look like.
        muted: mix(rgb(0x9893a5), 0.70, BLACK),
        // `Comment`
        faint: rgb(0x9893a5),
    },
    accents: AccentSet {
        accent: rgb(0x286983),
        red: rgb(0xb4637a),
        green: rgb(0x618774),
        yellow: rgb(0xea9d34),
        // `orange`, made less pink: darkened to be read it looks like red.
        orange: mix(rgb(0xd7827e), 0.80, rgb(0xea9d34)),
        // `magenta.bright`, further from muted text than `magenta`
        purple: rgb(0x9a80b9),
        // Upstream's `blue`: its `cyan` is close to `green` once readable.
        cyan: rgb(0x286983),
        // `pink.dim`, as `blue` is taken
        ask: rgb(0xc9709e),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x816b9a),
        import: rgb(0xc9709e),
        return_: rgb(0xb4637a),
        declaration: rgb(0x907aa9),
        function_keyword: rgb(0x907aa9),
        operator: rgb(0x625c87),
        punctuation: rgb(0x625c87),
        tag_punctuation: rgb(0x50848c),
        string: rgb(0x618774),
        escape: rgb(0xdd9024),
        regexp: rgb(0xdd9024),
        number: rgb(0xd7827e),
        boolean: rgb(0xd7827e),
        constant: rgb(0xca6e69),
        ty: rgb(0xea9d34),
        builtin_type: rgb(0x50848c),
        function: rgb(0x295e73),
        builtin_function: rgb(0xb4637a),
        macro_: rgb(0xb4637a),
        identifier: DAWNFOX_FG,
        variable: DAWNFOX_FG,
        builtin_variable: rgb(0xb4637a),
        parameter: rgb(0x50848c),
        property: rgb(0x286983),
        key: rgb(0x286983),
        tag: rgb(0x907aa9),
        attribute: rgb(0x295e73),
        annotation: rgb(0xca6e69),
        comment: rgb(0x9893a5),
        heading: rgb(0x295e73),
        list_marker: rgb(0x50848c),
        inserted: rgb(0x618774),
        deleted: rgb(0xb4637a),
        changed: rgb(0xea9d34),
        diff_range: rgb(0xca6e69),
        invalid: rgb(0xb4637a),
    },
    terminal: TerminalSpec {
        background: DAWNFOX_BG,
        foreground: DAWNFOX_FG,
        cursor: DAWNFOX_FG,
        selection: rgb(0xd0d8d8),
        ansi: ansi([
            0x575279, 0xb4637a, 0x618774, 0xea9d34, 0x286983, 0x907aa9, 0x56949f, 0xe5e9f0,
            0x5f5695, 0xc26d85, 0x629f81, 0xeea846, 0x2d81a3, 0x9a80b9, 0x5ca7b4, 0xe6ebf3,
        ]),
    },
};

const DAYFOX_BG: Rgba = rgb(0xf6f2ee);
const DAYFOX_FG: Rgba = rgb(0x3d2b5a);

const DAYFOX_PALETTE: PresetPalette = PresetPalette {
    surfaces: SurfaceRamp {
        // Lighter than anything upstream has: its colours need the least
        // darkening to read on it.
        well: rgb(0xfbf8f6),
        bg: DAYFOX_BG,
        // Halfway to `NvimTreeNormal`, on which code would darken.
        panel: mix(rgb(0xe4dcd4), 0.50, DAYFOX_BG),
        panel2: rgb(0xfcfbfa),
        // `NvimTreeNormal`
        hover: rgb(0xe4dcd4),
        // `PmenuSel`, softened: in full it is glaring on a sidebar.
        sel: mix(rgb(0xa4c1c2), 0.50, DAYFOX_BG),
        border: mix(rgb(0xaab0ad), 0.35, DAYFOX_BG),
        edge: mix(rgb(0xaab0ad), 0.60, DAYFOX_BG),
        // `TelescopeBorder`
        edge_hover: rgb(0xaab0ad),
    },
    text: TextRamp {
        text: DAYFOX_FG,
        strong: mix(DAYFOX_FG, 0.80, BLACK),
        // `StatusLine`
        text2: rgb(0x643f61),
        // `StatusLineNC`
        muted: rgb(0x824d5b),
        // `Comment`
        faint: rgb(0x837a72),
    },
    accents: AccentSet {
        accent: rgb(0x2848a9),
        red: rgb(0xa5222f),
        green: rgb(0x396847),
        // `yellow` towards `green`: alone it is a burnt orange, and stands in
        // for `orange` below, which upstream has as a dull rose.
        yellow: mix(rgb(0xac5402), 0.60, rgb(0x396847)),
        orange: rgb(0xac5402),
        purple: rgb(0x6e33ce),
        cyan: rgb(0x287980),
        ask: rgb(0x2848a9),
    },
    syntax: SyntaxScheme {
        keyword: rgb(0x5e2baf),
        import: rgb(0x8b369a),
        return_: rgb(0xa5222f),
        declaration: rgb(0x6e33ce),
        function_keyword: rgb(0x6e33ce),
        operator: rgb(0x643f61),
        punctuation: rgb(0x643f61),
        tag_punctuation: rgb(0x22676d),
        string: rgb(0x396847),
        escape: rgb(0x924702),
        regexp: rgb(0x924702),
        number: rgb(0x955f61),
        boolean: rgb(0x955f61),
        constant: rgb(0x7f5152),
        ty: rgb(0xac5402),
        builtin_type: rgb(0x22676d),
        function: rgb(0x223d90),
        builtin_function: rgb(0xa5222f),
        macro_: rgb(0xa5222f),
        identifier: rgb(0x352c24),
        variable: rgb(0x352c24),
        builtin_variable: rgb(0xa5222f),
        parameter: rgb(0x22676d),
        property: rgb(0x2848a9),
        key: rgb(0x2848a9),
        tag: rgb(0x6e33ce),
        attribute: rgb(0x223d90),
        annotation: rgb(0x7f5152),
        comment: rgb(0x837a72),
        heading: rgb(0x223d90),
        list_marker: rgb(0x22676d),
        inserted: rgb(0x396847),
        deleted: rgb(0xa5222f),
        changed: rgb(0xac5402),
        diff_range: rgb(0x7f5152),
        invalid: rgb(0xa5222f),
    },
    terminal: TerminalSpec {
        background: DAYFOX_BG,
        foreground: DAYFOX_FG,
        cursor: DAYFOX_FG,
        selection: rgb(0xe7d2be),
        ansi: ansi([
            0x352c24, 0xa5222f, 0x396847, 0xac5402, 0x2848a9, 0x6e33ce, 0x287980, 0xf2e9e1,
            0x534c45, 0xb3434e, 0x577f63, 0xb86e28, 0x4863b6, 0x8452d5, 0x488d93, 0xf4ece6,
        ]),
    },
};

/// Nightfox (dark).
pub static NIGHTFOX: ColorScheme = build_preset(ThemeId::Nightfox, &NIGHTFOX_PALETTE);

/// Carbonfox (dark).
pub static CARBONFOX: ColorScheme = build_preset(ThemeId::Carbonfox, &CARBONFOX_PALETTE);

/// Duskfox (dark).
pub static DUSKFOX: ColorScheme = build_preset(ThemeId::Duskfox, &DUSKFOX_PALETTE);

/// Terafox (dark).
pub static TERAFOX: ColorScheme = build_preset(ThemeId::Terafox, &TERAFOX_PALETTE);

/// Dawnfox (light).
pub static DAWNFOX: ColorScheme = build_preset(ThemeId::Dawnfox, &DAWNFOX_PALETTE);

/// Dayfox (light).
pub static DAYFOX: ColorScheme = build_preset(ThemeId::Dayfox, &DAYFOX_PALETTE);
