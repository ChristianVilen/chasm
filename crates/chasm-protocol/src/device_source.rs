//! What is on a device's screen with the code that made it: what the
//! device pane's inspect mode and `chasm device source` show.
//!
//! Where a view comes from isn't always known to the line. A
//! [`DeviceSource`] says how sure it is, and what shows it has to as well.
//!
//! Names and texts are the app's: data, free of control characters and of
//! limited length, never what Chasm says.

use serde::{Deserialize, Serialize};

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// The front app's screen, taken at one moment.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DeviceInspection {
    /// The app's bundle ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Chasm didn't launch the app, and so can't link its views to code.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outside: bool,
    /// Width and height in points, as the interface is turned.
    pub size: [i32; 2],
    /// Each after the one it is in, and what is drawn later later.
    pub parts: Vec<DevicePart>,
    /// Why sources are missing or less exact than they could be, each a
    /// sentence of Chasm's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// One view on the screen.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DevicePart {
    /// The one it is in, as an index in [`DeviceInspection::parts`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    /// Its type's name, such as `UILabel`, `Text` or `Badge`.
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The app's own name for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    /// Left, top, width and height in points: what can be seen of it.
    pub frame: [f32; 4],
    /// It draws something itself, and doesn't only hold others.
    #[serde(default, skip_serializing_if = "is_default")]
    pub draws: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<DeviceSource>,
}

/// How sure a [`DeviceSource`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SourceCertainty {
    /// It may be this, by its text or by what else is there.
    Guess,
    /// The file, or the declaration, of the view it is part of.
    File,
    /// The line of what it is in: a framework made this part of it.
    Near,
    /// This line made it.
    Line,
}

impl SourceCertainty {
    /// What the place is, for people and agents to read.
    pub fn words(self) -> &'static str {
        match self {
            Self::Line => "exact line",
            Self::Near => "line of what it is in",
            Self::File => "its view's file",
            Self::Guess => "a guess",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSource {
    #[serde(flatten)]
    pub at: DevicePlace,
    pub certainty: SourceCertainty,
    /// The app's view it is, or is part of, such as `ItemRow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// Where that view is declared, if `at` is elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared: Option<DevicePlace>,
    /// What called the code at `at`, or uses the view, nearest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callers: Vec<DevicePlace>,
    /// Where the view is used in the project. Which of them this is isn't
    /// known.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<DevicePlace>,
    /// The file was edited after the app was built, so lines may have
    /// moved.
    #[serde(default, skip_serializing_if = "is_default")]
    pub edited: bool,
}

/// A place in the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DevicePlace {
    /// Relative to the worktree, with `/` between names.
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    /// The function there, such as `ListViewController.viewDidLoad()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
}

impl std::fmt::Display for DevicePlace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.file)?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        Ok(())
    }
}

impl DeviceInspection {
    /// The part a person means by a point on the screen: of those drawn
    /// there the one on top, else the smallest that holds it.
    pub fn at(&self, x: f32, y: f32) -> Option<usize> {
        let holds = |p: &DevicePart| {
            let [l, t, w, h] = p.frame;
            x >= l && y >= t && x < l + w && y < t + h
        };
        let here = || (self.parts.iter().enumerate()).filter(|(_, p)| holds(p));
        let area = |p: &DevicePart| p.frame[2] * p.frame[3];
        here().rfind(|(_, p)| p.draws).map(|(i, _)| i).or_else(|| {
            here()
                .min_by(|a, b| area(a.1).total_cmp(&area(b.1)))
                .map(|(i, _)| i)
        })
    }

    /// A part and those it is in, innermost first.
    pub fn within(&self, part: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(Some(part).filter(|i| *i < self.parts.len()), |i| {
            // A parent comes first, so this ends whatever it was sent.
            let parent = self.parts[*i].parent? as usize;
            (parent < *i).then_some(parent)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(parent: Option<u32>, frame: [f32; 4], draws: bool) -> DevicePart {
        DevicePart {
            parent,
            frame,
            draws,
            ..DevicePart::default()
        }
    }

    #[test]
    fn a_point_means_what_is_drawn_on_top_of_it() {
        let screen = DeviceInspection {
            parts: vec![
                part(None, [0., 0., 100., 100.], true),
                part(Some(0), [10., 10., 50., 50.], false),
                part(Some(1), [20., 20., 10., 10.], true),
                // Holds nothing and draws nothing, over all.
                part(None, [0., 0., 100., 100.], false),
            ],
            ..DeviceInspection::default()
        };
        assert_eq!(screen.at(25., 25.), Some(2));
        assert_eq!(screen.at(12., 12.), Some(0));
        assert_eq!(screen.at(100., 5.), None);
        assert_eq!(screen.within(2).collect::<Vec<_>>(), [2, 1, 0]);
        assert_eq!(screen.within(9).count(), 0);
    }

    #[test]
    fn a_point_on_nothing_drawn_means_the_smallest_there() {
        let screen = DeviceInspection {
            parts: vec![
                part(None, [0., 0., 100., 100.], false),
                part(Some(0), [0., 0., 50., 50.], false),
                part(Some(0), [0., 0., 80., 80.], false),
            ],
            ..DeviceInspection::default()
        };
        assert_eq!(screen.at(1., 1.), Some(1));
    }

    #[test]
    fn certainty_is_ordered() {
        use SourceCertainty::*;
        assert!(Line > Near && Near > File && File > Guess);
    }
}
