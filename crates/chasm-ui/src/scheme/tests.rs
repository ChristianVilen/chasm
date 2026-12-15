use chasm_config::ThemeId;
use gpui::{Hsla, Rgba};

use super::catppuccin::{
    CatppuccinPalette, FRAPPE_PALETTE, LATTE_PALETTE, MACCHIATO_PALETTE, MOCHA_PALETTE,
};
use super::{ColorScheme, DEFAULT, FRAPPE, LATTE, MACCHIATO, MOCHA, get};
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

    for &id in ThemeId::ALL {
        let s = get(id);
        assert_eq!(s.id, id);
        assert_eq!(s.is_dark, id.is_dark());
    }
}

#[test]
fn catppuccin_schemes_meet_wcag_contrast_targets() {
    let flavors = [
        ThemeId::CatppuccinLatte,
        ThemeId::CatppuccinFrappe,
        ThemeId::CatppuccinMacchiato,
        ThemeId::CatppuccinMocha,
    ];
    for id in flavors {
        let s = get(id);
        let check = |label: &str, fg: Rgba, bg: Rgba, min: f64| {
            let ratio = contrast(fg, bg);
            assert!(
                ratio >= min,
                "{id}: {label} contrast {ratio:.2}:1 is below {min:.1}:1"
            );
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
            "terminal cursor_text on cursor",
            bytes_to_rgba(s.terminal.cursor_text),
            bytes_to_rgba(s.terminal.cursor),
            4.5,
        );
    }

    // Light-mode polarity checks on Latte.
    assert!(
        luminance(composite_over(LATTE.wash, LATTE.bg)) < luminance(LATTE.bg),
        "Latte wash must darken light surfaces"
    );
    assert!(
        luminance(LATTE.annotate_veil) < 0.05,
        "Latte annotate_veil must stay dark to dim webpages"
    );
    assert!(
        LATTE.modal_shadow.a < DEFAULT.modal_shadow.a,
        "Latte shadows should be softer than dark mode"
    );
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
