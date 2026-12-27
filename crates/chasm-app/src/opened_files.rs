//! The files opened lately in each worktree, for the file picker. Kept
//! under the `opened_files` key of the `Workspace` topic's `ui_state` blob,
//! beside whatever else is in it.

use serde_json::{Map, Value, json};

const KEY: &str = "opened_files";

/// The most files remembered of a worktree.
const FILES: usize = 10;

/// The most worktrees remembered; the longest unused go first. The blob
/// shares its room with the tabs' layouts.
const WORKTREES: usize = 24;

/// Each worktree's path and its files, relative to it, the latest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenedFiles(Vec<(String, Vec<String>)>);

impl OpenedFiles {
    /// Reads them from a blob; one without them, or that doesn't parse,
    /// has none.
    pub fn parse(blob: Option<&str>) -> Self {
        let read = || {
            let blob: Value = serde_json::from_str(blob?).ok()?;
            let worktrees = blob.get(KEY)?.as_array()?.iter().filter_map(|w| {
                let files = w.get("files")?.as_array()?.iter();
                let files = files.filter_map(Value::as_str).map(str::to_owned);
                Some((w.get("in")?.as_str()?.to_owned(), files.collect()))
            });
            Some(Self(worktrees.collect()))
        };
        read().unwrap_or_default()
    }

    /// `blob` with these in it and the rest kept; `None` if `blob` isn't
    /// a JSON object, which it would lose.
    pub fn patch(&self, blob: Option<&str>) -> Option<String> {
        let mut root = match blob {
            None => Map::new(),
            Some(b) => match serde_json::from_str::<Value>(b).ok()? {
                Value::Object(root) => root,
                _ => return None,
            },
        };
        if self.0.is_empty() {
            root.remove(KEY);
        } else {
            let worktrees = (self.0.iter()).map(|(at, files)| json!({ "in": at, "files": files }));
            root.insert(KEY.into(), worktrees.collect());
        }
        Some(Value::Object(root).to_string())
    }

    /// The files opened lately in `worktree`, the latest first.
    pub fn of(&self, worktree: &str) -> &[String] {
        (self.0.iter())
            .find(|(at, _)| at == worktree)
            .map_or(&[], |(_, files)| files)
    }

    /// Notes that `file` of `worktree` was opened; whether that changed
    /// anything.
    pub fn record(&mut self, worktree: &str, file: &str) -> bool {
        if (self.0.first()).is_some_and(|(at, files)| {
            at == worktree && files.first().is_some_and(|first| first == file)
        }) {
            return false;
        }
        let mut files = match self.0.iter().position(|(at, _)| at == worktree) {
            Some(at) => self.0.remove(at).1,
            None => Vec::new(),
        };
        files.retain(|f| f != file);
        files.insert(0, file.to_owned());
        files.truncate(FILES);
        self.0.insert(0, (worktree.to_owned(), files));
        self.0.truncate(WORKTREES);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_come_first_once_and_are_kept_beside_the_rest() {
        let mut opened = OpenedFiles::default();
        assert!(opened.record("/a", "x"));
        assert!(!opened.record("/a", "x"));
        assert!(opened.record("/a", "y"));
        assert!(opened.record("/b", "z"));
        assert!(opened.record("/a", "x"));
        assert_eq!(opened.of("/a"), ["x", "y"]);
        assert_eq!(opened.of("/b"), ["z"]);
        assert!(opened.of("/c").is_empty());
        let blob = opened.patch(Some(r#"{"visits":{"p":1}}"#)).unwrap();
        assert_eq!(OpenedFiles::parse(Some(&blob)), opened);
        assert!(blob.contains(r#""visits":{"p":1}"#));
        assert_eq!(opened.patch(Some("[]")), None);
        for unread in [
            None,
            Some("nope"),
            Some("{}"),
            Some(r#"{"opened_files":3}"#),
        ] {
            assert_eq!(OpenedFiles::parse(unread), OpenedFiles::default());
        }
    }

    #[test]
    fn only_so_many_are_remembered() {
        let mut opened = OpenedFiles::default();
        for n in 0..FILES + 5 {
            opened.record("/a", &n.to_string());
        }
        assert_eq!(opened.of("/a").len(), FILES);
        for n in 0..WORKTREES {
            opened.record(&format!("/w{n}"), "f");
        }
        assert!(opened.of("/a").is_empty());
    }
}
