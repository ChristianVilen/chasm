//! `popups` and `popup_sizes`: commands the window runs over itself, bound
//! to keys by `keys`.
//!
//! ```yaml
//! popups:
//!   files:
//!     command: chasm-file-picker
//!     title: files
//!     size: 60%
//!   aven-add:
//!     command: aven tui --add-task-only
//!     size: { width: 120, height: 30 }
//!     dir: worktree
//! ```
//!
//! `title` is how the ⌃F card names the popup; it defaults to the popup's
//! name.
//!
//! A command that exits 0 closes its popup and delivers what it wrote to
//! `$CHASM_POPUP_OUTPUT`. Exiting 130 or by SIGINT, as `fzf` does when
//! cancelled, closes it with nothing delivered. Any other exit keeps the
//! popup open with the status until a key, so its error can be read.
//!
//! `terminal.popup_size` sizes the popup shell (⌃F p) the same way, and
//! defaults to `big`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A popup: the command, where it runs, how big it is, and how its
/// result is inserted into a terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Popup {
    /// `command`: one `-c` argument to the user's shell, with a key's
    /// arguments appended after a space.
    pub command: String,
    /// `dir`. Default [`Dir::Pane`].
    pub dir: Dir,
    /// `size`. Default the preset `medium`.
    pub size: SizeSpec,
    /// `paste`. Default [`Paste::Paste`].
    pub paste: Paste,
    /// `title`: what the ⌃F card calls it; `None` shows its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Where a popup's command runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dir {
    /// The directory of the pane it was opened from: a terminal's, a
    /// composer's session's, else the worktree's root.
    Pane,
    /// The selected worktree's root.
    Worktree,
    /// The repository's main checkout.
    Project,
    /// A path as written: `~` stands for the home directory, a relative
    /// one is relative to the pane's directory.
    Path(String),
}

/// How a popup's result enters a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Paste {
    /// As a paste, which brackets when the program asked for it.
    Paste,
    /// As typed input.
    Typed,
}

/// One axis of a size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dim {
    /// Percent of the window, 1 to 100.
    Percent(u8),
    /// Terminal cells.
    Cells(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dims {
    pub width: Dim,
    pub height: Dim,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SizeSpec {
    /// A preset by name: [`PRESETS`], or one of `popup_sizes`.
    Preset(String),
    Dims(Dims),
}

pub const DEFAULT_PRESET: &str = "medium";

/// The default size of the popup shell, `terminal.popup_size`.
pub const POPUP_SHELL_PRESET: &str = "big";

/// The built-in presets, as a percentage of the window.
pub const PRESETS: &[(&str, u8)] = &[("small", 40), ("medium", 60), ("big", 80), ("large", 92)];

/// A preset never gets smaller than this many cells, window permitting.
const MIN_PRESET: (u16, u16) = (60, 16);

impl SizeSpec {
    /// `(columns, rows)` in a window of `window` columns and rows, where
    /// `presets` are the file's `popup_sizes`.
    pub fn resolve(&self, presets: &BTreeMap<String, Dims>, window: (u16, u16)) -> (u16, u16) {
        let (dims, preset) = match self {
            SizeSpec::Dims(d) => (*d, false),
            SizeSpec::Preset(name) => {
                let found = presets
                    .get(name)
                    .copied()
                    .or_else(|| {
                        PRESETS
                            .iter()
                            .find(|(n, _)| n == name)
                            .map(|(_, p)| Dims::percent(*p))
                    })
                    .unwrap_or_else(|| {
                        let medium = PRESETS.iter().find(|(n, _)| *n == DEFAULT_PRESET);
                        Dims::percent(medium.map_or(60, |(_, p)| *p))
                    });
                (found, true)
            }
        };
        let axis = |dim: Dim, total: u16, floor: u16| {
            let cells = match dim {
                Dim::Percent(p) => u32::from(total) * u32::from(p) / 100,
                Dim::Cells(n) => u32::from(n),
            };
            let cells = u16::try_from(cells).unwrap_or(u16::MAX);
            cells.max(floor).min(total).max(1)
        };
        let (min_w, min_h) = if preset { MIN_PRESET } else { (1, 1) };
        (
            axis(dims.width, window.0, min_w),
            axis(dims.height, window.1, min_h),
        )
    }
}

/// A size as the file writes it.
pub(crate) fn show_size(size: &SizeSpec) -> String {
    match size {
        SizeSpec::Preset(name) => name.clone(),
        SizeSpec::Dims(dims) => show_dims(*dims),
    }
}

/// Dimensions as the file writes them: one value when both are the same.
pub(crate) fn show_dims(dims: Dims) -> String {
    let dim = |d: Dim| match d {
        Dim::Percent(p) => format!("{p}%"),
        Dim::Cells(n) => n.to_string(),
    };
    if dims.width == dims.height {
        dim(dims.width)
    } else {
        format!(
            "{{ width: {}, height: {} }}",
            dim(dims.width),
            dim(dims.height)
        )
    }
}

impl Dims {
    pub fn percent(p: u8) -> Self {
        Self {
            width: Dim::Percent(p),
            height: Dim::Percent(p),
        }
    }
}

impl Default for SizeSpec {
    fn default() -> Self {
        SizeSpec::Preset(DEFAULT_PRESET.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_scale_with_the_window_and_clamp_to_it() {
        let window = (200, 60);
        let big = SizeSpec::Preset("big".into()).resolve(&BTreeMap::new(), window);
        assert_eq!(big, (160, 48));
        let cells = SizeSpec::Dims(Dims {
            width: Dim::Cells(120),
            height: Dim::Percent(50),
        });
        assert_eq!(cells.resolve(&BTreeMap::new(), window), (120, 30));
        assert_eq!(cells.resolve(&BTreeMap::new(), (100, 20)), (100, 10));
        // A preset keeps a floor in cells, but never exceeds the window.
        assert_eq!(
            SizeSpec::Preset("small".into()).resolve(&BTreeMap::new(), (100, 30)),
            (60, 16)
        );
        assert_eq!(
            SizeSpec::Preset("small".into()).resolve(&BTreeMap::new(), (50, 10)),
            (50, 10)
        );
    }

    #[test]
    fn file_presets_override_built_in_ones() {
        let presets = BTreeMap::from([("big".to_owned(), Dims::percent(50))]);
        assert_eq!(
            SizeSpec::Preset("big".into()).resolve(&presets, (200, 60)),
            (100, 30)
        );
        // An unknown name is the default preset.
        assert_eq!(
            SizeSpec::Preset("nope".into()).resolve(&BTreeMap::new(), (200, 60)),
            (120, 36)
        );
    }
}
