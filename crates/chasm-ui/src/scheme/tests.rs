use chasm_config::ThemeId;
use gpui::{Hsla, Rgba};

use super::catppuccin::{
    CatppuccinPalette, FRAPPE_PALETTE, LATTE_PALETTE, MACCHIATO_PALETTE, MOCHA_PALETTE,
};
use super::contrast::{self, SRGB_LUT};
use super::{ColorScheme, DEFAULT, FRAPPE, LATTE, MACCHIATO, MOCHA, get, mix, rgba_to_bytes};
use crate::tokens::color;

fn bits(c: Rgba) -> [u32; 4] {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
}

fn golden_rgba(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 24) & 0xff) as f32 / 255.,
        g: ((hex >> 16) & 0xff) as f32 / 255.,
        b: ((hex >> 8) & 0xff) as f32 / 255.,
        a: (hex & 0xff) as f32 / 255.,
    }
}

fn golden_rgb(hex: u32) -> Rgba {
    golden_rgba((hex << 8) | 0xff)
}

fn golden_alpha(hex: u32, a: f32) -> Rgba {
    Rgba {
        a,
        ..golden_rgb(hex)
    }
}

fn srgb_channel(c: f32) -> f64 {
    let c = f64::from(c.clamp(0., 1.));
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(c: Rgba) -> f64 {
    0.2126 * srgb_channel(c.r) + 0.7152 * srgb_channel(c.g) + 0.0722 * srgb_channel(c.b)
}

fn composite_over(fg: Rgba, bg: Rgba) -> Rgba {
    let a = fg.a.clamp(0., 1.);
    Rgba {
        r: fg.r * a + bg.r * (1. - a),
        g: fg.g * a + bg.g * (1. - a),
        b: fg.b * a + bg.b * (1. - a),
        a: 1.,
    }
}

fn contrast(fg: Rgba, bg: Rgba) -> f64 {
    let fg = if fg.a < 1. {
        composite_over(fg, bg)
    } else {
        fg
    };
    let l1 = luminance(fg);
    let l2 = luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn bytes_to_rgba([r, g, b]: [u8; 3]) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.,
        g: f32::from(g) / 255.,
        b: f32::from(b) / 255.,
        a: 1.,
    }
}

#[test]
fn default_scheme_matches_legacy_tokens_bit_for_bit() {
    color::with_scheme(ThemeId::Default, || {
        assert_eq!(DEFAULT.id, ThemeId::Default);
        assert!(DEFAULT.is_dark);

        let token_pairs: &[(&str, Rgba, Rgba)] = &[
            ("bg", color::bg(), golden_rgb(0x131417)),
            ("panel", color::panel(), golden_rgb(0x191a1e)),
            ("panel_low", color::panel_low(), golden_rgb(0x16171b)),
            ("panel2", color::panel2(), golden_rgb(0x202227)),
            ("hover", color::hover(), golden_rgb(0x25272d)),
            ("sel", color::sel(), golden_rgb(0x2b2e36)),
            ("border", color::border(), golden_rgb(0x2b2d33)),
            ("edge", color::edge(), golden_rgb(0x3a3d46)),
            ("edge_hover", color::edge_hover(), golden_rgb(0x484c57)),
            ("ring", color::ring(), golden_alpha(0x7aa2f7, 0.22)),
            ("stripe", color::stripe(), golden_rgb(0x3a3d45)),
            ("text", color::text(), golden_rgb(0xd9dbe0)),
            ("text2", color::text2(), golden_rgb(0xb4b7bf)),
            ("image_canvas", color::image_canvas(), golden_rgb(0xffffff)),
            ("strong", color::strong(), golden_rgb(0xeceef2)),
            ("soft", color::soft(), golden_rgb(0xb6bac3)),
            ("muted", color::muted(), golden_rgb(0x8d919b)),
            ("faint", color::faint(), golden_rgb(0x767a84)),
            ("run", color::run(), golden_rgb(0x6fcf97)),
            ("wait", color::wait(), golden_rgb(0xf2b155)),
            ("fail", color::fail(), golden_rgb(0xef6b73)),
            ("hot", color::hot(), golden_rgb(0xff8a5c)),
            ("merged", color::merged(), golden_rgb(0xb48ef0)),
            ("draft", color::draft(), golden_rgb(0x8d919b)),
            ("done", color::done(), golden_rgb(0xb5d86b)),
            ("accent", color::accent(), golden_rgb(0x7aa2f7)),
            ("on_accent", color::on_accent(), golden_rgb(0x0e1014)),
            ("ask", color::ask(), golden_rgb(0xa3adff)),
            ("well", color::well(), golden_rgb(0x0f1013)),
            ("terminal_bg", color::terminal_bg(), golden_rgb(0x0f1013)),
            ("claude", color::claude(), golden_rgb(0xd97757)),
            ("diff_added", color::diff_added(), golden_rgb(0xa8e0bf)),
            ("diff_removed", color::diff_removed(), golden_rgb(0xf0a3a8)),
            ("wash", color::wash(), golden_rgba(0xffffff12)),
            ("wash_dark", color::wash_dark(), golden_rgba(0x00000021)),
            ("popup_scrim", color::popup_scrim(), golden_rgba(0x00000052)),
            ("modal_scrim", color::modal_scrim(), golden_rgba(0x05060894)),
            (
                "lightbox_scrim",
                color::lightbox_scrim(),
                golden_rgba(0x050608d9),
            ),
            ("shadow", color::shadow(), golden_rgba(0x00000080)),
            ("scroll_edge", color::scroll_edge(), golden_rgba(0x00000066)),
            (
                "annotate_veil",
                color::annotate_veil(),
                golden_rgb(0x0f1013),
            ),
            (
                "modal_ring",
                color::shadows::modal_ring(),
                golden_alpha(0x000000, 0.55),
            ),
            (
                "modal_shadow",
                color::shadows::modal_shadow(),
                golden_alpha(0x000000, 0.60),
            ),
            (
                "popup_ring",
                color::shadows::popup_ring(),
                golden_alpha(0x000000, 0.50),
            ),
            (
                "popup_shadow",
                color::shadows::popup_shadow(),
                golden_alpha(0x000000, 0.55),
            ),
            (
                "float_shadow",
                color::shadows::float_shadow(),
                golden_alpha(0x000000, 0.50),
            ),
            (
                "quote_shadow",
                color::shadows::quote_shadow(),
                golden_alpha(0x000000, 0.45),
            ),
            // Syntax
            (
                "syntax::keyword",
                color::syntax::keyword(),
                golden_rgb(0xc3a1f2),
            ),
            (
                "syntax::string",
                color::syntax::string(),
                golden_rgb(0xa8d48e),
            ),
            (
                "syntax::number",
                color::syntax::number(),
                golden_rgb(0xf0a774),
            ),
            ("syntax::ty", color::syntax::ty(), golden_rgb(0x7fcdd8)),
            (
                "syntax::function",
                color::syntax::function(),
                golden_rgb(0x8fb1f9),
            ),
            (
                "syntax::comment",
                color::syntax::comment(),
                golden_rgb(0x767a84),
            ),
            (
                "syntax::variable",
                color::syntax::variable(),
                golden_rgb(0x7fcdd8),
            ),
            ("syntax::tag", color::syntax::tag(), golden_rgb(0x7fcdd8)),
            (
                "syntax::heading",
                color::syntax::heading(),
                golden_rgb(0x1f6feb),
            ),
            (
                "syntax::list_marker",
                color::syntax::list_marker(),
                golden_rgb(0xf2cc60),
            ),
            (
                "syntax::inserted",
                color::syntax::inserted(),
                golden_rgb(0xaff5b4),
            ),
            (
                "syntax::deleted",
                color::syntax::deleted(),
                golden_rgb(0xffdcd7),
            ),
            (
                "syntax::changed",
                color::syntax::changed(),
                golden_rgb(0xffdfb6),
            ),
            (
                "syntax::diff_range",
                color::syntax::diff_range(),
                golden_rgb(0xd2a8ff),
            ),
            (
                "syntax::invalid",
                color::syntax::invalid(),
                golden_rgb(0xf85149),
            ),
            // Markup
            (
                "markup::checkbox_checked",
                color::markup::checkbox_checked(),
                golden_rgb(0x4493f8),
            ),
            (
                "markup::checkbox_check",
                color::markup::checkbox_check(),
                golden_rgb(0xffffff),
            ),
            (
                "markup::checkbox_unchecked_bg",
                color::markup::checkbox_unchecked_bg(),
                golden_rgb(0x3b3b3b),
            ),
            (
                "markup::checkbox_unchecked_border",
                color::markup::checkbox_unchecked_border(),
                golden_rgb(0x858585),
            ),
            (
                "markup::alert_note",
                color::markup::alert_note(),
                golden_rgb(0x4493f8),
            ),
            (
                "markup::alert_tip",
                color::markup::alert_tip(),
                golden_rgb(0x3fb950),
            ),
            (
                "markup::alert_important",
                color::markup::alert_important(),
                golden_rgb(0xab7df8),
            ),
            (
                "markup::alert_warning",
                color::markup::alert_warning(),
                golden_rgb(0xd29922),
            ),
            (
                "markup::alert_caution",
                color::markup::alert_caution(),
                golden_rgb(0xf85149),
            ),
        ];

        for &(name, actual, expected) in token_pairs {
            assert_eq!(bits(actual), bits(expected), "mismatch on DEFAULT.{name}");
        }

        // Byte-encoded shadow (128/255) stays distinct from float 0.50 popup_ring.
        assert_ne!(
            color::shadow().a.to_bits(),
            color::shadows::popup_ring().a.to_bits()
        );

        // Highlights, Palette, and find_bar parity.
        let p = crate::theme::Palette::current();
        assert_eq!(p.faint, Hsla::from(golden_rgb(0x767a84)));
        assert_eq!(p.accent, Hsla::from(golden_rgb(0x7aa2f7)));
        assert_eq!(p.editor_text, Hsla::from(golden_rgb(0xd9dbe0)));
        assert_eq!(p.selection, Hsla::from(golden_alpha(0x7aa2f7, 0.35)));
        assert_eq!(p.inactive_selection, Hsla::from(golden_rgb(0x2b2e36)));
        assert_eq!(p.found, Hsla::from(golden_alpha(0xf2b155, 0.25)));
        assert_eq!(p.found_current, Hsla::from(golden_alpha(0xf2b155, 0.6)));
        assert_eq!(
            crate::find_bar::found_colors(),
            (
                Hsla::from(golden_alpha(0xf2b155, 0.3)),
                Hsla::from(golden_alpha(0xf2b155, 0.75)),
            )
        );

        // Terminal DEFAULT parity with shell.rs + TerminalTheme::default().
        let t = DEFAULT.terminal;
        assert_eq!(t.foreground, [0xb4, 0xb7, 0xbf]);
        assert_eq!(t.background, [0x0f, 0x10, 0x13]);
        assert_eq!(t.bright_foreground, [0xec, 0xee, 0xf2]);
        assert_eq!(t.cursor, [0xd9, 0xdb, 0xe0]);
        assert_eq!(t.cursor_text, [0x0f, 0x10, 0x13]);
        assert_eq!(t.hollow_cursor, [0x8d, 0x91, 0x9b]);
        assert_eq!(t.selection, [0x26, 0x4f, 0x78]);
        assert!(!t.dim_toward_bg);
        assert_eq!(
            t.ansi,
            [
                [0x00, 0x00, 0x00],
                [0xcd, 0x31, 0x31],
                [0x0d, 0xbc, 0x79],
                [0xe5, 0xe5, 0x10],
                [0x24, 0x72, 0xc8],
                [0xbc, 0x3f, 0xbc],
                [0x11, 0xa8, 0xcd],
                [0xe5, 0xe5, 0xe5],
                [0x66, 0x66, 0x66],
                [0xf1, 0x4c, 0x4c],
                [0x23, 0xd1, 0x8b],
                [0xf5, 0xf5, 0x43],
                [0x3b, 0x8e, 0xea],
                [0xd6, 0x70, 0xd6],
                [0x29, 0xb8, 0xdb],
                [0xff, 0xff, 0xff],
            ]
        );
    });
}

#[test]
fn catppuccin_palettes_match_official_palette_json() {
    fn check_flavor(
        name: &str,
        p: &CatppuccinPalette,
        scheme: &ColorScheme,
        swatches: [u32; 26],
        ansi: [u32; 16],
    ) {
        let actual_swatches = [
            p.rosewater,
            p.flamingo,
            p.pink,
            p.mauve,
            p.red,
            p.maroon,
            p.peach,
            p.yellow,
            p.green,
            p.teal,
            p.sky,
            p.sapphire,
            p.blue,
            p.lavender,
            p.text,
            p.subtext1,
            p.subtext0,
            p.overlay2,
            p.overlay1,
            p.overlay0,
            p.surface2,
            p.surface1,
            p.surface0,
            p.base,
            p.mantle,
            p.crust,
        ];
        for (i, (actual, expected)) in actual_swatches.into_iter().zip(swatches).enumerate() {
            assert_eq!(
                bits(actual),
                bits(golden_rgb(expected)),
                "{name} swatch #{i}"
            );
        }
        let expected_ansi: [[u8; 3]; 16] =
            ansi.map(|hex| [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8]);
        assert_eq!(p.ansi, expected_ansi, "{name} raw ANSI");
        assert_eq!(scheme.terminal.ansi, expected_ansi, "{name} terminal ANSI");
        assert!(scheme.terminal.dim_toward_bg, "{name} dim_toward_bg");
    }

    check_flavor(
        "latte",
        &LATTE_PALETTE,
        &LATTE,
        [
            0xdc8a78, 0xdd7878, 0xea76cb, 0x8839ef, 0xd20f39, 0xe64553, 0xfe640b, 0xdf8e1d,
            0x40a02b, 0x179299, 0x04a5e5, 0x209fb5, 0x1e66f5, 0x7287fd, 0x4c4f69, 0x5c5f77,
            0x6c6f85, 0x7c7f93, 0x8c8fa1, 0x9ca0b0, 0xacb0be, 0xbcc0cc, 0xccd0da, 0xeff1f5,
            0xe6e9ef, 0xdce0e8,
        ],
        [
            0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
            0x6c6f85, 0xde293e, 0x49af3d, 0xeea02d, 0x456eff, 0xfe85d8, 0x2d9fa8, 0xbcc0cc,
        ],
    );

    check_flavor(
        "frappe",
        &FRAPPE_PALETTE,
        &FRAPPE,
        [
            0xf2d5cf, 0xeebebe, 0xf4b8e4, 0xca9ee6, 0xe78284, 0xea999c, 0xef9f76, 0xe5c890,
            0xa6d189, 0x81c8be, 0x99d1db, 0x85c1dc, 0x8caaee, 0xbabbf1, 0xc6d0f5, 0xb5bfe2,
            0xa5adce, 0x949cbb, 0x838ba7, 0x737994, 0x626880, 0x51576d, 0x414559, 0x303446,
            0x292c3c, 0x232634,
        ],
        [
            0x51576d, 0xe78284, 0xa6d189, 0xe5c890, 0x8caaee, 0xf4b8e4, 0x81c8be, 0xa5adce,
            0x626880, 0xe67172, 0x8ec772, 0xd9ba73, 0x7b9ef0, 0xf2a4db, 0x5abfb5, 0xb5bfe2,
        ],
    );

    check_flavor(
        "macchiato",
        &MACCHIATO_PALETTE,
        &MACCHIATO,
        [
            0xf4dbd6, 0xf0c6c6, 0xf5bde6, 0xc6a0f6, 0xed8796, 0xee99a0, 0xf5a97f, 0xeed49f,
            0xa6da95, 0x8bd5ca, 0x91d7e3, 0x7dc4e4, 0x8aadf4, 0xb7bdf8, 0xcad3f5, 0xb8c0e0,
            0xa5adcb, 0x939ab7, 0x8087a2, 0x6e738d, 0x5b6078, 0x494d64, 0x363a4f, 0x24273a,
            0x1e2030, 0x181926,
        ],
        [
            0x494d64, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xa5adcb,
            0x5b6078, 0xec7486, 0x8ccf7f, 0xe1c682, 0x78a1f6, 0xf2a9dd, 0x63cbc0, 0xb8c0e0,
        ],
    );

    check_flavor(
        "mocha",
        &MOCHA_PALETTE,
        &MOCHA,
        [
            0xf5e0dc, 0xf2cdcd, 0xf5c2e7, 0xcba6f7, 0xf38ba8, 0xeba0ac, 0xfab387, 0xf9e2af,
            0xa6e3a1, 0x94e2d5, 0x89dceb, 0x74c7ec, 0x89b4fa, 0xb4befe, 0xcdd6f4, 0xbac2de,
            0xa6adc8, 0x9399b2, 0x7f849c, 0x6c7086, 0x585b70, 0x45475a, 0x313244, 0x1e1e2e,
            0x181825, 0x11111b,
        ],
        [
            0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
            0x585b70, 0xf37799, 0x89d88b, 0xebd391, 0x74a8fc, 0xf2aede, 0x6bd7ca, 0xbac2de,
        ],
    );
}

#[test]
fn every_theme_resolves_to_its_static_scheme() {
    assert_eq!(ThemeId::ALL.len(), 21);
    for &id in ThemeId::ALL {
        let s = get(id);
        assert_eq!(s.id, id);
        assert_eq!(s.is_dark, id.is_dark());
        assert!(std::ptr::eq(s, get(id)));
        color::with_scheme(id, || {
            assert_eq!(color::current().id, id);
            assert_eq!(color::bg(), s.bg);
            assert_eq!(color::accent(), s.accent);
            assert_eq!(
                bits(color::terminal_bg()),
                bits(bytes_to_rgba(s.terminal.background)),
                "{id}: terminal_bg() must match terminal.background"
            );
        });
    }
}

#[test]
fn all_schemes_meet_wcag_contrast_and_polarity_targets() {
    // Frozen legacy DEFAULT values that sit below the 4.5:1 threshold enforced
    // on all other themes; DEFAULT stays bit-for-bit unchanged.
    #[allow(clippy::approx_constant)]
    const DEFAULT_BASELINES: &[(&str, f64)] = &[
        ("checkbox_check on checkbox_checked", 3.10),
        ("syntax.heading", 3.75),
        ("text on found_current@bg", 3.14),
        ("text on found_current@panel2", 2.91),
        ("text on find_bar_current@bg", 2.23),
        ("text on find_bar_current@panel2", 2.14),
    ];

    let mut seen_default_baselines = [false; DEFAULT_BASELINES.len()];
    let mut failures = Vec::new();

    for &id in ThemeId::ALL {
        let s = get(id);
        let mut check = |label: &str, fg: Rgba, bg: Rgba, min: f64| {
            let ratio = contrast(fg, bg);
            if id == ThemeId::Default
                && let Some(idx) = DEFAULT_BASELINES.iter().position(|&(k, _)| k == label)
            {
                seen_default_baselines[idx] = true;
                let expected = DEFAULT_BASELINES[idx].1;
                if (ratio - expected).abs() > 0.02 {
                    failures.push(format!(
                        "{id}: baseline {label} drifted to {ratio:.2}:1 (expected ~{expected:.2}:1)"
                    ));
                }
                return;
            }
            if ratio < min {
                failures.push(format!(
                    "{id}: {label} contrast {ratio:.2}:1 is below {min:.1}:1"
                ));
            }
        };

        check("text on bg", s.text, s.bg, 4.5);
        check("text on panel", s.text, s.panel, 4.5);
        check("text on panel2", s.text, s.panel2, 4.5);
        check("text on sel", s.text, s.sel, 4.5);
        check("strong on bg", s.strong, s.bg, 4.5);
        check("strong on panel2", s.strong, s.panel2, 4.5);
        check("text2 on bg", s.text2, s.bg, 4.5);
        check("text2 on panel", s.text2, s.panel, 4.5);
        check("text2 on hover", s.text2, s.hover, 4.5);
        check("text2 on sel", s.text2, s.sel, 4.5);
        check("soft on well", s.soft, s.well, 4.5);
        check("muted on bg", s.muted, s.bg, 4.0);
        check("faint on bg", s.faint, s.bg, 4.0);
        check("draft on bg", s.draft, s.bg, 4.0);
        check("on_accent on accent", s.on_accent, s.accent, 4.5);
        check(
            "checkbox_check on checkbox_checked",
            s.markup.checkbox_check,
            s.markup.checkbox_checked,
            4.5,
        );
        check(
            "checkbox_unchecked_border on bg",
            s.markup.checkbox_unchecked_border,
            s.bg,
            3.0,
        );
        check(
            "checkbox_unchecked_border on checkbox_unchecked_bg",
            s.markup.checkbox_unchecked_border,
            s.markup.checkbox_unchecked_bg,
            3.0,
        );
        check("run on bg", s.run, s.bg, 4.0);
        check("wait on bg", s.wait, s.bg, 4.0);
        check("fail on bg", s.fail, s.bg, 4.0);
        check("hot on bg", s.hot, s.bg, 4.0);
        check("merged on bg", s.merged, s.bg, 4.0);
        check("done on bg", s.done, s.bg, 4.0);
        check("ask on bg", s.ask, s.bg, 4.0);
        check("claude on bg", s.claude, s.bg, 4.0);
        check("diff_added on bg", s.diff_added, s.bg, 4.5);
        check("diff_removed on bg", s.diff_removed, s.bg, 4.5);
        if !s.is_dark {
            check("text on well", s.text, s.well, 4.5);
            check("text2 on well", s.text2, s.well, 4.5);
            check("muted on well", s.muted, s.well, 4.0);
            check("faint on well", s.faint, s.well, 4.0);
            check("syntax.comment on well", s.syntax.comment, s.well, 4.0);
            check("run on well", s.run, s.well, 4.5);
            check("fail on well", s.fail, s.well, 4.5);
            check("diff_added on well", s.diff_added, s.well, 4.5);
            check("diff_removed on well", s.diff_removed, s.well, 4.5);

            let diff_add_bg = composite_over(super::alpha(s.run, 0.13), s.well);
            let diff_rem_bg = composite_over(super::alpha(s.fail, 0.12), s.well);
            check("text on diff_add@well", s.text, diff_add_bg, 4.5);
            check("text on diff_rem@well", s.text, diff_rem_bg, 4.5);
            check("text2 on diff_add@well", s.text2, diff_add_bg, 4.5);
            check("text2 on diff_rem@well", s.text2, diff_rem_bg, 4.5);
            check(
                "syntax.comment on diff_add@well",
                s.syntax.comment,
                diff_add_bg,
                4.0,
            );
            check(
                "syntax.comment on diff_rem@well",
                s.syntax.comment,
                diff_rem_bg,
                4.0,
            );
            check(
                "diff_added on diff_add@well",
                s.diff_added,
                diff_add_bg,
                4.5,
            );
            check(
                "diff_removed on diff_rem@well",
                s.diff_removed,
                diff_rem_bg,
                4.5,
            );
        }

        for (label, fg) in [
            ("alert_note", s.markup.alert_note),
            ("alert_tip", s.markup.alert_tip),
            ("alert_important", s.markup.alert_important),
            ("alert_warning", s.markup.alert_warning),
            ("alert_caution", s.markup.alert_caution),
        ] {
            check(label, fg, s.bg, 4.5);
        }

        for (label, fg) in [
            ("syntax.keyword", s.syntax.keyword),
            ("syntax.string", s.syntax.string),
            ("syntax.number", s.syntax.number),
            ("syntax.ty", s.syntax.ty),
            ("syntax.function", s.syntax.function),
            ("syntax.variable", s.syntax.variable),
            ("syntax.tag", s.syntax.tag),
            ("syntax.heading", s.syntax.heading),
            ("syntax.list_marker", s.syntax.list_marker),
            ("syntax.inserted", s.syntax.inserted),
            ("syntax.deleted", s.syntax.deleted),
            ("syntax.changed", s.syntax.changed),
            ("syntax.diff_range", s.syntax.diff_range),
            ("syntax.invalid", s.syntax.invalid),
        ] {
            check(label, fg, s.panel, 4.5);
            if !s.is_dark {
                let diff_add_bg = composite_over(super::alpha(s.run, 0.13), s.well);
                let diff_rem_bg = composite_over(super::alpha(s.fail, 0.12), s.well);
                check(&format!("{label} on well"), fg, s.well, 4.5);
                check(&format!("{label} on diff_add@well"), fg, diff_add_bg, 4.5);
                check(&format!("{label} on diff_rem@well"), fg, diff_rem_bg, 4.5);
            }
        }
        check("syntax.comment on panel", s.syntax.comment, s.panel, 4.0);

        for (surface_name, surface) in [("bg", s.bg), ("panel2", s.panel2)] {
            for (hl_name, highlight) in [
                ("selection", s.highlights.selection),
                ("found", s.highlights.found),
                ("found_current", s.highlights.found_current),
                ("find_bar_found", s.highlights.find_bar_found),
                ("find_bar_current", s.highlights.find_bar_current),
            ] {
                check(
                    &format!("text on {hl_name}@{surface_name}"),
                    s.text,
                    composite_over(highlight, surface),
                    4.5,
                );
            }
        }
        check(
            "terminal fg on bg",
            bytes_to_rgba(s.terminal.foreground),
            bytes_to_rgba(s.terminal.background),
            4.5,
        );
        check(
            "terminal bright_fg on bg",
            bytes_to_rgba(s.terminal.bright_foreground),
            bytes_to_rgba(s.terminal.background),
            4.5,
        );
        check(
            "terminal cursor on bg",
            bytes_to_rgba(s.terminal.cursor),
            bytes_to_rgba(s.terminal.background),
            4.5,
        );
        check(
            "terminal cursor_text on cursor",
            bytes_to_rgba(s.terminal.cursor_text),
            bytes_to_rgba(s.terminal.cursor),
            4.5,
        );
        check(
            "terminal hollow_cursor on bg",
            bytes_to_rgba(s.terminal.hollow_cursor),
            bytes_to_rgba(s.terminal.background),
            3.0,
        );

        for (hl_name, highlight) in [
            ("selection", s.highlights.selection),
            ("found", s.highlights.found),
            ("found_current", s.highlights.found_current),
            ("find_bar_found", s.highlights.find_bar_found),
            ("find_bar_current", s.highlights.find_bar_current),
        ] {
            if highlight.a < 0.12 {
                failures.push(format!(
                    "{id}: {hl_name} alpha {:.3} is below 0.12 (invisible highlight)",
                    highlight.a
                ));
            }
        }
        for (surface_name, surface) in [("bg", s.bg), ("panel2", s.panel2)] {
            for (pair_name, ordinary, current) in [
                (
                    "found vs found_current",
                    s.highlights.found,
                    s.highlights.found_current,
                ),
                (
                    "find_bar_found vs find_bar_current",
                    s.highlights.find_bar_found,
                    s.highlights.find_bar_current,
                ),
            ] {
                if rgba_to_bytes(composite_over(ordinary, surface))
                    == rgba_to_bytes(composite_over(current, surface))
                {
                    failures.push(format!(
                        "{id}: {pair_name}@{surface_name} collapsed to identical rendered colour"
                    ));
                }
            }
        }

        // Polarity invariants for every light and dark scheme.
        assert_eq!(s.annotate_veil.a, 1.0, "{id}: annotate_veil must be opaque");
        assert!(
            luminance(s.annotate_veil) < 0.05,
            "{id}: annotate_veil must stay dark to dim webpages"
        );
        if s.is_dark {
            assert!(
                luminance(composite_over(s.wash, s.bg)) > luminance(s.bg),
                "{id}: dark wash must lighten dark surfaces"
            );
            assert!(
                luminance(s.bg) < 0.15,
                "{id}: dark bg luminance should stay low"
            );
            assert_eq!(
                s.terminal.dim_toward_bg,
                !id.is_default(),
                "{id}: dark dim_toward_bg mismatch"
            );
        } else {
            assert!(
                luminance(composite_over(s.wash, s.bg)) < luminance(s.bg),
                "{id}: light wash must darken light surfaces"
            );
            assert!(
                luminance(s.bg) > 0.5,
                "{id}: light bg luminance should stay high"
            );
            assert!(
                luminance(s.panel2) > luminance(s.bg),
                "{id}: light panel2 should lift above bg"
            );
            assert!(
                s.modal_shadow.a < DEFAULT.modal_shadow.a,
                "{id}: light modal_shadow should be softer than dark mode"
            );
            assert!(
                s.popup_shadow.a < DEFAULT.popup_shadow.a,
                "{id}: light popup_shadow should be softer than dark mode"
            );
            assert!(
                s.float_shadow.a < DEFAULT.float_shadow.a,
                "{id}: light float_shadow should be softer than dark mode"
            );
            assert!(
                s.terminal.dim_toward_bg,
                "{id}: light terminal must dim toward background"
            );
        }
    }

    assert!(
        seen_default_baselines.iter().all(|&seen| seen),
        "stale DEFAULT contrast baseline entry: {seen_default_baselines:?}"
    );
    assert!(
        failures.is_empty(),
        "WCAG contrast failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn all_schemes_have_distinct_surfaces_borders_and_text_roles() {
    fn assert_distinct(id: ThemeId, label: &str, a: Rgba, b: Rgba) {
        assert_ne!(
            rgba_to_bytes(a),
            rgba_to_bytes(b),
            "{id}: indistinguishable {label}"
        );
    }

    for &id in ThemeId::ALL {
        let s = get(id);
        assert_distinct(id, "bg vs panel", s.bg, s.panel);
        assert_distinct(id, "bg vs panel2", s.bg, s.panel2);
        assert_distinct(id, "panel vs panel2", s.panel, s.panel2);
        assert_distinct(id, "bg vs well", s.bg, s.well);
        assert_distinct(id, "bg vs border", s.bg, s.border);
        assert_distinct(id, "panel vs border", s.panel, s.border);
        assert_distinct(id, "well vs border", s.well, s.border);
        assert_distinct(id, "panel2 vs border", s.panel2, s.border);
        assert_distinct(id, "hover vs sel", s.hover, s.sel);
        assert_distinct(
            id,
            "hover vs pressed",
            s.hover,
            mix(s.strong, 0.045, s.hover),
        );
        assert_distinct(
            id,
            "accent vs pressed accent",
            s.accent,
            mix(s.on_accent, 0.14, s.accent),
        );
        assert_distinct(id, "border vs edge", s.border, s.edge);
        assert_distinct(id, "edge vs edge_hover", s.edge, s.edge_hover);
        assert_distinct(id, "text vs text2", s.text, s.text2);
        assert_distinct(id, "text2 vs muted", s.text2, s.muted);
        assert_distinct(id, "text vs muted", s.text, s.muted);
        assert_distinct(id, "muted vs faint", s.muted, s.faint);
        assert_distinct(id, "accent vs on_accent", s.accent, s.on_accent);
        assert_distinct(id, "accent vs bg", s.accent, s.bg);

        let l_strong = luminance(s.strong);
        let l_text = luminance(s.text);
        let l_text2 = luminance(s.text2);
        let l_muted = luminance(s.muted);
        let l_faint = luminance(s.faint);
        if s.is_dark {
            assert!(
                l_strong >= l_text && l_text > l_text2 && l_text2 > l_muted && l_muted > l_faint,
                "{id}: dark text hierarchy not monotonic ({l_strong:.3}, {l_text:.3}, {l_text2:.3}, {l_muted:.3}, {l_faint:.3})"
            );
        } else {
            assert!(
                l_strong <= l_text && l_text < l_text2 && l_text2 < l_muted && l_muted < l_faint,
                "{id}: light text hierarchy not monotonic ({l_strong:.3}, {l_text:.3}, {l_text2:.3}, {l_muted:.3}, {l_faint:.3})"
            );
        }

        let statuses = [
            ("run", s.run),
            ("wait", s.wait),
            ("fail", s.fail),
            ("hot", s.hot),
            ("merged", s.merged),
            ("draft", s.draft),
            ("done", s.done),
            ("ask", s.ask),
        ];
        for i in 0..statuses.len() {
            for j in (i + 1)..statuses.len() {
                assert_distinct(
                    id,
                    &format!("status {} vs {}", statuses[i].0, statuses[j].0),
                    statuses[i].1,
                    statuses[j].1,
                );
            }
        }
    }
}

#[test]
fn const_contrast_lut_matches_exact_srgb_math() {
    for (i, &entry) in SRGB_LUT.iter().enumerate() {
        let c = i as f64 / 255.0;
        let exact = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
        assert!(
            (entry - exact).abs() < 1e-12,
            "SRGB_LUT[{i}]={entry} differs from exact {exact}"
        );
    }

    for &id in ThemeId::ALL {
        let s = get(id);
        for (fg, bg) in [
            (s.text, s.bg),
            (s.text2, s.panel),
            (s.faint, s.bg),
            (s.accent, s.panel),
            (s.on_accent, s.accent),
        ] {
            let approx = contrast::contrast(fg, bg);
            let exact = contrast(fg, bg);
            assert!(
                (approx - exact).abs() < 0.005,
                "{id}: const contrast {approx:.4} differs from exact {exact:.4}"
            );
        }
    }
}

#[test]
fn preset_terminal_palettes_match_golden_tables() {
    let cases: &[(ThemeId, u32, u32, u32, [u32; 16])] = &[
        (
            ThemeId::TokyoNight,
            0x1a1b26,
            0xc0caf5,
            0x283457,
            [
                0x15161e, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
                0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
            ],
        ),
        (
            ThemeId::TokyoNightStorm,
            0x24283b,
            0xc0caf5,
            0x2e3c64,
            [
                0x1d202f, 0xf7768e, 0x9ece6a, 0xe0af68, 0x7aa2f7, 0xbb9af7, 0x7dcfff, 0xa9b1d6,
                0x414868, 0xff899d, 0x9fe044, 0xfaba4a, 0x8db0ff, 0xc7a9ff, 0xa4daff, 0xc0caf5,
            ],
        ),
        (
            ThemeId::TokyoNightDay,
            0xe1e2e7,
            0x3760bf,
            0xb7c1e3,
            [
                0xb4b5b9, 0xf52a65, 0x587539, 0x8c6c3e, 0x2e7de9, 0x9854f1, 0x007197, 0x6172b0,
                0xa1a6c5, 0xff4774, 0x5c8524, 0xa27629, 0x358aff, 0xa463ff, 0x007ea8, 0x3760bf,
            ],
        ),
        (
            ThemeId::GruvboxDark,
            0x282828,
            0xebdbb2,
            0x504945,
            [
                0x1d2021, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0xa89984,
                0x928374, 0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c, 0xebdbb2,
            ],
        ),
        (
            ThemeId::GruvboxLight,
            0xfbf1c7,
            0x3c3836,
            0xd5c4a1,
            [
                0x665c54, 0xcc241d, 0x98971a, 0xd79921, 0x458588, 0xb16286, 0x689d6a, 0x7c6f64,
                0x928374, 0x9d0006, 0x79740e, 0xb57614, 0x076678, 0x8f3f71, 0x427b58, 0x3c3836,
            ],
        ),
        (
            ThemeId::Nord,
            0x2e3440,
            0xd8dee9,
            0x434c5e,
            [
                0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
                0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
            ],
        ),
        (
            ThemeId::Dracula,
            0x282a36,
            0xf8f8f2,
            0x44475a,
            [
                0x21222c, 0xff5555, 0x50fa7b, 0xf1fa8c, 0xbd93f9, 0xff79c6, 0x8be9fd, 0xf8f8f2,
                0x6272a4, 0xff6e6e, 0x69ff94, 0xffffa5, 0xd6acff, 0xff92df, 0xa4ffff, 0xffffff,
            ],
        ),
        (
            ThemeId::RosePine,
            0x191724,
            0xe0def4,
            0x403d52,
            [
                0x26233a, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
                0x6e6a86, 0xeb6f92, 0x31748f, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xebbcba, 0xe0def4,
            ],
        ),
        (
            ThemeId::RosePineMoon,
            0x232136,
            0xe0def4,
            0x44415a,
            [
                0x393552, 0xeb6f92, 0x3e8fb0, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xea9a97, 0xe0def4,
                0x6e6a86, 0xeb6f92, 0x3e8fb0, 0xf6c177, 0x9ccfd8, 0xc4a7e7, 0xea9a97, 0xe0def4,
            ],
        ),
        (
            ThemeId::RosePineDawn,
            0xfaf4ed,
            0x575279,
            0xdfdad9,
            [
                0xf2e9e1, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279,
                0x9893a5, 0xb4637a, 0x286983, 0xea9d34, 0x56949f, 0x907aa9, 0xd7827e, 0x575279,
            ],
        ),
        (
            ThemeId::OneDark,
            0x282c34,
            0xabb2bf,
            0x3b3f4c,
            [
                0x181a1f, 0xe86671, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
                0x5c6370, 0xe86671, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xdcdcdc,
            ],
        ),
        (
            ThemeId::SolarizedDark,
            0x002b36,
            0x839496,
            0x1f4751,
            [
                0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
                0x465b62, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xfdf6e3,
            ],
        ),
        (
            ThemeId::SolarizedLight,
            0xfdf6e3,
            0x586e75,
            0xdad8ca,
            [
                0x073642, 0xdc322f, 0x859900, 0xb58900, 0x268bd2, 0xd33682, 0x2aa198, 0xeee8d5,
                0x002b36, 0xcb4b16, 0x586e75, 0x657b83, 0x839496, 0x6c71c4, 0x93a1a1, 0xb7b9b0,
            ],
        ),
        (
            ThemeId::GitHubDark,
            0x0d1117,
            0xf0f6fc,
            0x153b76,
            [
                0x3d444d, 0xf85149, 0x3fb950, 0xd29922, 0x58a6ff, 0xab7df8, 0x39c5cf, 0xb7bdc8,
                0x656c76, 0xff7b72, 0x56d364, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xf0f6fc,
            ],
        ),
        (
            ThemeId::GitHubLight,
            0xffffff,
            0x1f2328,
            0xdae0e7,
            [
                0x25292e, 0xcf222e, 0x1a7f37, 0x9a6700, 0x0969da, 0x8250df, 0x1b7c83, 0x59636e,
                0x454c54, 0xa40e26, 0x116329, 0x7d4e00, 0x218bff, 0xa475f9, 0x3192aa, 0x818b98,
            ],
        ),
        (
            ThemeId::Kanagawa,
            0x1f1f28,
            0xdcd7ba,
            0x2d4f67,
            [
                0x16161d, 0xe46876, 0x98bb6c, 0xe6c384, 0x7e9cd8, 0x957fb8, 0x7aa89f, 0xc8c093,
                0x727169, 0xff5d62, 0x98bb6c, 0xff9e3b, 0x7fb4ca, 0xd27e99, 0x7aa89f, 0xdcd7ba,
            ],
        ),
    ];

    let hex_bytes = |hex: u32| [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8];
    assert_eq!(cases.len(), 16);

    for &(id, bg, fg, sel, ansi) in cases {
        let t = get(id).terminal;
        assert_eq!(t.background, hex_bytes(bg), "{id} terminal background");
        assert_eq!(t.foreground, hex_bytes(fg), "{id} terminal foreground");
        assert_eq!(t.selection, hex_bytes(sel), "{id} terminal selection");
        assert_eq!(t.ansi, ansi.map(hex_bytes), "{id} terminal ANSI");
        assert!(t.dim_toward_bg, "{id} dim_toward_bg");
        for (idx, entry) in t.ansi.into_iter().enumerate() {
            assert_ne!(
                t.selection, entry,
                "{id} terminal selection collides with ansi[{idx}]"
            );
        }
    }
}

#[test]
fn all_schemes_keep_ansi_and_selection_distinct_from_terminal_background() {
    for &id in ThemeId::ALL {
        let t = get(id).terminal;
        assert_ne!(
            t.selection, t.background,
            "{id}: terminal selection equals background"
        );
        for (idx, entry) in t.ansi.into_iter().enumerate() {
            assert_ne!(
                entry, t.background,
                "{id}: terminal ansi[{idx}] equals background (1.00:1 invisible)"
            );
        }
    }
    for id in [ThemeId::SolarizedDark, ThemeId::SolarizedLight] {
        let ansi = get(id).terminal.ansi;
        for i in 0..ansi.len() {
            for j in (i + 1)..ansi.len() {
                assert_ne!(ansi[i], ansi[j], "{id}: ansi[{i}] collides with ansi[{j}]");
            }
        }
    }
}

#[test]
fn with_scheme_restores_on_return_panic_and_isolates_threads() {
    assert_eq!(color::current().id, ThemeId::Default);

    color::with_scheme(ThemeId::CatppuccinLatte, || {
        assert_eq!(color::current().id, ThemeId::CatppuccinLatte);
        assert_eq!(color::bg(), LATTE.bg);
        assert_eq!(
            crate::theme::Palette::current().editor_text,
            Hsla::from(LATTE.text)
        );
        assert_eq!(
            crate::theme::Palette::dark().editor_text,
            Hsla::from(DEFAULT.text)
        );

        // Another thread still sees DEFAULT.
        let other = std::thread::spawn(|| color::current().id).join().unwrap();
        assert_eq!(other, ThemeId::Default);

        // Nested scope restores outer scope.
        color::with_scheme(ThemeId::CatppuccinMocha, || {
            assert_eq!(color::current().id, ThemeId::CatppuccinMocha);
            assert_eq!(color::bg(), MOCHA.bg);
        });
        assert_eq!(color::current().id, ThemeId::CatppuccinLatte);

        // Panic inside nested scope restores outer scope.
        let res = std::panic::catch_unwind(|| {
            color::with_scheme(ThemeId::CatppuccinFrappe, || {
                assert_eq!(color::current().id, ThemeId::CatppuccinFrappe);
                panic!("boom");
            });
        });
        assert!(res.is_err());
        assert_eq!(color::current().id, ThemeId::CatppuccinLatte);
    });

    assert_eq!(color::current().id, ThemeId::Default);
    assert_eq!(color::bg(), DEFAULT.bg);
}

#[test]
fn spinner_colors_adapt_to_every_built_in_theme_with_contrast() {
    use chasm_config::SpinnerColor;

    for &id in ThemeId::ALL {
        let s = get(id);
        assert_eq!(s.spinner_color(SpinnerColor::Green), s.run, "{id:?}");
        assert_eq!(s.spinner_color(SpinnerColor::Accent), s.accent, "{id:?}");
        assert_eq!(s.spinner_color(SpinnerColor::Amber), s.wait, "{id:?}");
        assert_eq!(s.spinner_color(SpinnerColor::Purple), s.merged, "{id:?}");
        assert_eq!(s.spinner_color(SpinnerColor::Coral), s.hot, "{id:?}");
        assert_eq!(s.spinner_color(SpinnerColor::Neutral), s.text2, "{id:?}");

        let cyan = s.spinner_color(SpinnerColor::Cyan);
        for (name, bg) in [("bg", s.bg), ("panel", s.panel), ("sel", s.sel)] {
            let ratio = contrast::contrast(cyan, bg);
            assert!(
                ratio >= 4.5,
                "{id:?} cyan contrast on {name} is {ratio:.2} (< 4.5)"
            );
        }

        let hex = s.spinner_color(SpinnerColor::Hex {
            r: 0x7a,
            g: 0xa2,
            b: 0xf7,
        });
        assert_eq!(hex, golden_rgb(0x7aa2f7), "{id:?}");
    }
}
