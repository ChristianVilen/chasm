//! Terminal colours: built-in schemes and how protocol colours resolve to them.

use std::collections::BTreeMap;

use chasm_shim_protocol::{Color, NamedColor, Rgb};
use chasm_ui::scheme::{ColorScheme, TerminalScheme};
use gpui::{Hsla, Rgba};

/// How much dim text and the `Dim*` named colours keep of their colour.
pub(crate) const DIM: f32 = 0.66;

/// The colours a terminal paints with. Programs refer to them symbolically;
/// palette entries a program changed (`Screen::palette`) take precedence
/// over `ansi` and the xterm 256-colour cube.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalTheme {
    pub foreground: Rgb,
    pub background: Rgb,
    pub bright_foreground: Rgb,
    pub cursor: Rgb,
    /// Text under a block cursor.
    pub cursor_text: Rgb,
    /// The outline of a hollow cursor: where the keyboard isn't, or a
    /// blinking cursor's off phase.
    pub hollow_cursor: Rgb,
    /// The background of selected text.
    pub selection: Rgb,
    /// Palette entries 0-15: normal then bright.
    pub ansi: [Rgb; 16],
    /// Whether `Dim*` named colours blend toward `background` instead of
    /// scaling toward black.
    pub dim_toward_bg: bool,
}

const fn rgb(hex: u32) -> Rgb {
    Rgb {
        r: (hex >> 16) as u8,
        g: (hex >> 8) as u8,
        b: hex as u8,
    }
}

const fn rgb_from_bytes([r, g, b]: [u8; 3]) -> Rgb {
    Rgb { r, g, b }
}

impl Default for TerminalTheme {
    /// The dark theme. Foreground, background and cursor match the colours
    /// the shim reports to programs that query them.
    fn default() -> Self {
        Self {
            foreground: rgb(0xd4d4d4),
            background: rgb(0x1e1e1e),
            bright_foreground: rgb(0xffffff),
            cursor: rgb(0xd4d4d4),
            cursor_text: rgb(0x1e1e1e),
            hollow_cursor: rgb(0xd4d4d4),
            selection: rgb(0x264f78),
            ansi: [
                rgb(0x000000),
                rgb(0xcd3131),
                rgb(0x0dbc79),
                rgb(0xe5e510),
                rgb(0x2472c8),
                rgb(0xbc3fbc),
                rgb(0x11a8cd),
                rgb(0xe5e5e5),
                rgb(0x666666),
                rgb(0xf14c4c),
                rgb(0x23d18b),
                rgb(0xf5f543),
                rgb(0x3b8eea),
                rgb(0xd670d6),
                rgb(0x29b8db),
                rgb(0xffffff),
            ],
            dim_toward_bg: false,
        }
    }
}

impl TerminalTheme {
    /// Builds a terminal theme from `scheme`'s terminal palette.
    pub fn from_scheme(scheme: &ColorScheme) -> Self {
        Self::from_terminal(&scheme.terminal)
    }

    /// Builds a terminal theme from a terminal palette.
    pub fn from_terminal(t: &TerminalScheme) -> Self {
        Self {
            foreground: rgb_from_bytes(t.foreground),
            background: rgb_from_bytes(t.background),
            bright_foreground: rgb_from_bytes(t.bright_foreground),
            cursor: rgb_from_bytes(t.cursor),
            cursor_text: rgb_from_bytes(t.cursor_text),
            hollow_cursor: rgb_from_bytes(t.hollow_cursor),
            selection: rgb_from_bytes(t.selection),
            ansi: t.ansi.map(rgb_from_bytes),
            dim_toward_bg: t.dim_toward_bg,
        }
    }

    /// Builds the terminal theme in force on this thread: the active colour
    /// scheme's, or the colours set in its place.
    pub fn from_current() -> Self {
        Self::from_terminal(&chasm_ui::tokens::color::terminal())
    }

    /// The terminal theme in force: [`chasm_ui::theme::terminal`].
    pub fn in_force(cx: &gpui::App) -> Self {
        Self::from_terminal(&chasm_ui::theme::terminal(cx))
    }

    /// The colour `color` stands for, given the program's palette changes.
    pub fn resolve(&self, color: Color, palette: &BTreeMap<u8, Rgb>) -> Rgb {
        match color {
            Color::Rgb(c) => c,
            Color::Indexed(i) => self.indexed(i, palette),
            Color::Named(named) => {
                let dim = |i: u8| self.dim(self.indexed(i, palette));
                match named {
                    NamedColor::Foreground => self.foreground,
                    NamedColor::Background => self.background,
                    NamedColor::Cursor => self.cursor,
                    NamedColor::BrightForeground => self.bright_foreground,
                    NamedColor::DimForeground => self.dim(self.foreground),
                    NamedColor::DimBlack => dim(0),
                    NamedColor::DimRed => dim(1),
                    NamedColor::DimGreen => dim(2),
                    NamedColor::DimYellow => dim(3),
                    NamedColor::DimBlue => dim(4),
                    NamedColor::DimMagenta => dim(5),
                    NamedColor::DimCyan => dim(6),
                    NamedColor::DimWhite => dim(7),
                }
            }
        }
    }

    fn dim(&self, c: Rgb) -> Rgb {
        if self.dim_toward_bg {
            mix(self.background, c, DIM)
        } else {
            dim_rgb(c)
        }
    }

    fn indexed(&self, i: u8, palette: &BTreeMap<u8, Rgb>) -> Rgb {
        if let Some(c) = palette.get(&i) {
            return *c;
        }
        match i {
            0..=15 => self.ansi[usize::from(i)],
            16..=231 => {
                let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                let n = i - 16;
                Rgb {
                    r: level(n / 36),
                    g: level(n / 6 % 6),
                    b: level(n % 6),
                }
            }
            _ => {
                let v = 8 + (i - 232) * 10;
                Rgb { r: v, g: v, b: v }
            }
        }
    }
}

/// `from` moved `amount` (0 to 1) of the way to `to`.
pub(crate) fn mix(from: Rgb, to: Rgb, amount: f32) -> Rgb {
    let f = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
    Rgb {
        r: f(from.r, to.r),
        g: f(from.g, to.g),
        b: f(from.b, to.b),
    }
}

/// `c` darkened like the `Dim*` named colours.
fn dim_rgb(c: Rgb) -> Rgb {
    let f = |v: u8| (f32::from(v) * DIM).round() as u8;
    Rgb {
        r: f(c.r),
        g: f(c.g),
        b: f(c.b),
    }
}

pub fn hsla(c: Rgb) -> Hsla {
    Rgba {
        r: f32::from(c.r) / 255.,
        g: f32::from(c.g) / 255.,
        b: f32::from(c.b) / 255.,
        a: 1.,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use chasm_config::ThemeId;
    use chasm_ui::scheme;

    use super::*;

    #[test]
    fn palette_changes_override_the_theme_and_cube() {
        let theme = TerminalTheme::default();
        let mut palette = BTreeMap::new();
        assert_eq!(theme.resolve(Color::Indexed(1), &palette), theme.ansi[1]);
        assert_eq!(theme.resolve(Color::Indexed(196), &palette), rgb(0xff0000));
        assert_eq!(theme.resolve(Color::Indexed(232), &palette), rgb(0x080808));
        assert_eq!(theme.resolve(Color::Indexed(255), &palette), rgb(0xeeeeee));
        palette.insert(196, rgb(0x123456));
        assert_eq!(theme.resolve(Color::Indexed(196), &palette), rgb(0x123456));
        assert_eq!(
            theme.resolve(Color::Named(NamedColor::DimRed), &palette),
            dim_rgb(theme.ansi[1])
        );
    }

    #[test]
    fn from_scheme_default_matches_legacy_terminal_colors() {
        let default = TerminalTheme::from_scheme(&scheme::DEFAULT);
        let legacy = TerminalTheme {
            foreground: rgb(0xb4b7bf),
            background: rgb(0x0f1013),
            bright_foreground: rgb(0xeceef2),
            cursor: rgb(0xd9dbe0),
            cursor_text: rgb(0x0f1013),
            hollow_cursor: rgb(0x8d919b),
            selection: rgb(0x264f78),
            ansi: TerminalTheme::default().ansi,
            dim_toward_bg: false,
        };
        assert_eq!(default, legacy);
    }

    #[test]
    fn from_scheme_populates_official_catppuccin_palettes() {
        let cases: &[(ThemeId, Rgb, Rgb, [u32; 16])] = &[
            (
                ThemeId::CatppuccinLatte,
                rgb(0x4c4f69),
                rgb(0xeff1f5),
                [
                    0x5c5f77, 0xd20f39, 0x40a02b, 0xdf8e1d, 0x1e66f5, 0xea76cb, 0x179299, 0xacb0be,
                    0x6c6f85, 0xde293e, 0x49af3d, 0xeea02d, 0x456eff, 0xfe85d8, 0x2d9fa8, 0xbcc0cc,
                ],
            ),
            (
                ThemeId::CatppuccinFrappe,
                rgb(0xc6d0f5),
                rgb(0x232634),
                [
                    0x51576d, 0xe78284, 0xa6d189, 0xe5c890, 0x8caaee, 0xf4b8e4, 0x81c8be, 0xa5adce,
                    0x626880, 0xe67172, 0x8ec772, 0xd9ba73, 0x7b9ef0, 0xf2a4db, 0x5abfb5, 0xb5bfe2,
                ],
            ),
            (
                ThemeId::CatppuccinMacchiato,
                rgb(0xcad3f5),
                rgb(0x181926),
                [
                    0x494d64, 0xed8796, 0xa6da95, 0xeed49f, 0x8aadf4, 0xf5bde6, 0x8bd5ca, 0xa5adcb,
                    0x5b6078, 0xec7486, 0x8ccf7f, 0xe1c682, 0x78a1f6, 0xf2a9dd, 0x63cbc0, 0xb8c0e0,
                ],
            ),
            (
                ThemeId::CatppuccinMocha,
                rgb(0xcdd6f4),
                rgb(0x11111b),
                [
                    0x45475a, 0xf38ba8, 0xa6e3a1, 0xf9e2af, 0x89b4fa, 0xf5c2e7, 0x94e2d5, 0xa6adc8,
                    0x585b70, 0xf37799, 0x89d88b, 0xebd391, 0x74a8fc, 0xf2aede, 0x6bd7ca, 0xbac2de,
                ],
            ),
        ];

        let mut built = vec![TerminalTheme::from_scheme(&scheme::DEFAULT)];
        for &(id, fg, bg, expected_ansi) in cases {
            let s = scheme::get(id);
            let theme = TerminalTheme::from_scheme(s);
            assert_eq!(theme.foreground, fg, "{id:?} foreground");
            assert_eq!(theme.background, bg, "{id:?} background");
            assert_eq!(
                theme.bright_foreground,
                rgb_from_bytes(s.terminal.bright_foreground)
            );
            assert_eq!(theme.cursor, rgb_from_bytes(s.terminal.cursor));
            assert_eq!(theme.cursor_text, rgb_from_bytes(s.terminal.cursor_text));
            assert_eq!(
                theme.hollow_cursor,
                rgb_from_bytes(s.terminal.hollow_cursor)
            );
            assert_eq!(theme.selection, rgb_from_bytes(s.terminal.selection));
            assert_eq!(theme.ansi, expected_ansi.map(rgb), "{id:?} ansi");
            assert!(theme.dim_toward_bg, "{id:?} should dim toward background");
            built.push(theme);
        }

        for i in 0..built.len() {
            for j in (i + 1)..built.len() {
                assert_ne!(built[i], built[j]);
                assert_ne!(built[i].ansi, built[j].ansi);
                assert_ne!(built[i].background, built[j].background);
                assert_ne!(built[i].selection, built[j].selection);
                assert_ne!(built[i].cursor, built[j].cursor);
            }
        }
    }

    #[test]
    fn from_current_follows_active_thread_scheme() {
        assert_eq!(
            TerminalTheme::from_current(),
            TerminalTheme::from_scheme(&scheme::DEFAULT)
        );
        chasm_ui::tokens::color::with_scheme(ThemeId::CatppuccinLatte, || {
            assert_eq!(
                TerminalTheme::from_current(),
                TerminalTheme::from_scheme(&scheme::LATTE)
            );
        });
        assert_eq!(
            TerminalTheme::from_current(),
            TerminalTheme::from_scheme(&scheme::DEFAULT)
        );
    }

    #[test]
    fn dim_named_colors_blend_toward_background_on_latte_and_preserve_default() {
        let mut palette = BTreeMap::new();
        let dim_colors = [
            (NamedColor::DimBlack, 0u8),
            (NamedColor::DimRed, 1),
            (NamedColor::DimGreen, 2),
            (NamedColor::DimYellow, 3),
            (NamedColor::DimBlue, 4),
            (NamedColor::DimMagenta, 5),
            (NamedColor::DimCyan, 6),
            (NamedColor::DimWhite, 7),
        ];

        // Default dark theme preserves legacy dim_rgb scaling toward black.
        let default = TerminalTheme::from_scheme(&scheme::DEFAULT);
        assert!(!default.dim_toward_bg);
        assert_eq!(
            default.resolve(Color::Named(NamedColor::DimForeground), &palette),
            dim_rgb(default.foreground)
        );
        for (named, idx) in dim_colors {
            assert_eq!(
                default.resolve(Color::Named(named), &palette),
                dim_rgb(default.ansi[usize::from(idx)])
            );
        }

        // Catppuccin Latte blends Dim* toward its light background.
        let latte = TerminalTheme::from_scheme(&scheme::LATTE);
        assert!(latte.dim_toward_bg);
        let dim_fg = latte.resolve(Color::Named(NamedColor::DimForeground), &palette);
        assert_eq!(dim_fg, mix(latte.background, latte.foreground, DIM));
        assert!(dim_fg.r > latte.foreground.r && dim_fg.r < latte.background.r);
        assert!(dim_fg.g > latte.foreground.g && dim_fg.g < latte.background.g);
        assert!(dim_fg.b > latte.foreground.b && dim_fg.b < latte.background.b);

        for (named, idx) in dim_colors {
            let base = latte.ansi[usize::from(idx)];
            let resolved = latte.resolve(Color::Named(named), &palette);
            assert_eq!(resolved, mix(latte.background, base, DIM));
        }

        let dim_red = latte.resolve(Color::Named(NamedColor::DimRed), &palette);
        assert!(dim_red.r > latte.ansi[1].r && dim_red.r < latte.background.r);
        assert!(dim_red.g > latte.ansi[1].g && dim_red.g < latte.background.g);
        assert!(dim_red.b > latte.ansi[1].b && dim_red.b < latte.background.b);

        // Program palette overrides participate in dimming in both modes.
        let custom = rgb(0x306090);
        palette.insert(1, custom);
        assert_eq!(
            default.resolve(Color::Named(NamedColor::DimRed), &palette),
            dim_rgb(custom)
        );
        assert_eq!(
            latte.resolve(Color::Named(NamedColor::DimRed), &palette),
            mix(latte.background, custom, DIM)
        );
    }
}
