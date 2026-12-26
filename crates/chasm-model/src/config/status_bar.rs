//! What stands in the app's status bar and in which order: the names in
//! `status_bar.left` and `status_bar.right`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// One of the things Chasm itself shows in the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BarPart {
    /// `connection`: whether the app is connected to chasmd.
    Connection,
    /// `agents`: how many sessions there are, and which agents need the user.
    Agents,
    /// `memory`: what Chasm and its agents use.
    Memory,
    /// `pull_request`: that of the worktree shown.
    PullRequest,
    /// `update`: that there is a new version.
    Update,
    /// `usage`: how much of each provider's plan is used.
    Usage,
}

impl BarPart {
    pub const ALL: [Self; 6] = [
        Self::Connection,
        Self::Agents,
        Self::Memory,
        Self::PullRequest,
        Self::Update,
        Self::Usage,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connection => "connection",
            Self::Agents => "agents",
            Self::Memory => "memory",
            Self::PullRequest => "pull_request",
            Self::Update => "update",
            Self::Usage => "usage",
        }
    }
}

/// A name in the lists: a word is one of Chasm's own parts, and anything
/// with a dot in it a program in the `statusbar` folder, `./clock` for one
/// whose file name has none. So a part added later never takes the name of
/// a program.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum BarEntry {
    Part(BarPart),
    /// A program, by its file name.
    Program(String),
}

impl BarEntry {
    /// The file name of the program it is.
    pub fn program(&self) -> Option<&str> {
        match self {
            Self::Program(file) => Some(file),
            Self::Part(_) => None,
        }
    }
}

impl fmt::Display for BarEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Part(part) => f.write_str(part.as_str()),
            Self::Program(file) if file.contains('.') => f.write_str(file),
            Self::Program(file) => write!(f, "./{file}"),
        }
    }
}

impl FromStr for BarEntry {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if let Some(part) = BarPart::ALL.into_iter().find(|p| p.as_str() == text) {
            return Ok(Self::Part(part));
        }
        let file = text.strip_prefix("./");
        if file.is_none() && !text.contains('.') && !text.is_empty() {
            let parts: Vec<_> = BarPart::ALL.iter().map(|p| p.as_str()).collect();
            return Err(format!(
                "nothing is called {text:?}: Chasm's own are {}, and a program goes by its file \
                 name, or as ./{text} if that has no dot",
                parts.join(", ")
            ));
        }
        let file = file.unwrap_or(text);
        if matches!(file, "" | "." | "..") || file.contains(['/', '\n']) {
            return Err(format!(
                "{text:?} isn't the name of a file in the statusbar folder"
            ));
        }
        Ok(Self::Program(file.to_owned()))
    }
}

impl TryFrom<String> for BarEntry {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<BarEntry> for String {
    fn from(entry: BarEntry) -> Self {
        entry.to_string()
    }
}

/// An end of the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BarSide {
    Left,
    Right,
}

/// Where an entry goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BarMove {
    /// Into the bar, on `side` if one is given: it stays where it is if it
    /// is there, one of Chasm's own returns to its usual place, and a
    /// program goes next to the middle, at the left by default.
    Show {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        side: Option<BarSide>,
    },
    /// Before `before` on `side`, or at that side's end.
    To {
        side: BarSide,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<BarEntry>,
    },
    /// Out of the bar.
    Hide {},
}

/// What stands in the status bar, from left to right at either end. Nothing
/// is in it twice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarLayout {
    pub left: Vec<BarEntry>,
    pub right: Vec<BarEntry>,
}

const LEFT: [BarPart; 4] = [
    BarPart::Connection,
    BarPart::Agents,
    BarPart::Memory,
    BarPart::PullRequest,
];
const RIGHT: [BarPart; 2] = [BarPart::Update, BarPart::Usage];

impl Default for BarLayout {
    fn default() -> Self {
        Self {
            left: LEFT.map(BarEntry::Part).into(),
            right: RIGHT.map(BarEntry::Part).into(),
        }
    }
}

impl BarLayout {
    /// The layout of a config that sets these sides. One it leaves out has
    /// its usual parts, but for those the other side lists.
    pub fn of(left: Option<&[BarEntry]>, right: Option<&[BarEntry]>) -> Self {
        let usual = Self::default();
        let kept = |usual: Vec<BarEntry>, other: Option<&[BarEntry]>| {
            let other = other.unwrap_or_default();
            usual.into_iter().filter(|e| !other.contains(e)).collect()
        };
        let mut layout = Self {
            left: left.map_or_else(|| kept(usual.left, right), <[_]>::to_vec),
            right: right.map_or_else(|| kept(usual.right, left), <[_]>::to_vec),
        };
        let mut seen: Vec<BarEntry> = Vec::new();
        for side in [&mut layout.left, &mut layout.right] {
            side.retain(|entry| {
                let new = !seen.contains(entry);
                if new {
                    seen.push(entry.clone());
                }
                new
            });
        }
        layout
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn side(&self, side: BarSide) -> &[BarEntry] {
        match side {
            BarSide::Left => &self.left,
            BarSide::Right => &self.right,
        }
    }

    fn side_mut(&mut self, side: BarSide) -> &mut Vec<BarEntry> {
        match side {
            BarSide::Left => &mut self.left,
            BarSide::Right => &mut self.right,
        }
    }

    /// The side `entry` is on, if it is in the bar.
    pub fn side_of(&self, entry: &BarEntry) -> Option<BarSide> {
        [BarSide::Left, BarSide::Right]
            .into_iter()
            .find(|side| self.side(*side).contains(entry))
    }

    pub fn has(&self, entry: &BarEntry) -> bool {
        self.side_of(entry).is_some()
    }

    /// Whether the program `file` is in the bar.
    pub fn has_program(&self, file: &str) -> bool {
        (self.left.iter().chain(&self.right)).any(|entry| entry.program() == Some(file))
    }

    /// The layout once `entry` went to `to`.
    pub fn moved(&self, entry: &BarEntry, to: &BarMove) -> Self {
        let at = self.side_of(entry);
        let stays = match to {
            BarMove::Show { side } => at.is_some() && side.is_none_or(|side| at == Some(side)),
            BarMove::To { before, .. } => before.as_ref() == Some(entry),
            BarMove::Hide {} => at.is_none(),
        };
        if stays {
            return self.clone();
        }
        let mut next = self.clone();
        next.left.retain(|e| e != entry);
        next.right.retain(|e| e != entry);
        let (side, index) = match to {
            BarMove::Hide {} => return next,
            BarMove::To { side, before } => {
                let list = next.side(*side);
                let found = (before.as_ref()).and_then(|b| list.iter().position(|e| e == b));
                (*side, found.unwrap_or(list.len()))
            }
            BarMove::Show { side } => next.usual_place(entry, *side),
        };
        next.side_mut(side).insert(index, entry.clone());
        next
    }

    /// Where `entry`, which isn't in the bar, goes on `side`.
    fn usual_place(&self, entry: &BarEntry, side: Option<BarSide>) -> (BarSide, usize) {
        let usual = [(BarSide::Left, &LEFT[..]), (BarSide::Right, &RIGHT[..])];
        for (usual_side, parts) in usual {
            let BarEntry::Part(part) = entry else { break };
            let Some(at) = parts.iter().position(|p| p == part) else {
                continue;
            };
            if side.is_some_and(|side| side != usual_side) {
                break;
            }
            // After the last of those that usually come before it.
            let list = self.side(usual_side);
            let before = |e: &BarEntry| matches!(e, BarEntry::Part(p) if parts[..at].contains(p));
            let index = list.iter().rposition(before).map_or(0, |i| i + 1);
            return (usual_side, index);
        }
        match side.unwrap_or(BarSide::Left) {
            BarSide::Left => (BarSide::Left, self.left.len()),
            BarSide::Right => (BarSide::Right, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(names: &str) -> Vec<BarEntry> {
        names
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect()
    }

    fn layout(left: &str, right: &str) -> BarLayout {
        BarLayout {
            left: entries(left),
            right: entries(right),
        }
    }

    #[test]
    fn a_word_is_a_part_and_a_name_with_a_dot_a_program() {
        for (text, entry) in [
            ("pull_request", BarEntry::Part(BarPart::PullRequest)),
            ("buildbox.py", BarEntry::Program("buildbox.py".into())),
            ("memory.sh", BarEntry::Program("memory.sh".into())),
            ("./clock", BarEntry::Program("clock".into())),
            // One that is called as a part is.
            ("./memory", BarEntry::Program("memory".into())),
            ("my disk.py", BarEntry::Program("my disk.py".into())),
        ] {
            assert_eq!(text.parse(), Ok(entry.clone()), "{text}");
            assert_eq!(entry.to_string(), text);
        }
        let same = BarEntry::Program("disk.sh".into());
        assert_eq!("./disk.sh".parse(), Ok(same));
        let error = "memroy".parse::<BarEntry>().unwrap_err();
        assert!(error.contains("connection, agents, memory") && error.contains("./memroy"));
        for bad in ["", ".", "..", "./", "a/b.sh", "../x.sh"] {
            assert!(bad.parse::<BarEntry>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_side_left_out_has_its_usual_parts_but_for_those_of_the_other() {
        assert_eq!(BarLayout::of(None, None), BarLayout::default());
        let left = entries("agents usage disk.sh");
        let want = layout("agents usage disk.sh", "update");
        assert_eq!(BarLayout::of(Some(&left), None), want);
        let right = entries("memory update");
        let want = layout("connection agents pull_request", "memory update");
        assert_eq!(BarLayout::of(None, Some(&right)), want);
        assert_eq!(BarLayout::of(Some(&[]), Some(&[])), layout("", ""));
        // Twice: the first counts.
        let (left, right) = (entries("a.sh agents a.sh"), entries("agents usage"));
        let want = layout("a.sh agents", "usage");
        assert_eq!(BarLayout::of(Some(&left), Some(&right)), want);
    }

    #[test]
    fn what_is_shown_again_returns_to_its_place() {
        let show = |side| BarMove::Show { side };
        let usual = BarLayout::default();
        for part in BarPart::ALL.map(BarEntry::Part) {
            let without = usual.moved(&part, &BarMove::Hide {});
            assert!(!without.has(&part));
            assert_eq!(without.moved(&part, &show(None)), usual, "{part}");
        }
        let disk = BarEntry::Program("disk.sh".into());
        let shown = usual.moved(&disk, &show(None));
        assert_eq!(shown.left.last(), Some(&disk));
        assert_eq!(shown.moved(&disk, &show(None)), shown, "it moved");
        let right = shown.moved(&disk, &show(Some(BarSide::Right)));
        assert_eq!(
            right,
            layout(
                "connection agents memory pull_request",
                "disk.sh update usage"
            )
        );
        assert_eq!(right.moved(&disk, &show(None)), right, "it moved");
        assert_eq!(right.moved(&disk, &BarMove::Hide {}), usual);
    }

    #[test]
    fn a_move_goes_before_another_or_to_the_end() {
        let from = layout("connection agents a.sh", "update usage");
        let to = |side, before: &str| BarMove::To {
            side,
            before: (!before.is_empty()).then(|| before.parse().unwrap()),
        };
        let a = BarEntry::Program("a.sh".into());
        for (to, want) in [
            (
                to(BarSide::Left, "agents"),
                layout("connection a.sh agents", "update usage"),
            ),
            (
                to(BarSide::Right, "usage"),
                layout("connection agents", "update a.sh usage"),
            ),
            (
                to(BarSide::Right, ""),
                layout("connection agents", "update usage a.sh"),
            ),
            // Before itself, or before what isn't there.
            (to(BarSide::Left, "a.sh"), from.clone()),
            (to(BarSide::Left, "gone.sh"), from.clone()),
        ] {
            assert_eq!(from.moved(&a, &to), want, "{to:?}");
        }
    }
}
