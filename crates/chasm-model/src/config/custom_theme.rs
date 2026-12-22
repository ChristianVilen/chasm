//! A colour theme the user wrote as a file, as far as the file says it:
//! the app derives the rest of the colours.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;

use serde::{Deserialize, Deserializer, Serialize};

/// Red, green and blue bytes.
pub type Rgb = [u8; 3];

/// A theme file's name and colours. Themes are interned
/// ([`CustomTheme::intern`]) so that [`super::ThemeId`] stays a small
/// `Copy` value that says all there is to know of the theme: two readings
/// of a file whose colours changed between them are different IDs of the
/// same name.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CustomTheme {
    /// The file's name without its extension: what `ui.theme` says.
    pub slug: String,
    /// What the pickers call it.
    pub name: String,
    /// Whether its background is darker than its foreground.
    pub dark: bool,
    pub colors: CustomColors,
}

/// The colours a theme file gives. Those it may leave out are derived
/// from the others.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CustomColors {
    pub background: Rgb,
    pub foreground: Rgb,
    pub accent: Rgb,
    pub red: Rgb,
    pub green: Rgb,
    pub yellow: Rgb,
    pub purple: Rgb,
    pub cyan: Rgb,
    pub orange: Option<Rgb>,
    /// The sidebar and other panels beside the background.
    pub panel: Option<Rgb>,
    /// Menus, popovers and prompts, above the background.
    pub raised: Option<Rgb>,
    /// A row under the pointer.
    pub hover: Option<Rgb>,
    /// The selected row.
    pub selected: Option<Rgb>,
    pub border: Option<Rgb>,
    /// Secondary text.
    pub muted: Option<Rgb>,
    /// An agent's question to the user.
    pub question: Option<Rgb>,
    /// Highlighted code's colours, by their names in [`SYNTAX_ROLES`].
    pub syntax: BTreeMap<String, Rgb>,
    pub terminal: CustomTerminal,
}

/// The keys of a theme file's `syntax` colours.
pub const SYNTAX_ROLES: [&str; 36] = [
    "keyword",
    "import",
    "return",
    "declaration",
    "function_keyword",
    "operator",
    "punctuation",
    "tag_punctuation",
    "string",
    "escape",
    "regexp",
    "number",
    "boolean",
    "constant",
    "type",
    "builtin_type",
    "function",
    "builtin_function",
    "macro",
    "identifier",
    "variable",
    "builtin_variable",
    "parameter",
    "property",
    "key",
    "tag",
    "attribute",
    "annotation",
    "comment",
    "heading",
    "list_marker",
    "inserted",
    "deleted",
    "changed",
    "diff_range",
    "invalid",
];

/// A theme file's `terminal` colours, each in place of a derived one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CustomTerminal {
    pub background: Option<Rgb>,
    pub foreground: Option<Rgb>,
    pub cursor: Option<Rgb>,
    pub selection: Option<Rgb>,
    /// ANSI colours 0 to 7, then the bright ones.
    pub ansi: [Option<Rgb>; 16],
}

impl CustomTheme {
    /// The one shared copy of this theme, kept for as long as the process
    /// runs: a few hundred bytes for each version of a file it reads.
    pub fn intern(self) -> &'static Self {
        static THEMES: Mutex<Option<HashSet<&'static CustomTheme>>> = Mutex::new(None);
        let mut themes = THEMES.lock().unwrap_or_else(|e| e.into_inner());
        let themes = themes.get_or_insert_default();
        if let Some(theme) = themes.get(&self) {
            return theme;
        }
        let theme: &'static Self = Box::leak(Box::new(self));
        themes.insert(theme);
        theme
    }
}

/// Reads a theme and interns it.
pub(super) fn interned<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<&'static CustomTheme, D::Error> {
    CustomTheme::deserialize(deserializer).map(CustomTheme::intern)
}

#[cfg(test)]
mod tests {
    use super::super::ThemeId;
    use super::*;

    #[test]
    fn a_theme_reads_back_as_the_same_id_and_a_changed_one_as_another() {
        let theme = CustomTheme {
            slug: "mine".into(),
            name: "Mine".into(),
            dark: true,
            colors: CustomColors::default(),
        };
        let id = ThemeId::Custom(theme.clone().intern());
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<ThemeId>(&json).unwrap(), id);
        assert_eq!(
            (id.as_str(), id.label(), id.is_dark()),
            ("mine", "Mine", true)
        );

        let mut edited = theme;
        edited.colors.accent = [1, 2, 3];
        let edited = ThemeId::Custom(edited.intern());
        assert_ne!(edited, id);
        assert!(edited.same_name(id));
        assert_eq!(ThemeId::find("mine", &[edited]), Some(edited));
        assert_eq!(ThemeId::find("nord", &[edited]), Some(ThemeId::Nord));
        assert_eq!(ThemeId::find("other", &[edited]), None);
    }
}
