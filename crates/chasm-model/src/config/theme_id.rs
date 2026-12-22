//! The app's colour themes by name.

use serde::{Deserialize, Serialize};

use super::custom_theme::{self, CustomTheme};

struct ThemeMetadata {
    slug: &'static str,
    label: &'static str,
    dark: bool,
}

/// Declares [`ThemeId`], and what the config and the app call each theme.
macro_rules! themes {
    ($($(#[$attr:meta])* $id:ident $slug:literal $label:literal $polarity:ident,)*) => {
        /// A colour theme for the app: a built-in one, or one of the user's files.
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum ThemeId {
            $($(#[$attr])* #[doc = concat!("`", $slug, "`: ", $label, " (", stringify!($polarity), ").")] $id,)*
            /// A theme file of the user's, by the file's name.
            Custom(#[serde(deserialize_with = "custom_theme::interned")] &'static CustomTheme),
        }

        impl ThemeId {
            /// All built-in themes in display order: the default, then by name.
            pub const ALL: &[ThemeId] = &[$(Self::$id,)*];

            const fn metadata(self) -> ThemeMetadata {
                match self {
                    $(Self::$id => ThemeMetadata {
                        slug: $slug,
                        label: $label,
                        dark: themes!(@$polarity),
                    },)*
                    Self::Custom(theme) => ThemeMetadata {
                        slug: theme.slug.as_str(),
                        label: theme.name.as_str(),
                        dark: theme.dark,
                    },
                }
            }
        }
    };
    (@dark) => { true };
    (@light) => { false };
}

themes! {
    #[default]
    Default "default" "Default Dark" dark,
    Hex96f "0x96f" "0x96f" dark,
    Abyss "abyss" "Abyss" dark,
    Alabaster "alabaster" "Alabaster" light,
    Andromeda "andromeda" "Andromeda" dark,
    Apprentice "apprentice" "Apprentice" dark,
    Aura "aura" "Aura" dark,
    AyuDark "ayu-dark" "Ayu Dark" dark,
    AyuLight "ayu-light" "Ayu Light" light,
    AyuMirage "ayu-mirage" "Ayu Mirage" dark,
    Carbonfox "carbonfox" "Carbonfox" dark,
    CatppuccinFrappe "catppuccin-frappe" "Catppuccin Frappé" dark,
    CatppuccinLatte "catppuccin-latte" "Catppuccin Latte" light,
    CatppuccinMacchiato "catppuccin-macchiato" "Catppuccin Macchiato" dark,
    CatppuccinMocha "catppuccin-mocha" "Catppuccin Mocha" dark,
    Cobalt2 "cobalt2" "Cobalt2" dark,
    Cyberdream "cyberdream" "Cyberdream" dark,
    Dawnfox "dawnfox" "Dawnfox" light,
    Dayfox "dayfox" "Dayfox" light,
    DoomOne "doom-one" "Doom One" dark,
    Dracula "dracula" "Dracula" dark,
    Duskfox "duskfox" "Duskfox" dark,
    EverforestDark "everforest-dark" "Everforest Dark" dark,
    EverforestLight "everforest-light" "Everforest Light" light,
    FlexokiDark "flexoki-dark" "Flexoki Dark" dark,
    FlexokiLight "flexoki-light" "Flexoki Light" light,
    GitHubDark "github-dark" "GitHub Dark" dark,
    GitHubDarkDimmed "github-dark-dimmed" "GitHub Dark Dimmed" dark,
    GitHubDarkHighContrast "github-dark-high-contrast" "GitHub Dark High Contrast" dark,
    GitHubLight "github-light" "GitHub Light" light,
    GruvboxDark "gruvbox-dark" "Gruvbox Dark" dark,
    GruvboxLight "gruvbox-light" "Gruvbox Light" light,
    GruvboxMaterialDark "gruvbox-material-dark" "Gruvbox Material Dark" dark,
    GruvboxMaterialLight "gruvbox-material-light" "Gruvbox Material Light" light,
    Halcyon "halcyon" "Halcyon" dark,
    Horizon "horizon" "Horizon" dark,
    Houston "houston" "Houston" dark,
    IcebergDark "iceberg-dark" "Iceberg Dark" dark,
    IcebergLight "iceberg-light" "Iceberg Light" light,
    Kanagawa "kanagawa" "Kanagawa" dark,
    KanagawaDragon "kanagawa-dragon" "Kanagawa Dragon" dark,
    KanagawaLotus "kanagawa-lotus" "Kanagawa Lotus" light,
    KimbieDark "kimbie-dark" "Kimbie Dark" dark,
    LightOwl "light-owl" "Light Owl" light,
    MaterialDarker "material-darker" "Material Darker" dark,
    MaterialOcean "material-ocean" "Material Ocean" dark,
    MaterialPalenight "material-palenight" "Material Palenight" dark,
    MelangeDark "melange-dark" "Melange Dark" dark,
    MelangeLight "melange-light" "Melange Light" light,
    Monokai "monokai" "Monokai" dark,
    Moonfly "moonfly" "Moonfly" dark,
    Moonlight "moonlight" "Moonlight" dark,
    NightOwl "night-owl" "Night Owl" dark,
    Nightfly "nightfly" "Nightfly" dark,
    Nightfox "nightfox" "Nightfox" dark,
    Noctis "noctis" "Noctis" dark,
    NoctisLux "noctis-lux" "Noctis Lux" light,
    Nord "nord" "Nord" dark,
    Nordic "nordic" "Nordic" dark,
    OceanicNext "oceanic-next" "Oceanic Next" dark,
    OneDark "one-dark" "One Dark" dark,
    OneHalfDark "one-half-dark" "One Half Dark" dark,
    OneHalfLight "one-half-light" "One Half Light" light,
    OneLight "one-light" "One Light" light,
    Oxocarbon "oxocarbon" "Oxocarbon" dark,
    QuietLight "quiet-light" "Quiet Light" light,
    Railscasts "railscasts" "Railscasts" dark,
    RosePine "rose-pine" "Rosé Pine" dark,
    RosePineDawn "rose-pine-dawn" "Rosé Pine Dawn" light,
    RosePineMoon "rose-pine-moon" "Rosé Pine Moon" dark,
    SelenizedDark "selenized-dark" "Selenized Dark" dark,
    SelenizedLight "selenized-light" "Selenized Light" light,
    Seti "seti" "Seti" dark,
    ShadesOfPurple "shades-of-purple" "Shades of Purple" dark,
    Snazzy "snazzy" "Snazzy" dark,
    SolarizedDark "solarized-dark" "Solarized Dark" dark,
    SolarizedLight "solarized-light" "Solarized Light" light,
    Sonokai "sonokai" "Sonokai" dark,
    Spacegray "spacegray" "Spacegray" dark,
    Srcery "srcery" "Srcery" dark,
    Synthwave84 "synthwave-84" "SynthWave '84" dark,
    Tender "tender" "Tender" dark,
    Terafox "terafox" "Terafox" dark,
    TokyoNight "tokyo-night" "Tokyo Night" dark,
    TokyoNightDay "tokyo-night-day" "Tokyo Night Day" light,
    TokyoNightMoon "tokyo-night-moon" "Tokyo Night Moon" dark,
    TokyoNightStorm "tokyo-night-storm" "Tokyo Night Storm" dark,
    Tomorrow "tomorrow" "Tomorrow" light,
    TomorrowNight "tomorrow-night" "Tomorrow Night" dark,
    TomorrowNightBlue "tomorrow-night-blue" "Tomorrow Night Blue" dark,
    TomorrowNightEighties "tomorrow-night-eighties" "Tomorrow Night Eighties" dark,
    Vague "vague" "Vague" dark,
    Vesper "vesper" "Vesper" dark,
    VitesseDark "vitesse-dark" "Vitesse Dark" dark,
    VitesseLight "vitesse-light" "Vitesse Light" light,
    VsCodeDark "vs-code-dark" "VS Code Dark" dark,
    VsCodeLight "vs-code-light" "VS Code Light" light,
    XcodeDark "xcode-dark" "Xcode Dark" dark,
    XcodeLight "xcode-light" "Xcode Light" light,
    ZenbonesDark "zenbones-dark" "Zenbones Dark" dark,
    ZenbonesLight "zenbones-light" "Zenbones Light" light,
}

impl ThemeId {
    pub const fn as_str(&self) -> &'static str {
        self.metadata().slug
    }

    pub const fn label(&self) -> &'static str {
        self.metadata().label
    }

    pub const fn is_dark(self) -> bool {
        self.metadata().dark
    }

    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Default)
    }

    pub const fn is_custom(&self) -> bool {
        matches!(self, Self::Custom(_))
    }

    /// Whether the config calls both the same, as it does a theme file
    /// before and after an edit.
    pub fn same_name(self, other: Self) -> bool {
        self.as_str() == other.as_str()
    }

    /// The built-in theme called `s`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|id| id.as_str() == s)
    }

    /// The theme called `s`, built in or among `custom`.
    pub fn find(s: &str, custom: &[Self]) -> Option<Self> {
        Self::parse(s).or_else(|| custom.iter().copied().find(|id| id.as_str() == s))
    }
}

impl std::fmt::Display for ThemeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
