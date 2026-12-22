use chasm_config::{CustomColors, CustomTheme, ThemeId};
use gpui::{Hsla, Rgba};

use super::contrast::{self, SRGB_LUT};
use super::{DEFAULT, LATTE, MOCHA, get, mix, rgb, rgb_bytes, rgba_to_bytes};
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

/// Themes a user could write, the hard ones among them: backgrounds with
/// nothing beyond them, and text and colours barely off the background.
pub(super) fn custom_themes() -> Vec<ThemeId> {
    let hex = |hex: u32| rgb_bytes(hex);
    [
        (
            "everforest",
            [
                0x1e2326, 0xd3c6aa, 0x7fbbb3, 0xe67e80, 0xa7c080, 0xdbbc7f, 0xd699b6, 0x83c092,
            ],
        ),
        (
            "everforest-light",
            [
                0xefebd4, 0x5c6a72, 0x7fbbb3, 0xe67e80, 0x9ab373, 0xc1a266, 0xd699b6, 0x83c092,
            ],
        ),
        (
            "black",
            [
                0x000000, 0xffffff, 0x3399ff, 0xff0000, 0x00ff00, 0xffff00, 0xff00ff, 0x00ffff,
            ],
        ),
        (
            "white",
            [
                0xffffff, 0x000000, 0x0000ff, 0xff0000, 0x00ff00, 0xffff00, 0xff00ff, 0x00ffff,
            ],
        ),
        (
            "dim",
            [
                0x101010, 0x6a6a6a, 0x334455, 0x553333, 0x335533, 0x555533, 0x553355, 0x335555,
            ],
        ),
        // A background that is barely dark.
        (
            "blood",
            [
                0x5a2a2a, 0xb0a090, 0xcc6666, 0xdd4444, 0x44aa44, 0xccaa44, 0xaa66cc, 0x44aaaa,
            ],
        ),
        (
            "pale",
            [
                0xffffff, 0x8a8a8a, 0xaabbcc, 0xffcccc, 0xccffcc, 0xffffcc, 0xffccff, 0xccffff,
            ],
        ),
    ]
    .map(
        |(
            slug,
            [
                background,
                foreground,
                accent,
                red,
                green,
                yellow,
                purple,
                cyan,
            ],
        )| {
            let theme = CustomTheme {
                slug: slug.to_owned(),
                name: slug.to_owned(),
                dark: luminance(rgb(background)) < luminance(rgb(foreground)),
                colors: CustomColors {
                    background: hex(background),
                    foreground: hex(foreground),
                    accent: hex(accent),
                    red: hex(red),
                    green: hex(green),
                    yellow: hex(yellow),
                    purple: hex(purple),
                    cyan: hex(cyan),
                    ..CustomColors::default()
                },
            };
            ThemeId::Custom(theme.intern())
        },
    )
    .to_vec()
}

fn all_themes() -> Vec<ThemeId> {
    let mut themes = ThemeId::ALL.to_vec();
    themes.extend(custom_themes());
    themes
}

#[test]
fn a_custom_theme_draws_what_its_file_gives() {
    let ThemeId::Custom(plain) = custom_themes()[0] else {
        unreachable!()
    };
    let derived = get(ThemeId::Custom(plain));
    assert_eq!(rgba_to_bytes(derived.bg), plain.colors.background);
    assert_eq!(rgba_to_bytes(derived.text), plain.colors.foreground);
    assert_eq!(rgba_to_bytes(derived.accent), plain.colors.accent);
    assert_eq!(derived.terminal.background, plain.colors.background);

    let mut edited = plain.clone();
    edited.colors.panel = Some([0x10, 0x12, 0x14]);
    edited.colors.orange = Some([0xe6, 0x98, 0x75]);
    edited.colors.terminal.cursor = Some([0xff, 0xff, 0xff]);
    edited.colors.terminal.ansi[4] = Some([0x11, 0x22, 0x33]);
    let edited = get(ThemeId::Custom(edited.intern()));
    assert_eq!(rgba_to_bytes(edited.panel), [0x10, 0x12, 0x14]);
    assert_eq!(rgba_to_bytes(edited.hot), [0xe6, 0x98, 0x75]);
    assert_eq!(edited.terminal.cursor, [0xff, 0xff, 0xff]);
    assert_eq!(edited.terminal.ansi[4], [0x11, 0x22, 0x33]);
    assert_eq!(edited.terminal.ansi[1], derived.terminal.ansi[1]);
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

    for id in all_themes() {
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
                id.is_custom() || luminance(s.panel2) > luminance(s.bg),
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

    for id in all_themes() {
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

    for id in all_themes() {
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
fn all_schemes_keep_ansi_and_selection_distinct_from_terminal_background() {
    for id in all_themes() {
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

    for id in all_themes() {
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
