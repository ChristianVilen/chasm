//! `terminal.font_family` checked against the installed fonts: each family
//! that isn't installed is a warning naming it and the family used
//! instead, and the config keeps only the installed ones. A family in use
//! that isn't monospaced is a warning too.

use crate::yaml::{Kind, Node};
use crate::{Merge, TerminalFont, scalar};

/// What the fonts named in the file are checked against.
pub trait Fonts {
    /// The font families installed, as they are named; `None` where they
    /// can't be listed, and then every family is taken as installed and
    /// monospaced.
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

impl Merge<'_> {
    /// Keeps the installed families of the `terminal.font_family` in
    /// force, warning about each of the others.
    pub(crate) fn check_fonts(&mut self) {
        let Some((label, lines)) = self.font_lines.take() else {
            return;
        };
        let fonts = self.fonts;
        let Some(installed) = fonts.installed() else {
            return;
        };
        let font = &mut self.config.terminal.font;
        let mut found: Vec<String> = Vec::new();
        let mut first_line = None;
        let mut missing = Vec::new();
        for (family, line) in font.family.iter().zip(lines) {
            match find(&installed, family) {
                Some(name) if !found.contains(name) => {
                    first_line.get_or_insert(line);
                    found.push(name.clone());
                }
                Some(_) => {}
                None => missing.push((family.clone(), line)),
            }
        }
        let used = match found.first() {
            Some(first) => format!("{first:?}"),
            None => "the built-in font".to_owned(),
        };
        if found.is_empty() {
            self.sources.remove(TerminalFont::FAMILY_KEY);
        }
        let proportional = (found.first())
            .filter(|first| !fonts.monospaced(first))
            .cloned();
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
