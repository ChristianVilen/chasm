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
    edited.colors.selected = Some([0x37, 0x41, 0x45]);
    let function = ("function".to_owned(), [0xa7, 0xc0, 0x80]);
    edited.colors.syntax.extend([function]);
    edited.colors.terminal.cursor = Some([0xff, 0xff, 0xff]);
    edited.colors.terminal.ansi[4] = Some([0x11, 0x22, 0x33]);
    let edited = get(ThemeId::Custom(edited.intern()));
    assert_eq!(rgba_to_bytes(edited.panel), [0x10, 0x12, 0x14]);
    assert_eq!(rgba_to_bytes(edited.hot), [0xe6, 0x98, 0x75]);
    assert_eq!(rgba_to_bytes(edited.sel), [0x37, 0x41, 0x45]);
    assert_eq!(rgba_to_bytes(edited.syntax.function), [0xa7, 0xc0, 0x80]);
    // A role the file leaves out follows the one it is a kind of.
    assert_eq!(edited.syntax.builtin_function, edited.syntax.function);
    assert_eq!(edited.syntax.keyword, derived.syntax.keyword);
    assert_eq!(edited.terminal.cursor, [0xff, 0xff, 0xff]);
    assert_eq!(edited.terminal.ansi[4], [0x11, 0x22, 0x33]);
    assert_eq!(edited.terminal.ansi[1], derived.terminal.ansi[1]);
}

#[test]
fn a_role_left_out_follows_the_nearest_one_given() {
    let ThemeId::Custom(plain) = custom_themes()[0] else {
        unreachable!()
    };
    const GIVEN: [u8; 3] = [0xa7, 0xc0, 0x80];
    // Each role given, and one that follows it.
    let role = |s: &super::SyntaxScheme, name: &str| match name {
        "import" => s.import,
        "return" => s.return_,
        "function_keyword" => s.function_keyword,
        "tag_punctuation" => s.tag_punctuation,
        "regexp" => s.regexp,
        "boolean" => s.boolean,
        "builtin_type" => s.builtin_type,
        "macro" => s.macro_,
        "annotation" => s.annotation,
        "key" => s.key,
        _ => unreachable!("{name}"),
    };
    for (given, follows) in [
        ("keyword", "import"),
        ("keyword", "return"),
        ("keyword", "function_keyword"),
        ("declaration", "function_keyword"),
        ("punctuation", "tag_punctuation"),
        ("escape", "regexp"),
        ("number", "boolean"),
        ("constant", "boolean"),
        ("type", "builtin_type"),
        ("function", "macro"),
        ("builtin_function", "macro"),
        ("attribute", "annotation"),
        ("property", "key"),
    ] {
        let mut theme = plain.clone();
        theme.colors.syntax = [(given.to_owned(), GIVEN)].into();
        let drawn = role(&get(ThemeId::Custom(theme.intern())).syntax, follows);
        assert_eq!(rgba_to_bytes(drawn), GIVEN, "{follows} after {given}");
    }
    let mut theme = plain.clone();
    theme.colors.muted = Some(GIVEN);
    let drawn = get(ThemeId::Custom(theme.intern())).syntax.punctuation;
    assert_eq!(rgba_to_bytes(drawn), GIVEN, "punctuation after muted");
}

#[test]
fn every_theme_resolves_to_its_static_scheme() {
    assert_eq!(ThemeId::ALL.len(), 101);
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
    let mut failures = Vec::new();

    for id in all_themes() {
        let s = get(id);
        let mut check = |label: &str, fg: Rgba, bg: Rgba, min: f64| {
            let ratio = contrast(fg, bg);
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
            check(
                "well_syntax.comment on well",
                s.well_syntax.comment,
                s.well,
                3.0,
            );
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
                "well_syntax.comment on diff_add@well",
                s.well_syntax.comment,
                diff_add_bg,
                3.0,
            );
            check(
                "well_syntax.comment on diff_rem@well",
                s.well_syntax.comment,
                diff_rem_bg,
                3.0,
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

        for (name, mark, row) in [
            (
                "added",
                s.diff_added_mark,
                composite_over(super::alpha(s.run, super::DIFF_ADDED_TINT), s.well),
            ),
            (
                "removed",
                s.diff_removed_mark,
                composite_over(super::alpha(s.fail, super::DIFF_REMOVED_TINT), s.well),
            ),
        ] {
            check(&format!("text2 on {name} mark"), s.text2, mark, 2.99);
            for (role, fg) in s.well_syntax.roles() {
                let min = match role {
                    "comment" | "punctuation" | "tag_punctuation" => 2.49,
                    _ => 2.99,
                };
                check(&format!("{role} on {name} mark"), fg, mark, min);
            }
            let apart = [mark.r - row.r, mark.g - row.g, mark.b - row.b]
                .into_iter()
                .map(|d| (d * 255.).abs())
                .fold(0., f32::max);
            assert!(apart >= 10., "{id}: {name} mark is {apart:.0} off its row");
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

        let diff_add_bg = composite_over(super::alpha(s.run, 0.13), s.well);
        let diff_rem_bg = composite_over(super::alpha(s.fail, 0.12), s.well);
        for (code, syntax, surfaces) in [
            ("syntax", &s.syntax, vec![("bg", s.bg), ("panel", s.panel)]),
            (
                "well_syntax",
                &s.well_syntax,
                vec![
                    ("well", s.well),
                    ("diff_add@well", diff_add_bg),
                    ("diff_rem@well", diff_rem_bg),
                ],
            ),
        ] {
            for (role, fg) in syntax.roles() {
                let min = match role {
                    "comment" | "punctuation" | "tag_punctuation" => 3.0,
                    _ => 3.5,
                };
                for (name, on) in &surfaces {
                    check(&format!("{code}.{role} on {name}"), fg, *on, min);
                }
            }
        }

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
        failures.is_empty(),
        "WCAG contrast failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn all_schemes_have_distinct_surfaces_borders_and_text_roles() {
    let mut failures = Vec::new();
    for id in all_themes() {
        let s = get(id);
        let mut distinct = |label: &str, a: Rgba, b: Rgba| {
            if rgba_to_bytes(a) == rgba_to_bytes(b) {
                failures.push(format!("{id}: indistinguishable {label}"));
            }
        };
        distinct("bg vs panel", s.bg, s.panel);
        distinct("bg vs panel2", s.bg, s.panel2);
        distinct("panel vs panel2", s.panel, s.panel2);
        distinct("bg vs well", s.bg, s.well);
        distinct("bg vs border", s.bg, s.border);
        distinct("panel vs border", s.panel, s.border);
        distinct("well vs border", s.well, s.border);
        distinct("panel2 vs border", s.panel2, s.border);
        distinct("hover vs sel", s.hover, s.sel);
        distinct("hover vs pressed", s.hover, mix(s.strong, 0.045, s.hover));
        distinct(
            "accent vs pressed accent",
            s.accent,
            mix(s.on_accent, 0.14, s.accent),
        );
        distinct("border vs edge", s.border, s.edge);
        distinct("edge vs edge_hover", s.edge, s.edge_hover);
        distinct("text vs text2", s.text, s.text2);
        distinct("text2 vs muted", s.text2, s.muted);
        distinct("text vs muted", s.text, s.muted);
        distinct("muted vs faint", s.muted, s.faint);
        distinct("accent vs on_accent", s.accent, s.on_accent);
        distinct("accent vs bg", s.accent, s.bg);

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
                distinct(
                    &format!("status {} vs {}", statuses[i].0, statuses[j].0),
                    statuses[i].1,
                    statuses[j].1,
                );
            }
        }

        let mut hierarchy = [s.strong, s.text, s.text2, s.muted, s.faint].map(luminance);
        if !s.is_dark {
            hierarchy.reverse();
        }
        let [a, b, c, d, e] = hierarchy;
        // Strong may be text's own colour.
        let falls = if s.is_dark {
            a >= b && b > c && c > d && d > e
        } else {
            a > b && b > c && c > d && d >= e
        };
        if !falls {
            failures.push(format!(
                "{id}: text hierarchy not monotonic {hierarchy:.3?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// How far apart two colours look: the distance in Oklab, where 0.02 is
/// about the least an eye tells apart in large areas.
fn distance(a: Rgba, b: Rgba) -> f64 {
    let lab = |c: Rgba| {
        let [r, g, b] = [c.r, c.g, c.b].map(srgb_channel);
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        [
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        ]
    };
    let (a, b) = (lab(a), lab(b));
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

#[test]
fn selected_text_and_matches_stand_out_in_every_built_in_theme() {
    let mut failures = Vec::new();
    for &id in ThemeId::ALL {
        let s = get(id);
        let h = s.highlights;
        for (surface, on) in [("bg", s.bg), ("panel2", s.panel2)] {
            let over = |tint| composite_over(tint, on);
            for (label, a, b, min) in [
                ("selection", over(h.selection), on, 0.045),
                ("found", over(h.found), on, 0.045),
                (
                    "found vs current",
                    over(h.found),
                    over(h.found_current),
                    0.015,
                ),
            ] {
                let d = distance(a, b);
                if d < min {
                    failures.push(format!("{id}: {label} on {surface} is {d:.3}, below {min}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hovered_and_selected_rows_stand_out_in_every_built_in_theme() {
    let mut failures = Vec::new();
    for &id in ThemeId::ALL {
        let s = get(id);
        for (label, a, b, min) in [
            ("hover on panel", s.hover, s.panel, 0.025),
            ("hover on bg", s.hover, s.bg, 0.025),
            ("hover on panel2", s.hover, s.panel2, 0.015),
            ("sel on panel", s.sel, s.panel, 0.05),
            ("sel on panel2", s.sel, s.panel2, 0.03),
            ("sel vs hover", s.sel, s.hover, 0.02),
            ("panel vs bg", s.panel, s.bg, 0.015),
            ("panel2 on bg", s.panel2, s.bg, 0.015),
            ("border on bg", s.border, s.bg, 0.05),
            ("border on panel", s.border, s.panel, 0.03),
        ] {
            let d = distance(a, b);
            if d < min {
                failures.push(format!("{id}: {label} is {d:.3}, below {min}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn theme_files_name_the_roles_schemes_have() {
    let roles: Vec<_> = DEFAULT
        .syntax
        .roles()
        .iter()
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(roles, chasm_config::SYNTAX_ROLES);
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
