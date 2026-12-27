//! Colour schemes for the app: chasm's default dark theme, the four official
//! Catppuccin flavours, other editor themes ([`presets`]), and those derived
//! from the user's theme files ([`custom`]).
//!
//! Each scheme is a plain `'static` [`ColorScheme`] value holding every colour
//! role used across UI chrome, overlays, shadows, selection/find highlights,
//! syntax highlighting, markdown widgets, and terminals.

pub mod catppuccin;
mod contrast;
mod custom;
pub mod default;
pub mod presets;
#[cfg(test)]
mod tests;

use chasm_config::{SpinnerColor, ThemeId};
use gpui::Rgba;

pub use catppuccin::{FRAPPE, LATTE, MACCHIATO, MOCHA};
pub use contrast::contrast;
pub use default::DEFAULT;

/// Opaque RGB colour from a `0xRRGGBB` hex literal.
pub(crate) const fn rgb(hex: u32) -> Rgba {
    rgba((hex << 8) | 0xff)
}

/// RGBA colour from a `0xRRGGBBAA` hex literal.
pub(crate) const fn rgba(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 24) & 0xff) as f32 / 255.,
        g: ((hex >> 16) & 0xff) as f32 / 255.,
        b: ((hex >> 8) & 0xff) as f32 / 255.,
        a: (hex & 0xff) as f32 / 255.,
    }
}

/// `color` at `alpha` (0 to 1).
pub const fn alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

/// `a` mixed into `b` at `weight` (0 to 1), as CSS's
/// `color-mix(in srgb, a weight, b)`: the channels are weighted by
/// their alpha, so a transparent side adds no colour.
pub const fn mix(a: Rgba, weight: f32, b: Rgba) -> Rgba {
    let wa = a.a * weight;
    let wb = b.a * (1. - weight);
    let alpha = wa + wb;
    if alpha == 0. {
        return Rgba {
            r: 0.,
            g: 0.,
            b: 0.,
            a: 0.,
        };
    }
    Rgba {
        r: (a.r * wa + b.r * wb) / alpha,
        g: (a.g * wa + b.g * wb) / alpha,
        b: (a.b * wa + b.b * wb) / alpha,
        a: alpha,
    }
}

/// `[r, g, b]` bytes from a `0xRRGGBB` hex literal.
pub(crate) const fn rgb_bytes(hex: u32) -> [u8; 3] {
    [
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    ]
}

/// Converts a normalised [`Rgba`] colour's RGB channels to rounded `u8` bytes.
pub(crate) const fn rgba_to_bytes(c: Rgba) -> [u8; 3] {
    const fn chan(v: f32) -> u8 {
        if v <= 0. {
            0
        } else if v >= 1. {
            255
        } else {
            (v * 255. + 0.5) as u8
        }
    }
    [chan(c.r), chan(c.g), chan(c.b)]
}

/// A complete colour scheme for the application.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorScheme {
    pub id: ThemeId,
    pub is_dark: bool,

    // Surfaces and borders
    pub bg: Rgba,
    pub panel: Rgba,
    pub panel_low: Rgba,
    pub panel2: Rgba,
    pub hover: Rgba,
    pub sel: Rgba,
    pub border: Rgba,
    pub edge: Rgba,
    pub edge_hover: Rgba,
    pub ring: Rgba,
    pub stripe: Rgba,
    pub well: Rgba,

    // Text hierarchy
    pub text: Rgba,
    pub text2: Rgba,
    pub image_canvas: Rgba,
    pub strong: Rgba,
    pub soft: Rgba,
    pub muted: Rgba,
    pub faint: Rgba,

    // Semantic accents and status tones
    pub run: Rgba,
    pub wait: Rgba,
    pub fail: Rgba,
    pub hot: Rgba,
    pub merged: Rgba,
    pub draft: Rgba,
    pub done: Rgba,
    pub accent: Rgba,
    pub on_accent: Rgba,
    pub ask: Rgba,
    pub claude: Rgba,

    // Diff text
    pub diff_added: Rgba,
    pub diff_removed: Rgba,
    /// Behind the changed words of an added and of a removed line.
    pub diff_added_mark: Rgba,
    pub diff_removed_mark: Rgba,

    // Washes, scrims, shadows and veils
    pub wash: Rgba,
    pub wash_dark: Rgba,
    pub popup_scrim: Rgba,
    pub modal_scrim: Rgba,
    pub lightbox_scrim: Rgba,
    pub shadow: Rgba,
    pub scroll_edge: Rgba,
    pub modal_ring: Rgba,
    pub modal_shadow: Rgba,
    pub popup_ring: Rgba,
    pub popup_shadow: Rgba,
    pub float_shadow: Rgba,
    pub quote_shadow: Rgba,
    /// Base opaque RGB combined with a caller-supplied alpha when dimming a
    /// live webpage during browser annotation.
    pub annotate_veil: Rgba,

    // Domain sub-schemes
    pub chart: ChartScheme,
    pub highlights: HighlightScheme,
    /// Code in chats.
    pub syntax: SyntaxScheme,
    /// Code on the well, in files and on a diff's tinted rows. The tints
    /// make some colours harder to read, so these may be moved further from
    /// the theme's own than [`Self::syntax`].
    pub well_syntax: SyntaxScheme,
    pub markup: MarkupScheme,
    pub terminal: TerminalScheme,
}

/// The colours of a chart's series, told apart by people with any colour
/// vision when they lie next to each other in this order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartScheme {
    pub series: [Rgba; ChartScheme::SERIES],
    /// All series that have no colour of their own.
    pub rest: Rgba,
}

impl ChartScheme {
    pub const SERIES: usize = 7;

    pub const DARK: Self = Self {
        series: [
            rgb(0x338ced),
            rgb(0xe76624),
            rgb(0x00a888),
            rgb(0xd28e05),
            rgb(0xe24d8b),
            rgb(0x0aac23),
            rgb(0x9887ef),
        ],
        rest: rgb(0x5b5f69),
    };

    pub const LIGHT: Self = Self {
        series: [
            rgb(0x257de0),
            rgb(0xf47230),
            rgb(0x00b894),
            rgb(0xf2a600),
            rgb(0xee7fac),
            rgb(0x008a17),
            rgb(0x6a4ce2),
        ],
        rest: rgb(0x9ca0b0),
    };

    pub const fn on(is_dark: bool) -> Self {
        match is_dark {
            true => Self::DARK,
            false => Self::LIGHT,
        }
    }
}

impl ColorScheme {
    /// Resolves a configured `ui.spinner_color` against this scheme, adjusting
    /// every named colour to the active light or dark theme.
    pub fn spinner_color(&self, color: SpinnerColor) -> Rgba {
        match color {
            SpinnerColor::Green => self.run,
            SpinnerColor::Accent => self.accent,
            SpinnerColor::Cyan => self.cyan(),
            SpinnerColor::Amber => self.wait,
            SpinnerColor::Purple => self.merged,
            SpinnerColor::Coral => self.hot,
            SpinnerColor::Neutral => self.text2,
            SpinnerColor::Hex { r, g, b } => Rgba {
                r: r as f32 / 255.,
                g: g as f32 / 255.,
                b: b as f32 / 255.,
                a: 1.,
            },
        }
    }

    fn cyan(&self) -> Rgba {
        if matches!(self.id, ThemeId::Default) {
            return self.syntax.ty;
        }
        let [r, g, b] = if self.is_dark {
            self.terminal.ansi[14]
        } else {
            self.terminal.ansi[6]
        };
        let raw = Rgba {
            r: r as f32 / 255.,
            g: g as f32 / 255.,
            b: b as f32 / 255.,
            a: 1.,
        };
        contrast::ensure_readable(raw, &[self.bg, self.panel, self.sel], self.is_dark, 4.5)
    }
}

/// Selection and search-match highlight tints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HighlightScheme {
    pub selection: Rgba,
    pub inactive_selection: Rgba,
    pub found: Rgba,
    pub found_current: Rgba,
    pub find_bar_found: Rgba,
    pub find_bar_current: Rgba,
}

/// The contrast code keeps on what it is drawn on. It is below WCAG AA's 4.5,
/// as most light editor themes are: at 4.5 half their colours would be others.
const MIN_CODE_CONTRAST: f64 = 3.5;

/// The contrast of comments and punctuation, which themes mean to be fainter.
const MIN_FAINT_CODE_CONTRAST: f64 = 3.0;

/// The contrast code keeps on the changed words of a diff's line, and comments
/// and punctuation there. It is lower than on the rest of the line, or the
/// words would hardly stand out in themes whose code barely keeps that.
const MIN_MARKED_CODE_CONTRAST: f64 = 3.0;
const MIN_MARKED_FAINT_CONTRAST: f64 = 2.5;

/// The opacity of an added and of a removed line's tint, of `run` and `fail`.
pub const DIFF_ADDED_TINT: f32 = 0.13;
pub const DIFF_REMOVED_TINT: f32 = 0.12;

/// The background of changed words on a diff's line, which is `tone` at
/// `tint` over `well`: part of the way to a purer `tone`, as far as `code` and
/// `text` stay readable. A purer colour stands out at a brightness near the
/// line's, which is what `code` is readable on.
const fn diff_mark(
    tone: Rgba,
    tint: f32,
    well: Rgba,
    code: &SyntaxScheme,
    text: Rgba,
    is_dark: bool,
) -> Rgba {
    let line = contrast::composite_over(alpha(tone, tint), well);
    let (pure, most) = if is_dark {
        (contrast::with_hue_of(tone, 0.75, 0.6), 0.5_f32)
    } else {
        (contrast::with_hue_of(tone, 0.6, 1.), 0.35)
    };
    let (mut lo, mut hi) = (0_f32, most);
    let mut at = hi;
    let mut i = 0;
    while i < 8 {
        let on = contrast::composite_over(alpha(pure, at), line);
        if contrast::contrast(text, on) >= MIN_MARKED_CODE_CONTRAST
            && code.reads_on(on, MIN_MARKED_CODE_CONTRAST, MIN_MARKED_FAINT_CONTRAST)
        {
            lo = at;
        } else {
            hi = at;
        }
        at = (lo + hi) * 0.5;
        i += 1;
    }
    contrast::composite_over(alpha(pure, lo), line)
}

/// Declares [`SyntaxScheme`], with what goes over all its roles.
macro_rules! syntax_scheme {
    ($($(#[$doc:meta])* $role:ident,)*) => {
        /// Highlighted code's colours in code blocks and diffs, by role.
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub struct SyntaxScheme {
            $($(#[$doc])* pub $role: Rgba,)*
        }

        impl SyntaxScheme {
            /// These colours, made lighter or darker where one is hard to read
            /// on any of `surfaces`. Comments and punctuation may be fainter.
            const fn readable(self, surfaces: &[Rgba], lighter: bool) -> Self {
                let mut on = Self {
                    $($role: contrast::ensure_readable(self.$role, surfaces, lighter, MIN_CODE_CONTRAST),)*
                };
                on.comment = contrast::ensure_readable(self.comment, surfaces, lighter, MIN_FAINT_CODE_CONTRAST);
                on.punctuation =
                    contrast::ensure_readable(self.punctuation, surfaces, lighter, MIN_FAINT_CODE_CONTRAST);
                on.tag_punctuation =
                    contrast::ensure_readable(self.tag_punctuation, surfaces, lighter, MIN_FAINT_CODE_CONTRAST);
                on
            }

            /// Every role keeps `min` on `surface`, and comments and
            /// punctuation `min_faint`.
            const fn reads_on(&self, surface: Rgba, min: f64, min_faint: f64) -> bool {
                let plain = Self {
                    comment: self.identifier,
                    punctuation: self.identifier,
                    tag_punctuation: self.identifier,
                    ..*self
                };
                $(contrast::contrast(self.$role, surface) >= min_faint
                    && contrast::contrast(plain.$role, surface) >= min)&&*
            }

            /// Every role's name, as theme files have it, and colour.
            #[cfg(test)]
            fn roles(&self) -> Vec<(&'static str, Rgba)> {
                // Rust's own words can't name fields.
                let name = |field| match field {
                    "ty" => "type",
                    "macro_" => "macro",
                    "return_" => "return",
                    field => field,
                };
                vec![$((name(stringify!($role)), self.$role),)*]
            }
        }
    };
}

syntax_scheme! {
    keyword,
    /// Keywords that bring in or give out names, such as `use`.
    import,
    return_,
    /// Keywords that declare or modify, such as `let` and `pub`.
    declaration,
    /// Keywords that start a function, such as `fn`.
    function_keyword,
    /// Symbols such as `+` and `=>`.
    operator,
    /// Brackets, separators and terminators.
    punctuation,
    /// The brackets of tags.
    tag_punctuation,
    string,
    /// Escapes and placeholders in strings.
    escape,
    regexp,
    number,
    /// `true`, `null` and the like.
    boolean,
    /// Names in capitals.
    constant,
    ty,
    /// The language's own types.
    builtin_type,
    function,
    /// Functions the language comes with.
    builtin_function,
    macro_,
    /// Names nothing tells more about, such as a local variable's.
    identifier,
    /// Variables a grammar tells from other names, as by their `$`.
    variable,
    /// `self`, `this` and `super`.
    builtin_variable,
    parameter,
    /// Fields and members.
    property,
    /// Keys in data formats, and CSS properties.
    key,
    tag,
    /// Attributes of tags.
    attribute,
    /// Annotations and decorators.
    annotation,
    comment,
    heading,
    list_marker,
    inserted,
    deleted,
    changed,
    diff_range,
    invalid,
}

/// Colours for markdown task checkboxes and GitHub-style alerts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkupScheme {
    pub checkbox_checked: Rgba,
    pub checkbox_check: Rgba,
    pub checkbox_unchecked_bg: Rgba,
    pub checkbox_unchecked_border: Rgba,
    pub alert_note: Rgba,
    pub alert_tip: Rgba,
    pub alert_important: Rgba,
    pub alert_warning: Rgba,
    pub alert_caution: Rgba,
}

/// Dependency-neutral RGB triples for terminal rendering and OSC palette
/// replies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalScheme {
    pub foreground: [u8; 3],
    pub background: [u8; 3],
    pub bright_foreground: [u8; 3],
    pub cursor: [u8; 3],
    pub cursor_text: [u8; 3],
    pub hollow_cursor: [u8; 3],
    pub selection: [u8; 3],
    /// ANSI palette entries 0..8 (normal) followed by 8..16 (bright).
    pub ansi: [[u8; 3]; 16],
    /// Whether `Dim*` named colours blend toward `background` instead of
    /// scaling toward black.
    pub dim_toward_bg: bool,
}

/// Returns the [`ColorScheme`] for `id`.
pub fn get(id: ThemeId) -> &'static ColorScheme {
    match id {
        ThemeId::Default => &DEFAULT,
        ThemeId::Hex96f => &presets::HEX_96F,
        ThemeId::Abyss => &presets::ABYSS,
        ThemeId::Alabaster => &presets::ALABASTER,
        ThemeId::Andromeda => &presets::ANDROMEDA,
        ThemeId::Apprentice => &presets::APPRENTICE,
        ThemeId::Aura => &presets::AURA,
        ThemeId::AyuDark => &presets::AYU_DARK,
        ThemeId::AyuLight => &presets::AYU_LIGHT,
        ThemeId::AyuMirage => &presets::AYU_MIRAGE,
        ThemeId::Carbonfox => &presets::CARBONFOX,
        ThemeId::CatppuccinFrappe => &FRAPPE,
        ThemeId::CatppuccinLatte => &LATTE,
        ThemeId::CatppuccinMacchiato => &MACCHIATO,
        ThemeId::CatppuccinMocha => &MOCHA,
        ThemeId::Cobalt2 => &presets::COBALT2,
        ThemeId::Cyberdream => &presets::CYBERDREAM,
        ThemeId::Dawnfox => &presets::DAWNFOX,
        ThemeId::Dayfox => &presets::DAYFOX,
        ThemeId::DoomOne => &presets::DOOM_ONE,
        ThemeId::Dracula => &presets::DRACULA,
        ThemeId::Duskfox => &presets::DUSKFOX,
        ThemeId::EverforestDark => &presets::EVERFOREST_DARK,
        ThemeId::EverforestLight => &presets::EVERFOREST_LIGHT,
        ThemeId::FlexokiDark => &presets::FLEXOKI_DARK,
        ThemeId::FlexokiLight => &presets::FLEXOKI_LIGHT,
        ThemeId::GitHubDark => &presets::GITHUB_DARK,
        ThemeId::GitHubDarkDimmed => &presets::GITHUB_DARK_DIMMED,
        ThemeId::GitHubDarkHighContrast => &presets::GITHUB_DARK_HIGH_CONTRAST,
        ThemeId::GitHubLight => &presets::GITHUB_LIGHT,
        ThemeId::GruvboxDark => &presets::GRUVBOX_DARK,
        ThemeId::GruvboxLight => &presets::GRUVBOX_LIGHT,
        ThemeId::GruvboxMaterialDark => &presets::GRUVBOX_MATERIAL_DARK,
        ThemeId::GruvboxMaterialLight => &presets::GRUVBOX_MATERIAL_LIGHT,
        ThemeId::Halcyon => &presets::HALCYON,
        ThemeId::Horizon => &presets::HORIZON,
        ThemeId::Houston => &presets::HOUSTON,
        ThemeId::IcebergDark => &presets::ICEBERG_DARK,
        ThemeId::IcebergLight => &presets::ICEBERG_LIGHT,
        ThemeId::Kanagawa => &presets::KANAGAWA,
        ThemeId::KanagawaDragon => &presets::KANAGAWA_DRAGON,
        ThemeId::KanagawaLotus => &presets::KANAGAWA_LOTUS,
        ThemeId::KimbieDark => &presets::KIMBIE_DARK,
        ThemeId::LightOwl => &presets::LIGHT_OWL,
        ThemeId::MaterialDarker => &presets::MATERIAL_DARKER,
        ThemeId::MaterialOcean => &presets::MATERIAL_OCEAN,
        ThemeId::MaterialPalenight => &presets::MATERIAL_PALENIGHT,
        ThemeId::MelangeDark => &presets::MELANGE_DARK,
        ThemeId::MelangeLight => &presets::MELANGE_LIGHT,
        ThemeId::Monokai => &presets::MONOKAI,
        ThemeId::Moonfly => &presets::MOONFLY,
        ThemeId::Moonlight => &presets::MOONLIGHT,
        ThemeId::NightOwl => &presets::NIGHT_OWL,
        ThemeId::Nightfly => &presets::NIGHTFLY,
        ThemeId::Nightfox => &presets::NIGHTFOX,
        ThemeId::Noctis => &presets::NOCTIS,
        ThemeId::NoctisLux => &presets::NOCTIS_LUX,
        ThemeId::Nord => &presets::NORD,
        ThemeId::Nordic => &presets::NORDIC,
        ThemeId::OceanicNext => &presets::OCEANIC_NEXT,
        ThemeId::OneDark => &presets::ONE_DARK,
        ThemeId::OneHalfDark => &presets::ONE_HALF_DARK,
        ThemeId::OneHalfLight => &presets::ONE_HALF_LIGHT,
        ThemeId::OneLight => &presets::ONE_LIGHT,
        ThemeId::Oxocarbon => &presets::OXOCARBON,
        ThemeId::QuietLight => &presets::QUIET_LIGHT,
        ThemeId::Railscasts => &presets::RAILSCASTS,
        ThemeId::RosePine => &presets::ROSE_PINE,
        ThemeId::RosePineDawn => &presets::ROSE_PINE_DAWN,
        ThemeId::RosePineMoon => &presets::ROSE_PINE_MOON,
        ThemeId::SelenizedDark => &presets::SELENIZED_DARK,
        ThemeId::SelenizedLight => &presets::SELENIZED_LIGHT,
        ThemeId::Seti => &presets::SETI,
        ThemeId::ShadesOfPurple => &presets::SHADES_OF_PURPLE,
        ThemeId::Snazzy => &presets::SNAZZY,
        ThemeId::SolarizedDark => &presets::SOLARIZED_DARK,
        ThemeId::SolarizedLight => &presets::SOLARIZED_LIGHT,
        ThemeId::Sonokai => &presets::SONOKAI,
        ThemeId::Spacegray => &presets::SPACEGRAY,
        ThemeId::Srcery => &presets::SRCERY,
        ThemeId::Synthwave84 => &presets::SYNTHWAVE_84,
        ThemeId::Tender => &presets::TENDER,
        ThemeId::Terafox => &presets::TERAFOX,
        ThemeId::TokyoNight => &presets::TOKYO_NIGHT,
        ThemeId::TokyoNightDay => &presets::TOKYO_NIGHT_DAY,
        ThemeId::TokyoNightMoon => &presets::TOKYO_NIGHT_MOON,
        ThemeId::TokyoNightStorm => &presets::TOKYO_NIGHT_STORM,
        ThemeId::Tomorrow => &presets::TOMORROW,
        ThemeId::TomorrowNight => &presets::TOMORROW_NIGHT,
        ThemeId::TomorrowNightBlue => &presets::TOMORROW_NIGHT_BLUE,
        ThemeId::TomorrowNightEighties => &presets::TOMORROW_NIGHT_EIGHTIES,
        ThemeId::Vague => &presets::VAGUE,
        ThemeId::Vesper => &presets::VESPER,
        ThemeId::VitesseDark => &presets::VITESSE_DARK,
        ThemeId::VitesseLight => &presets::VITESSE_LIGHT,
        ThemeId::VsCodeDark => &presets::VS_CODE_DARK,
        ThemeId::VsCodeLight => &presets::VS_CODE_LIGHT,
        ThemeId::XcodeDark => &presets::XCODE_DARK,
        ThemeId::XcodeLight => &presets::XCODE_LIGHT,
        ThemeId::ZenbonesDark => &presets::ZENBONES_DARK,
        ThemeId::ZenbonesLight => &presets::ZENBONES_LIGHT,
        ThemeId::Custom(theme) => custom::scheme(theme),
    }
}
