//! Pure serde config DTOs shared between `chasm-config` and `chasm-protocol`.

mod custom_theme;
pub mod editor;
pub mod keys;
pub mod popups;

use serde::{Deserialize, Serialize};

use crate::Harness;

pub use custom_theme::{CustomColors, CustomTerminal, CustomTheme, Rgb, SYNTAX_ROLES};
pub use editor::{Editor, Fill, Place, Template};
pub use keys::{KeyBinding, Keys};
pub use popups::{Dim, Dims, Dir, POPUP_SHELL_PRESET, Paste, Popup, SizeSpec};

/// Default value of `ui.inactive_pane_opacity`.
pub const DEFAULT_INACTIVE_PANE_OPACITY: f32 = 0.62;

/// Default value of `ui.project_icon_size`.
pub const DEFAULT_PROJECT_ICON_SIZE: u8 = 18;

/// Default value of `ui.light_theme`.
pub const DEFAULT_LIGHT_THEME: ThemeId = ThemeId::CatppuccinLatte;

/// Default value of `ui.dark_theme`.
pub const DEFAULT_DARK_THEME: ThemeId = ThemeId::Default;

/// A colour theme for the app: a built-in one, or one of the user's files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThemeId {
    /// `default`: chasm's built-in dark theme.
    #[default]
    Default,
    /// `catppuccin-latte`: Catppuccin Latte (light).
    CatppuccinLatte,
    /// `catppuccin-frappe`: Catppuccin Frappé (dark).
    CatppuccinFrappe,
    /// `catppuccin-macchiato`: Catppuccin Macchiato (dark).
    CatppuccinMacchiato,
    /// `catppuccin-mocha`: Catppuccin Mocha (dark).
    CatppuccinMocha,
    /// `tokyo-night`: Tokyo Night (dark).
    TokyoNight,
    /// `tokyo-night-storm`: Tokyo Night Storm (dark).
    TokyoNightStorm,
    /// `tokyo-night-day`: Tokyo Night Day (light).
    TokyoNightDay,
    /// `gruvbox-dark`: Gruvbox Dark (dark).
    GruvboxDark,
    /// `gruvbox-light`: Gruvbox Light (light).
    GruvboxLight,
    /// `nord`: Nord (dark).
    Nord,
    /// `dracula`: Dracula (dark).
    Dracula,
    /// `rose-pine`: Rosé Pine (dark).
    RosePine,
    /// `rose-pine-moon`: Rosé Pine Moon (dark).
    RosePineMoon,
    /// `rose-pine-dawn`: Rosé Pine Dawn (light).
    RosePineDawn,
    /// `one-dark`: One Dark (dark).
    OneDark,
    /// `solarized-dark`: Solarized Dark (dark).
    SolarizedDark,
    /// `solarized-light`: Solarized Light (light).
    SolarizedLight,
    /// `github-dark`: GitHub Dark (dark).
    GitHubDark,
    /// `github-light`: GitHub Light (light).
    GitHubLight,
    /// `kanagawa`: Kanagawa (dark).
    Kanagawa,
    /// A theme file of the user's, by the file's name.
    Custom(#[serde(deserialize_with = "custom_theme::interned")] &'static CustomTheme),
}

struct ThemeMetadata {
    slug: &'static str,
    label: &'static str,
    dark: bool,
}

impl ThemeId {
    /// All built-in themes in display order.
    pub const ALL: &[ThemeId] = &[
        Self::Default,
        Self::CatppuccinLatte,
        Self::CatppuccinFrappe,
        Self::CatppuccinMacchiato,
        Self::CatppuccinMocha,
        Self::TokyoNight,
        Self::TokyoNightStorm,
        Self::TokyoNightDay,
        Self::GruvboxDark,
        Self::GruvboxLight,
        Self::Nord,
        Self::Dracula,
        Self::RosePine,
        Self::RosePineMoon,
        Self::RosePineDawn,
        Self::OneDark,
        Self::SolarizedDark,
        Self::SolarizedLight,
        Self::GitHubDark,
        Self::GitHubLight,
        Self::Kanagawa,
    ];

    const fn metadata(self) -> ThemeMetadata {
        const fn entry(slug: &'static str, label: &'static str, dark: bool) -> ThemeMetadata {
            ThemeMetadata { slug, label, dark }
        }
        match self {
            Self::Default => entry("default", "Default Dark", true),
            Self::CatppuccinLatte => entry("catppuccin-latte", "Catppuccin Latte", false),
            Self::CatppuccinFrappe => entry("catppuccin-frappe", "Catppuccin Frappé", true),
            Self::CatppuccinMacchiato => {
                entry("catppuccin-macchiato", "Catppuccin Macchiato", true)
            }
            Self::CatppuccinMocha => entry("catppuccin-mocha", "Catppuccin Mocha", true),
            Self::TokyoNight => entry("tokyo-night", "Tokyo Night", true),
            Self::TokyoNightStorm => entry("tokyo-night-storm", "Tokyo Night Storm", true),
            Self::TokyoNightDay => entry("tokyo-night-day", "Tokyo Night Day", false),
            Self::GruvboxDark => entry("gruvbox-dark", "Gruvbox Dark", true),
            Self::GruvboxLight => entry("gruvbox-light", "Gruvbox Light", false),
            Self::Nord => entry("nord", "Nord", true),
            Self::Dracula => entry("dracula", "Dracula", true),
            Self::RosePine => entry("rose-pine", "Rosé Pine", true),
            Self::RosePineMoon => entry("rose-pine-moon", "Rosé Pine Moon", true),
            Self::RosePineDawn => entry("rose-pine-dawn", "Rosé Pine Dawn", false),
            Self::OneDark => entry("one-dark", "One Dark", true),
            Self::SolarizedDark => entry("solarized-dark", "Solarized Dark", true),
            Self::SolarizedLight => entry("solarized-light", "Solarized Light", false),
            Self::GitHubDark => entry("github-dark", "GitHub Dark", true),
            Self::GitHubLight => entry("github-light", "GitHub Light", false),
            Self::Kanagawa => entry("kanagawa", "Kanagawa", true),
            Self::Custom(theme) => entry(theme.slug.as_str(), theme.name.as_str(), theme.dark),
        }
    }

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

/// The values of `ui.theme`: a fixed theme, or `system` to follow
/// the OS appearance using `ui.light_theme` and `ui.dark_theme`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThemeSetting {
    /// A fixed theme.
    Fixed(ThemeId),
    /// `system`: follow the OS light/dark appearance.
    System,
}

impl Default for ThemeSetting {
    fn default() -> Self {
        Self::Fixed(ThemeId::Default)
    }
}

impl ThemeSetting {
    /// The built-in `ui.theme` options in display order: `Default`, `System`, then the
    /// remaining built-in themes in [`ThemeId::ALL`] order.
    pub const ALL: &[ThemeSetting] = &{
        assert!(matches!(ThemeId::ALL[0], ThemeId::Default));
        let mut settings = [Self::System; ThemeId::ALL.len() + 1];
        settings[0] = Self::Fixed(ThemeId::Default);
        let mut i = 1;
        while i < ThemeId::ALL.len() {
            settings[i + 1] = Self::Fixed(ThemeId::ALL[i]);
            i += 1;
        }
        settings
    };

    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Fixed(id) => id.as_str(),
            Self::System => "system",
        }
    }

    pub const fn label(&self) -> &'static str {
        match self {
            Self::Fixed(id) => id.label(),
            Self::System => "Follow system",
        }
    }

    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Fixed(ThemeId::Default))
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "system" => Some(Self::System),
            other => ThemeId::parse(other).map(Self::Fixed),
        }
    }

    /// The setting called `s`, its theme built in or among `custom`.
    pub fn find(s: &str, custom: &[ThemeId]) -> Option<Self> {
        Self::parse(s).or_else(|| ThemeId::find(s, custom).map(Self::Fixed))
    }

    /// Resolves the active theme for the current OS appearance.
    pub const fn resolve(self, system_dark: bool, light: ThemeId, dark: ThemeId) -> ThemeId {
        match self {
            Self::Fixed(id) => id,
            Self::System => {
                if system_dark {
                    dark
                } else {
                    light
                }
            }
        }
    }
}

impl std::fmt::Display for ThemeSetting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A personal command invoked from the palette or a key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Script {
    pub title: String,
    pub command: String,
}

/// The values of `terminal.popup_scope`: which popup shell ⌃F p shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PopupScope {
    /// `worktree`: each worktree has its own popup shell, started in it.
    #[default]
    Worktree,
    /// `global`: one popup shell for the whole app (one per profile, with
    /// that profile's accounts), started in the home directory and tied to
    /// no worktree, so it stays the same across worktree and project
    /// switches. The worktrees' own popup shells keep running, unshown,
    /// until the scope is `worktree` again.
    Global,
}

impl PopupScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worktree => "worktree",
            Self::Global => "global",
        }
    }
}

/// The values of `terminal.theme`: where terminals take their colours from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TerminalThemeSetting {
    /// `app`: the app theme's terminal colours (`ui.theme`).
    #[default]
    App,
    /// `ghostty`: the user's Ghostty config, read again whenever it or its
    /// theme file changes.
    Ghostty,
}

impl TerminalThemeSetting {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Ghostty => "ghostty",
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A terminal's colours as `#rrggbb` bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TerminalColors {
    pub foreground: [u8; 3],
    pub background: [u8; 3],
    /// What bold text in the default foreground is drawn in.
    pub bold: [u8; 3],
    pub cursor: [u8; 3],
    /// Text under a block cursor.
    pub cursor_text: [u8; 3],
    /// The background of selected text.
    pub selection: [u8; 3],
    /// Palette entries 0-15: normal then bright.
    pub ansi: [[u8; 3]; 16],
}

/// What `terminal.theme: ghostty` found: the terminal colours for each OS
/// appearance and where they came from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GhosttyTerminal {
    /// The Ghostty config files read, in the order they apply.
    pub files: Vec<String>,
    /// `theme` as the config writes it, e.g. `Dracula` or
    /// `light:Rose Pine Dawn,dark:Rose Pine`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// The colours while the OS appearance is dark.
    pub dark: TerminalColors,
    /// The colours while it is light; the same as `dark` unless `theme`
    /// names a theme for each.
    pub light: TerminalColors,
}

/// The values of `terminal.padding_color`, Ghostty's
/// `window-padding-color`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PaddingColor {
    /// `background`: the terminal's background, the program's own if it
    /// set one (OSC 11).
    Background,
    /// `extend`: each edge's padding takes the background of the cells
    /// beside it, so a full-screen program's colours reach the pane's
    /// edges. The space above the first row or below the last takes
    /// that row's background only when the whole row has one background
    /// that isn't the terminal's and no powerline glyph, so prompts and
    /// status lines don't spread into it; otherwise it takes the
    /// terminal's background.
    #[default]
    Extend,
    /// `extend-always`: like `extend`, without the exceptions.
    ExtendAlways,
}

impl PaddingColor {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Extend => "extend",
            Self::ExtendAlways => "extend-always",
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The font terminals are drawn in, which open terminals take up at once.
/// Its family is also that of code blocks, inline code, diffs and tool
/// output in chats; the app's own monospaced text, such as paths, branch
/// names and key hints, keeps the built-in family. Its size and line
/// height are the terminals' only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerminalFont {
    /// `terminal.font_family`: a monospaced font family, or a list of them
    /// tried in order, e.g. `[Iosevka, Menlo]`. The first installed one is
    /// used and the others draw what it lacks. One that isn't installed is
    /// left out with a warning, and the one used is a warning if it isn't
    /// monospaced. With no installed choice, `load` tries Ghostty
    /// then Alacritty for an installed monospaced family. Empty selects
    /// the first installed of [`TerminalFont::DEFAULT_STACK`].
    pub family: Vec<String>,
    /// `terminal.font_size`: the size in points, from
    /// [`TerminalFont::MIN_SIZE`] to [`TerminalFont::MAX_SIZE`]. Terminals
    /// don't follow `ui.text_size`: ⌘= and ⌘- with a terminal focused
    /// change their size from this, and ⌘0 goes back to it. Default 12.
    pub size: f32,
    /// `terminal.line_height`: the height of a line as a multiple of the
    /// size, from [`TerminalFont::MIN_LINE_HEIGHT`] to
    /// [`TerminalFont::MAX_LINE_HEIGHT`]; never less than the font's own.
    /// Default 1.5.
    pub line_height: f32,
}

// The sizes are checked to be finite numbers.
impl Eq for TerminalFont {}

impl TerminalFont {
    /// The families tried, in order, without a configured or inherited family.
    pub const DEFAULT_STACK: &[&str] = &["JetBrains Mono", "SF Mono", "Menlo"];
    pub const DEFAULT_SIZE: f32 = 12.;
    pub const MIN_SIZE: f32 = 6.;
    pub const MAX_SIZE: f32 = 72.;
    pub const DEFAULT_LINE_HEIGHT: f32 = 1.5;
    pub const MIN_LINE_HEIGHT: f32 = 1.;
    pub const MAX_LINE_HEIGHT: f32 = 3.;
    pub const FAMILY_KEY: &str = "terminal.font_family";
}

impl Default for TerminalFont {
    fn default() -> Self {
        Self {
            family: Vec::new(),
            size: Self::DEFAULT_SIZE,
            line_height: Self::DEFAULT_LINE_HEIGHT,
        }
    }
}

/// The values of `ui.usage_meters`. Either way a provider has one bar for
/// each window it reports, the five-hour one before the weekly one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UsageMeters {
    /// `columns`: upright bars side by side that fill from the bottom,
    /// without a figure.
    #[default]
    Columns,
    /// `stacked`: thin bars one over another, and one percentage: that of
    /// the window furthest ahead of its pace, or of the fullest while
    /// none is ahead.
    Stacked,
}

impl UsageMeters {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Columns => "columns",
            Self::Stacked => "stacked",
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The values of `ui.spinner`: how running agents and spinners animate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SpinnerStyle {
    /// `spinner`: the classic rotating arc (`status-running.svg`).
    #[default]
    Spinner,
    /// `pulse-bars`: three vertical bars undulating in a smooth wave.
    PulseBars,
    /// `neural-matrix`: a 3×3 dot grid with a diagonal brightness sweep.
    NeuralMatrix,
    /// `quad-stepper`: four rounded squares stepping clockwise with a trail.
    QuadStepper,
    /// `braille-trace`: a 6-dot braille perimeter trail.
    BrailleTrace,
    /// `breathing-core`: the status ring with a softly breathing inner core.
    BreathingCore,
    /// `log-tail`: ragged-left lines typing in and scrolling upward.
    LogTail,
}

impl SpinnerStyle {
    pub const ALL: &[Self] = &[
        Self::Spinner,
        Self::PulseBars,
        Self::NeuralMatrix,
        Self::QuadStepper,
        Self::BrailleTrace,
        Self::BreathingCore,
        Self::LogTail,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spinner => "spinner",
            Self::PulseBars => "pulse-bars",
            Self::NeuralMatrix => "neural-matrix",
            Self::QuadStepper => "quad-stepper",
            Self::BrailleTrace => "braille-trace",
            Self::BreathingCore => "breathing-core",
            Self::LogTail => "log-tail",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Spinner => "Spinner",
            Self::PulseBars => "Pulse bars",
            Self::NeuralMatrix => "Neural matrix",
            Self::QuadStepper => "Quad stepper",
            Self::BrailleTrace => "Braille trace",
            Self::BreathingCore => "Breathing core",
            Self::LogTail => "Log tail",
        }
    }

    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Spinner)
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|v| v.as_str() == s)
    }
}

impl std::fmt::Display for SpinnerStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The values of `ui.spinner_color`: either a theme-aware named colour from
/// the active colour scheme or an explicit `#rrggbb` hex colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SpinnerColor {
    /// `green`: the active scheme's running green (`run`).
    #[default]
    Green,
    /// `accent`: the active scheme's primary accent colour.
    Accent,
    /// `cyan`: a contrast-calibrated cyan/teal from the active scheme.
    Cyan,
    /// `amber`: the active scheme's warm amber (`wait`).
    Amber,
    /// `purple`: the active scheme's purple (`merged`).
    Purple,
    /// `coral`: the active scheme's orange/coral (`hot`).
    Coral,
    /// `neutral`: the active scheme's secondary text colour (`text2`).
    Neutral,
    /// An explicit `#rrggbb` colour from `config.yaml`.
    Hex { r: u8, g: u8, b: u8 },
}

impl SpinnerColor {
    /// The built-in theme-aware named colours in display order.
    pub const NAMED: &[Self] = &[
        Self::Green,
        Self::Accent,
        Self::Cyan,
        Self::Amber,
        Self::Purple,
        Self::Coral,
        Self::Neutral,
    ];

    pub const fn named_str(self) -> Option<&'static str> {
        match self {
            Self::Green => Some("green"),
            Self::Accent => Some("accent"),
            Self::Cyan => Some("cyan"),
            Self::Amber => Some("amber"),
            Self::Purple => Some("purple"),
            Self::Coral => Some("coral"),
            Self::Neutral => Some("neutral"),
            Self::Hex { .. } => None,
        }
    }

    pub const fn named_label(self) -> Option<&'static str> {
        match self {
            Self::Green => Some("Green"),
            Self::Accent => Some("Accent"),
            Self::Cyan => Some("Cyan"),
            Self::Amber => Some("Amber"),
            Self::Purple => Some("Purple"),
            Self::Coral => Some("Coral"),
            Self::Neutral => Some("Neutral"),
            Self::Hex { .. } => None,
        }
    }

    pub fn label(self) -> String {
        match self.named_label() {
            Some(label) => label.to_owned(),
            None => self.to_string(),
        }
    }

    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Green)
    }

    pub fn parse(s: &str) -> Option<Self> {
        if let Some(named) = Self::NAMED
            .iter()
            .copied()
            .find(|v| v.named_str() == Some(s))
        {
            return Some(named);
        }
        let hex = s.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Self::Hex { r, g, b })
    }
}

impl std::fmt::Display for SpinnerColor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Hex { r, g, b } => write!(f, "#{r:02x}{g:02x}{b:02x}"),
            other => f.write_str(other.named_str().unwrap_or("green")),
        }
    }
}

/// `notifications.sound`: the sounds alerts play, silent unless named.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSounds {
    pub needs_you: Option<NotificationSound>,
    pub finished: Option<NotificationSound>,
    pub shell: Option<NotificationSound>,
}

/// The platforms whose sounds differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundPlatform {
    /// System sounds in `/System/Library/Sounds`, files in `~/Library/Sounds`.
    MacOs,
    /// The freedesktop sound theme's sounds, files in
    /// `~/.local/share/sounds`.
    Linux,
    /// The sound scheme's event sounds, files in `%LOCALAPPDATA%\chasm\sounds`.
    Windows,
}

impl SoundPlatform {
    /// The platform this is built for.
    pub const CURRENT: Self = if cfg!(target_os = "macos") {
        Self::MacOs
    } else if cfg!(windows) {
        Self::Windows
    } else {
        Self::Linux
    };

    const ALL: [Self; 3] = [Self::MacOs, Self::Linux, Self::Windows];

    fn label(self) -> &'static str {
        match self {
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
            Self::Windows => "Windows",
        }
    }

    /// Its built-in sounds, each its name in config and its label.
    pub fn built_in(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::MacOs => NotificationSound::MACOS,
            Self::Linux => NotificationSound::FREEDESKTOP,
            Self::Windows => NotificationSound::WINDOWS,
        }
    }

    /// A few of its built-in names, for a message.
    fn examples(self) -> &'static str {
        match self {
            Self::MacOs => "Glass, Ping or Pop",
            Self::Linux => "message-new-instant, complete or bell",
            Self::Windows => "SystemNotification, SystemAsterisk or Notification.IM",
        }
    }

    /// The extensions of the sound files it plays.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::MacOs => &["wav", "aiff", "caf"],
            Self::Linux => &["wav", "oga", "ogg", "flac"],
            Self::Windows => &["wav"],
        }
    }

    /// Where the user's own sound files are, as the docs name it.
    pub fn user_dir(self) -> &'static str {
        match self {
            Self::MacOs => "~/Library/Sounds",
            Self::Linux => "~/.local/share/sounds",
            Self::Windows => "%LOCALAPPDATA%\\chasm\\sounds",
        }
    }
}

/// A built-in sound's name or the filename of a sound in the user's
/// sounds directory, both checked against [`SoundPlatform::CURRENT`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NotificationSound(String);

impl NotificationSound {
    /// macOS's system sounds, in `/System/Library/Sounds`.
    pub const MACOS: &[(&str, &str)] = &[
        ("Basso", "Basso"),
        ("Blow", "Blow"),
        ("Bottle", "Bottle"),
        ("Frog", "Frog"),
        ("Funk", "Funk"),
        ("Glass", "Glass"),
        ("Hero", "Hero"),
        ("Morse", "Morse"),
        ("Ping", "Ping"),
        ("Pop", "Pop"),
        ("Purr", "Purr"),
        ("Sosumi", "Sosumi"),
        ("Submarine", "Submarine"),
        ("Tink", "Tink"),
    ];

    /// Names from the freedesktop sound naming spec that suit an alert,
    /// found in the desktop's sound theme. A theme may lack some.
    pub const FREEDESKTOP: &[(&str, &str)] = &[
        ("alarm-clock-elapsed", "Alarm"),
        ("window-attention", "Attention"),
        ("bell", "Bell"),
        ("camera-shutter", "Camera shutter"),
        ("complete", "Complete"),
        ("network-connectivity-established", "Connected"),
        ("device-added", "Device added"),
        ("device-removed", "Device removed"),
        ("dialog-error", "Error"),
        ("completion-fail", "Failure"),
        ("phone-incoming-call", "Incoming call"),
        ("dialog-information", "Information"),
        ("service-login", "Log in"),
        ("service-logout", "Log out"),
        ("message", "Message"),
        ("message-new-email", "New email"),
        ("message-new-instant", "New message"),
        ("dialog-question", "Question"),
        ("completion-success", "Success"),
        ("dialog-warning", "Warning"),
    ];

    /// Windows's sound scheme events, played by alias.
    pub const WINDOWS: &[(&str, &str)] = &[
        ("SystemAsterisk", "Asterisk"),
        ("Notification.Reminder", "Calendar reminder"),
        ("SystemHand", "Critical stop"),
        ("SystemDefault", "Default beep"),
        ("SystemExclamation", "Exclamation"),
        ("Notification.IM", "Instant message"),
        ("Notification.Mail", "New mail"),
        ("SystemNotification", "Notification"),
        ("SystemQuestion", "Question"),
    ];

    pub fn name(&self) -> &str {
        &self.0
    }

    /// Whether it names one of this platform's built-in sounds rather
    /// than a file.
    pub fn is_built_in(&self) -> bool {
        (SoundPlatform::CURRENT.built_in().iter()).any(|(n, _)| *n == self.0)
    }

    /// What the user sees for `name`: a built-in's label, else `name`.
    pub fn label(name: &str) -> &str {
        (SoundPlatform::CURRENT.built_in().iter())
            .find(|(n, _)| *n == name)
            .map_or(name, |(_, label)| label)
    }

    fn is_file_name(text: &str) -> bool {
        text.rsplit_once('.').is_some_and(|(stem, _)| {
            !stem.is_empty()
                && !stem.starts_with('.')
                && !stem.contains(['/', '\\', ':'])
                && !stem.chars().any(char::is_control)
        })
    }

    /// Reads `text` as `platform`'s: one of its built-in names or a plain
    /// filename it can play.
    pub fn parse_for(text: &str, platform: SoundPlatform) -> Result<Self, String> {
        let names = || {
            let names: Vec<_> = platform.built_in().iter().map(|(n, _)| *n).collect();
            names.join(", ")
        };
        let files = || {
            let exts: Vec<_> = (platform.extensions().iter())
                .map(|e| format!(".{e}"))
                .collect();
            let exts = match exts.split_last() {
                Some((last, [])) => last.clone(),
                Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
                None => String::new(),
            };
            format!("a {exts} file in {}", platform.user_dir())
        };
        if platform.built_in().iter().any(|(n, _)| *n == text) {
            return Ok(Self(text.to_owned()));
        }
        if Self::is_file_name(text) {
            let (_, ext) = text.rsplit_once('.').unwrap_or_default();
            if platform
                .extensions()
                .contains(&ext.to_ascii_lowercase().as_str())
            {
                return Ok(Self(text.to_owned()));
            }
            return Err(format!(
                "{} can't play {text:?}, expected {}",
                platform.label(),
                files()
            ));
        }
        if let Some(other) = (SoundPlatform::ALL.iter())
            .find(|p| **p != platform && p.built_in().iter().any(|(n, _)| *n == text))
        {
            return Err(format!(
                "{text:?} is a {} sound; on {} use one of its own, such as {}, or {}",
                other.label(),
                platform.label(),
                platform.examples(),
                files()
            ));
        }
        Err(format!(
            "unknown {} sound {text:?}, expected one of {} or {}",
            platform.label(),
            names(),
            files()
        ))
    }
}

impl std::str::FromStr for NotificationSound {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        Self::parse_for(text, SoundPlatform::CURRENT)
    }
}

impl<'de> Deserialize<'de> for NotificationSound {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// The values of `sidebar.outside_processes`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OutsideProcesses {
    /// `all`: every one.
    All,
    /// `none`: none.
    #[default]
    None,
}

impl OutsideProcesses {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::None => "none",
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The values of `sidebar.sort`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SidebarSort {
    /// `manual`: the order the user arranged.
    #[default]
    Manual,
    /// `activity`: the most recently active first within each project;
    /// projects keep the order the user arranged.
    Activity,
}

impl SidebarSort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Activity => "activity",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "manual" => Some(Self::Manual),
            "activity" => Some(Self::Activity),
            _ => None,
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The values of `github.show_new` other than `auto`: which of a project's
/// open issues and pull requests count as new.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GithubLevel {
    /// `everything`: those opened since last looked, and those that involve
    /// the user.
    Everything,
    /// `for_me`: those that involve the user.
    ForMe,
    /// `off`: none, and GitHub isn't asked.
    Off,
}

impl GithubLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Everything => "everything",
            Self::ForMe => "for_me",
            Self::Off => "off",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Everything, Self::ForMe, Self::Off]
            .into_iter()
            .find(|l| l.as_str() == text)
    }
}

/// One of `github.issue_actions` or `github.pr_actions`: an agent to start
/// on an issue or pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAction {
    pub name: String,
    /// `{url}` and `{number}` stand for the item's.
    pub prompt: String,
    /// Runs in the main checkout instead of a new worktree.
    pub main: bool,
    /// Sends the prompt at once.
    pub send: bool,
    /// From the preset `agent` names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<Harness>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl GithubAction {
    pub fn prompt_for(&self, url: &str, number: u64) -> String {
        self.prompt
            .replace("{url}", url)
            .replace("{number}", &number.to_string())
    }
}

/// A problem with the file, or with another it goes with.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    /// From 1; `None` when the problem is the whole file's.
    pub line: Option<u32>,
    /// The key's dotted path, e.g. `retention.keep`.
    pub key: Option<String>,
    pub message: String,
    /// The file it is in when that isn't the config file, relative to the
    /// config file's directory: a theme's, `themes/mine.yaml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Severity {
    /// The file, or the key, isn't applied.
    Error,
    /// Applied, but likely not as meant: an unknown key, a font that
    /// isn't installed.
    Warning,
}

impl Diagnostic {
    pub fn warning(line: u32, key: &str, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            line: Some(line),
            key: Some(key.to_owned()),
            message: message.into(),
            file: None,
        }
    }

    pub fn error(line: Option<u32>, key: Option<String>, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            line,
            key,
            message: message.into(),
            file: None,
        }
    }

    /// The path of the file it is in, `config` being the config file's.
    pub fn path(&self, config: &str) -> String {
        match &self.file {
            Some(file) => std::path::Path::new(config)
                .with_file_name(file)
                .display()
                .to_string(),
            None => config.to_owned(),
        }
    }

    /// `file:line: key: message`, warnings marked as such; `config` is the
    /// config file's name or path.
    pub fn render(&self, config: &str) -> String {
        let mut out = self.path(config);
        if let Some(line) = self.line {
            out.push_str(&format!(":{line}"));
        }
        out.push_str(": ");
        if self.severity == Severity::Warning {
            out.push_str("warning: ");
        }
        if let Some(key) = &self.key {
            out.push_str(key);
            out.push_str(": ");
        }
        out.push_str(&self.message);
        out
    }
}

/// Where a key's effective value comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Source {
    Default,
    Ghostty,
    Alacritty,
    /// The file's top level.
    File,
    /// The running channel's entry under `channels`.
    Channel,
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Source::Default => "default",
            Source::Ghostty => "ghostty",
            Source::Alacritty => "alacritty",
            Source::File => "file",
            Source::Channel => "channel",
        })
    }
}

/// Why chasmd can't write a setting into the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lock {
    /// The running channel's entry sets it, so the top-level key wouldn't
    /// apply.
    Channel,
    /// The file writes it, or its section, in a form the editor that
    /// writes it (`with_setting`, or `with_project_root` for
    /// `project_roots`) doesn't edit.
    Form,
}

/// A setting as the app's settings page shows it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Setting {
    pub key: String,
    /// The value in force as the file would spell it, or what the default
    /// is in words when `unset`.
    pub value: String,
    /// The key has no value of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unset: bool,
    pub source: Source,
    /// The line that sets a fixed key, where the file does; for an entry
    /// of a section keyed by the user's own names, its top-level
    /// section's line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// Why its editor would refuse it; `None` for a key it can write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<Lock>,
}

#[cfg(test)]
mod sound_tests {
    use super::{NotificationSound, SoundPlatform};

    fn parse(text: &str, platform: SoundPlatform) -> Result<String, String> {
        NotificationSound::parse_for(text, platform).map(|s| s.name().to_owned())
    }

    #[test]
    fn each_platform_takes_its_own_names_and_files() {
        use SoundPlatform::*;
        for (text, platform) in [
            ("Glass", MacOs),
            ("chime.aiff", MacOs),
            ("tone.caf", MacOs),
            ("message-new-instant", Linux),
            ("chime.oga", Linux),
            ("chime.ogg", Linux),
            ("chime.flac", Linux),
            ("A chime.wav", Linux),
            ("SystemNotification", Windows),
            ("Notification.IM", Windows),
            ("chime.WAV", Windows),
        ] {
            assert_eq!(parse(text, platform).as_deref(), Ok(text), "{text}");
        }
    }

    #[test]
    fn another_platforms_name_says_whose_it_is() {
        use SoundPlatform::*;
        let err = parse("Glass", Linux).unwrap_err();
        assert_eq!(
            err,
            "\"Glass\" is a macOS sound; on Linux use one of its own, such as \
             message-new-instant, complete or bell, or a .wav, .oga, .ogg or .flac file in \
             ~/.local/share/sounds"
        );
        let err = parse("complete", MacOs).unwrap_err();
        assert!(
            err.starts_with("\"complete\" is a Linux sound; on macOS"),
            "{err}"
        );
        let err = parse("SystemHand", Linux).unwrap_err();
        assert!(
            err.starts_with("\"SystemHand\" is a Windows sound"),
            "{err}"
        );
    }

    #[test]
    fn files_a_platform_cant_play_are_refused() {
        use SoundPlatform::*;
        assert_eq!(
            parse("chime.aiff", Linux).unwrap_err(),
            "Linux can't play \"chime.aiff\", expected a .wav, .oga, .ogg or .flac file \
             in ~/.local/share/sounds"
        );
        assert!(parse("chime.oga", MacOs).is_err());
        assert!(parse("chime.ogg", Windows).is_err());
        for bad in ["../x.wav", "/tmp/x.wav", ".wav", "", "Nope"] {
            assert!(parse(bad, Linux).is_err(), "{bad}");
        }
        assert!(
            parse("Nope", Linux)
                .unwrap_err()
                .starts_with("unknown Linux sound \"Nope\"")
        );
    }
}
