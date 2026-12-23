//! Schemes derived from the user's theme files, which give eight colours
//! and as many more as they like. The surfaces and text levels between a file's
//! background and foreground are mixed in the amounts typical of the
//! built-in themes, and [`build_preset`] then makes the scheme as it does
//! theirs, moving colours that would be hard to read.

use std::collections::HashMap;
use std::sync::Mutex;

use chasm_config::{CustomTheme, Rgb, SYNTAX_ROLES, ThemeId};
use gpui::Rgba;

use super::contrast::{ensure_readable, luminance};
use super::presets::{
    AccentSet, BLACK, MIN_PRIMARY_TEXT_CONTRAST, PresetPalette, SurfaceRamp, TerminalSpec,
    TextRamp, WHITE, build_preset,
};
use super::{ColorScheme, SyntaxScheme, mix, rgba_to_bytes};

/// The least contrast of a derived ANSI colour with the terminal's
/// background. One the file gives is drawn as given.
const MIN_ANSI_CONTRAST: f64 = 3.;

/// `theme`'s scheme, built once and kept, as `theme` itself is.
pub(super) fn scheme(theme: &'static CustomTheme) -> &'static ColorScheme {
    static SCHEMES: Mutex<Option<HashMap<&'static CustomTheme, &'static ColorScheme>>> =
        Mutex::new(None);
    let mut schemes = SCHEMES.lock().unwrap_or_else(|e| e.into_inner());
    schemes
        .get_or_insert_default()
        .entry(theme)
        .or_insert_with(|| Box::leak(Box::new(derive(theme))))
}

fn opaque([r, g, b]: Rgb) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: 1.,
    }
}

pub(super) fn derive(theme: &'static CustomTheme) -> ColorScheme {
    let c = &theme.colors;
    let [bg, fg] = [c.background, c.foreground].map(opaque);
    let [accent, red, green] = [c.accent, c.red, c.green].map(opaque);
    let [yellow, purple, cyan] = [c.yellow, c.purple, c.cyan].map(opaque);
    let pole = if theme.dark { WHITE } else { BLACK };
    // `t` of the way from the background to the foreground.
    let up = |t: f32| mix(fg, t, bg);
    let panel = c.panel.map(opaque);
    let surfaces = if theme.dark {
        // A background with nothing darker to go to has its panels lighter.
        let deepest = bg.r.max(bg.g).max(bg.b) < NEAR_POLE;
        SurfaceRamp {
            well: if deepest {
                up(0.05)
            } else {
                mix(bg, 0.74, BLACK)
            },
            bg,
            panel: panel.unwrap_or(if deepest {
                up(0.03)
            } else {
                mix(bg, 0.86, BLACK)
            }),
            panel2: up(0.07),
            hover: up(0.11),
            sel: up(0.16),
            border: up(0.13),
            edge: up(0.20),
            edge_hover: up(0.33),
        }
    } else {
        // Likewise menus, on a background with nothing lighter to go to.
        let lightest = bg.r.min(bg.g).min(bg.b) > 1. - NEAR_POLE;
        SurfaceRamp {
            well: up(0.11),
            bg,
            panel: panel.unwrap_or(up(0.06)),
            panel2: if lightest {
                up(0.02)
            } else {
                mix(WHITE, 0.72, bg)
            },
            hover: up(0.04),
            sel: up(0.14),
            border: up(0.18),
            edge: up(0.31),
            edge_hover: up(0.50),
        }
    };
    let given = |color: Option<Rgb>, derived: Rgba| color.map_or(derived, opaque);
    let surfaces = SurfaceRamp {
        panel2: given(c.raised, surfaces.panel2),
        hover: given(c.hover, surfaces.hover),
        sel: given(c.selected, surfaces.sel),
        border: given(c.border, surfaces.border),
        ..surfaces
    };
    let (text2, muted, faint) = if theme.dark {
        (0.87, 0.65, 0.57)
    } else {
        (0.92, 0.84, 0.81)
    };
    // Raised first, so that what is mixed from it stays stronger.
    let text = {
        let s = &surfaces;
        let on = [s.bg, s.panel, s.panel2, s.hover, s.sel];
        ensure_readable(fg, &on, theme.dark, MIN_PRIMARY_TEXT_CONTRAST)
    };
    let orange = given(c.orange, mix(red, 0.5, yellow));
    let muted = given(c.muted, up(muted));
    let palette = PresetPalette {
        surfaces,
        text: TextRamp {
            text,
            strong: mix(text, 0.80, pole),
            text2: up(text2),
            muted,
            faint: up(faint),
        },
        accents: AccentSet {
            accent,
            red,
            green,
            yellow,
            orange,
            purple,
            cyan,
            ask: c.question.map_or(mix(accent, 0.5, purple), opaque),
        },
        syntax: syntax(theme, orange, up(text2), muted, up(faint)),
        terminal: terminal(theme, pole),
    };
    let scheme = build_preset(ThemeId::Custom(theme), &palette);
    ColorScheme {
        // Dark enough to dim a page, even from a background that is barely
        // dark itself.
        annotate_veil: if luminance(scheme.annotate_veil) < 0.05 {
            scheme.annotate_veil
        } else {
            mix(scheme.annotate_veil, 0.35, BLACK)
        },
        ..scheme
    }
}

/// Code's colours: those the file gives, and for a role that is a kind of
/// another the file gives, that one's.
fn syntax(
    theme: &CustomTheme,
    orange: Rgba,
    text2: Rgba,
    muted: Rgba,
    faint: Rgba,
) -> SyntaxScheme {
    let c = &theme.colors;
    let given = |role: &str| {
        debug_assert!(SYNTAX_ROLES.contains(&role), "{role}");
        c.syntax.get(role).copied().map(opaque)
    };
    let or = |role: &str, color: Rgba| given(role).unwrap_or(color);
    let text = opaque(c.foreground);
    let [accent, red, green] = [c.accent, c.red, c.green].map(opaque);
    let [yellow, purple, cyan] = [c.yellow, c.purple, c.cyan].map(opaque);
    let keyword = or("keyword", purple);
    let declaration = or("declaration", keyword);
    let punctuation = or("punctuation", muted);
    let string = or("string", green);
    let escape = or("escape", cyan);
    let number = or("number", orange);
    let constant = or("constant", number);
    let ty = or("type", yellow);
    let function = or("function", accent);
    let builtin_function = or("builtin_function", function);
    let attribute = or("attribute", orange);
    let property = or("property", text);
    let tag = or("tag", red);
    SyntaxScheme {
        keyword,
        import: or("import", keyword),
        return_: or("return", keyword),
        declaration,
        function_keyword: or("function_keyword", declaration),
        operator: or("operator", text2),
        punctuation,
        tag_punctuation: or("tag_punctuation", punctuation),
        string,
        escape,
        regexp: or("regexp", escape),
        number,
        boolean: or("boolean", constant),
        constant,
        ty,
        builtin_type: or("builtin_type", ty),
        function,
        builtin_function,
        macro_: or("macro", builtin_function),
        identifier: or("identifier", text),
        variable: or("variable", text),
        builtin_variable: or("builtin_variable", red),
        parameter: or("parameter", text),
        property,
        key: or("key", given("property").unwrap_or(accent)),
        tag,
        attribute,
        annotation: or("annotation", attribute),
        comment: or("comment", faint),
        heading: or("heading", accent),
        list_marker: or("list_marker", cyan),
        inserted: or("inserted", green),
        deleted: or("deleted", red),
        changed: or("changed", yellow),
        diff_range: or("diff_range", purple),
        invalid: or("invalid", red),
    }
}

/// How near black or white, by channel, a background leaves no room for
/// another surface beyond it.
const NEAR_POLE: f32 = 0.06;

fn terminal(theme: &CustomTheme, pole: Rgba) -> TerminalSpec {
    let c = &theme.colors;
    let t = &c.terminal;
    let background = opaque(t.background.unwrap_or(c.background));
    let foreground = opaque(t.foreground.unwrap_or(c.foreground));
    let up = |amount: f32| mix(foreground, amount, background);
    let hue =
        |color: Rgb| ensure_readable(opaque(color), &[background], theme.dark, MIN_ANSI_CONTRAST);
    let hues = [c.red, c.green, c.yellow, c.accent, c.purple, c.cyan].map(hue);
    // Black, white and their bright forms, which light themes draw as
    // shades of their dark text.
    let greys = if theme.dark {
        [0.15, 0.85, 0.35, 1.]
    } else {
        [0.90, 0.55, 0.70, 0.45]
    };
    let [black, white, bright_black, bright_white] = greys.map(up);
    let mut derived = [black; 16];
    for (i, hue) in hues.into_iter().enumerate() {
        derived[i + 1] = hue;
        derived[i + 9] = mix(hue, 0.85, pole);
    }
    (derived[7], derived[8], derived[15]) = (white, bright_black, bright_white);
    let mut ansi = derived.map(rgba_to_bytes);
    for (slot, given) in ansi.iter_mut().zip(t.ansi) {
        *slot = given.unwrap_or(*slot);
    }
    TerminalSpec {
        background,
        foreground,
        cursor: t.cursor.map_or(foreground, opaque),
        selection: (t.selection).map_or(mix(opaque(c.accent), 0.30, background), opaque),
        ansi,
    }
}
