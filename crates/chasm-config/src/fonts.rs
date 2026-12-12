//! `terminal.font_family` checked against the installed fonts: each family
//! that isn't installed is a warning naming it and the family used
//! instead, and the config keeps only the installed ones. A family in use
//! that isn't monospaced is a warning too.

use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::yaml::{Kind, Node};
use crate::{Merge, Source, TerminalFont, scalar};

/// What the fonts named in the file are checked against.
pub trait Fonts {
    /// The font families installed, as they are named; `None` where they
    /// can't be listed. In that case explicit families are trusted and
    /// external families are skipped.
    fn installed(&self) -> Option<Vec<String>>;
    /// Whether the installed `family` draws every character the same
    /// width.
    fn monospaced(&self, family: &str) -> bool;
}

/// The fonts of the system chasm runs on.
pub struct SystemFonts;

impl Fonts for SystemFonts {
    fn installed(&self) -> Option<Vec<String>> {
        #[cfg(target_os = "macos")]
        {
            let names = core_text::font_manager::copy_available_font_family_names();
            Some(names.iter().map(|name| name.to_string()).collect())
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn monospaced(&self, family: &str) -> bool {
        #[cfg(target_os = "macos")]
        {
            mac::monospaced(family)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = family;
            true
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use core_foundation::base::TCFType;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::string::CFString;
    use core_text::font_descriptor::{SymbolicTraitAccessors, kCTFontFamilyNameAttribute};

    /// The family's regular face says it is fixed pitch, or draws `i`,
    /// `M`, `W` and `.` the same width, as fonts that don't say so do.
    pub(super) fn monospaced(family: &str) -> bool {
        // SAFETY: a constant CoreText string, retained by the wrapper.
        let attribute = unsafe { CFString::wrap_under_get_rule(kCTFontFamilyNameAttribute) };
        let name = CFString::new(family);
        let attributes = CFDictionary::from_CFType_pairs(&[(attribute, name.as_CFType())]);
        let descriptor = core_text::font_descriptor::new_from_attributes(&attributes);
        let font = core_text::font::new_from_descriptor(&descriptor, 12.);
        if font.symbolic_traits().is_monospace() {
            return true;
        }
        let advances: Vec<f64> = ['i', 'M', 'W', '.']
            .iter()
            .map(|&c| {
                let character = c as u16;
                let mut glyph = 0u16;
                // SAFETY: one character in, one glyph out; a null
                // advances array asks only for the total.
                unsafe {
                    font.get_glyphs_for_characters(&character, &mut glyph, 1);
                    font.get_advances_for_glyphs(0, &glyph, std::ptr::null_mut(), 1)
                }
            })
            .collect();
        advances.windows(2).all(|w| (w[0] - w[1]).abs() < 0.01)
    }
}

/// `family`'s name as installed, matched ignoring ASCII case.
fn find<'a>(installed: &'a [String], family: &str) -> Option<&'a String> {
    installed
        .iter()
        .find(|name| name.eq_ignore_ascii_case(family))
}

/// A family name or a list of them.
pub(crate) fn families(node: &Node) -> Result<Vec<String>, String> {
    const EXPECTED: &str = "a font family or a list of them";
    let items = match &node.kind {
        Kind::Seq(items) if items.is_empty() => {
            return Err(format!("expected {EXPECTED}, not an empty list"));
        }
        Kind::Seq(items) => items.iter().collect(),
        _ => vec![node],
    };
    items
        .into_iter()
        .map(|item| {
            let name = scalar(item, EXPECTED)?.trim().to_owned();
            if name.is_empty() {
                return Err(format!("expected {EXPECTED}, not an empty string"));
            }
            Ok(name)
        })
        .collect()
}

/// Only read small regular files. Check again after opening and bound
/// the read in case the path is replaced or the file grows.
fn read_config(path: &Path) -> Option<String> {
    const LIMIT: u64 = 256 * 1024;
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let bytes = file.take(LIMIT + 1).read_to_string(&mut text).ok()?;
    (bytes <= LIMIT as usize).then_some(text)
}

/// Ghostty appends across files. An empty assignment clears even
/// families from earlier files, so finish the list before choosing.
fn ghostty(home: &Path, xdg: &Path) -> Vec<String> {
    let mut families = Vec::new();
    let support = home.join("Library/Application Support/com.mitchellh.ghostty");
    let dirs = [
        Some(xdg.join("ghostty")),
        cfg!(target_os = "macos").then_some(support),
    ];
    for dir in dirs.into_iter().flatten() {
        for name in ["config", "config.ghostty"] {
            let Some(text) = read_config(&dir.join(name)) else {
                continue;
            };
            for line in text.lines() {
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                if key.trim() != "font-family" {
                    continue;
                }
                let value = value.trim();
                let family = value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(value);
                if family.is_empty() {
                    families.clear();
                } else {
                    families.push(family.to_owned());
                }
            }
        }
    }
    families
}

fn alacritty(home: &Path, xdg: &Path) -> Option<String> {
    let path = [
        xdg.join("alacritty/alacritty.toml"),
        xdg.join("alacritty.toml"),
        home.join(".config/alacritty/alacritty.toml"),
        home.join(".alacritty.toml"),
    ]
    .into_iter()
    .find(|p| p.exists())?;
    let config: toml::Table = toml::from_str(&read_config(&path)?).ok()?;
    Some(
        config
            .get("font")?
            .get("normal")?
            .get("family")?
            .as_str()?
            .to_owned(),
    )
}

fn inherited(
    home: &Path,
    xdg: &Path,
    usable: impl Fn(&str) -> Option<String>,
) -> Option<(Source, String)> {
    for family in ghostty(home, xdg) {
        if let Some(name) = usable(&family) {
            return Some((Source::Ghostty, name));
        }
    }
    usable(&alacritty(home, xdg)?).map(|name| (Source::Alacritty, name))
}

impl Merge<'_> {
    /// Keeps the installed families of the `terminal.font_family` in
    /// force, warning about each of the others. Only file loads pass an
    /// XDG directory to look for an inherited default.
    pub(crate) fn check_fonts(&mut self, xdg: Option<&Path>) {
        let fonts = self.fonts;
        let installed = std::cell::LazyCell::new(|| fonts.installed());
        let (label, lines) = self.font_lines.take().unwrap_or_default();
        let font = &mut self.config.terminal.font;
        let mut found: Vec<String> = Vec::new();
        let mut first_line = None;
        let mut missing = Vec::new();
        for (family, line) in font.family.iter().zip(lines) {
            let Some(installed) = installed.as_deref() else {
                return;
            };
            match find(installed, family) {
                Some(name) if !found.contains(name) => {
                    first_line.get_or_insert(line);
                    found.push(name.clone());
                }
                Some(_) => {}
                None => missing.push((family.clone(), line)),
            }
        }
        let proportional = (found.first())
            .filter(|first| !fonts.monospaced(first))
            .cloned();
        if found.is_empty() {
            self.sources.remove(TerminalFont::FAMILY_KEY);
            let usable = |family: &str| {
                let name = find(installed.as_deref()?, family)?;
                fonts.monospaced(name).then(|| name.clone())
            };
            if let Some((source, name)) = xdg.and_then(|dir| inherited(self.home, dir, usable)) {
                self.sources.insert(TerminalFont::FAMILY_KEY, source);
                found.push(name);
            }
        }
        let used = match found.first() {
            Some(first) => format!("{first:?}"),
            None => "the built-in font".to_owned(),
        };
        font.family = found;
        for (family, line) in missing {
            self.warning(
                line,
                &label,
                format!("font family {family:?} is not installed; using {used}"),
            );
        }
        if let (Some(family), Some(line)) = (proportional, first_line) {
            self.warning(
                line,
                &label,
                format!(
                    "font family {family:?} is not monospaced, so terminal columns won't line up"
                ),
            );
        }
    }

    /// Remembers where the `terminal.font_family` in force was written.
    pub(crate) fn note_font_family(&mut self, node: &Node, label: &str) {
        let lines = match &node.kind {
            Kind::Seq(items) => items.iter().map(|item| item.line).collect(),
            _ => vec![node.line],
        };
        self.font_lines = Some((label.to_owned(), lines));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::{Fonts, SystemFonts};

    #[test]
    fn the_system_lists_its_fonts() {
        let installed = SystemFonts.installed().unwrap();
        assert!(
            installed.iter().any(|name| name == "Menlo"),
            "{installed:?}"
        );
    }

    #[test]
    fn the_system_tells_monospaced_fonts() {
        assert!(SystemFonts.monospaced("Menlo"));
        assert!(SystemFonts.monospaced("Courier New"));
        assert!(!SystemFonts.monospaced("Helvetica"));
        assert!(!SystemFonts.monospaced("Times New Roman"));
    }
}
