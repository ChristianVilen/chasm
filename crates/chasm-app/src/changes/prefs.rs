//! How the changes panel shows a diff, as picked in its toolbar: one file
//! or all in one scroll, side by side, wrapped, whitespace and test files
//! hidden. Kept under the `changes` key of the `Workspace` topic's
//! `display` blob, the same for every project and profile.

use gpui::Global;
use serde_json::{Map, Value};

const KEY: &str = "changes";

/// The changes panel's toolbar choices. One for every changes panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChangesPrefs {
    /// Every file in one scroll, rather than the selected one.
    pub all_files: bool,
    /// The diff shows side by side when there is room.
    pub split: bool,
    /// Long lines wrap, or scroll; none wraps them in a narrow panel.
    pub wrap: Option<bool>,
    /// Changes to whitespace aren't shown, nor counted.
    pub ignore_whitespace: bool,
    /// Test files aren't shown.
    pub hide_tests: bool,
    /// Commits are listed under the turns that made them.
    pub by_turn: bool,
    /// The commits show beside the chat, or a row in their place; none
    /// until chosen.
    pub open_beside: Option<bool>,
    /// The same with the panel over the chat.
    pub open_wide: Option<bool>,
    /// The share of the panel's height the commits take at most, in
    /// thousandths; none for the usual.
    pub timeline_share: Option<u16>,
}

impl Global for ChangesPrefs {}

impl ChangesPrefs {
    /// The choices kept in a `display` blob; the defaults for those it
    /// hasn't or can't be read.
    pub fn parse(blob: Option<&str>) -> Self {
        let kept = blob
            .and_then(|b| serde_json::from_str::<Value>(b).ok())
            .and_then(|mut v| match v.get_mut(KEY)?.take() {
                Value::Object(kept) => Some(kept),
                _ => None,
            })
            .unwrap_or_default();
        let flag = |key: &str| kept.get(key).and_then(Value::as_bool);
        Self {
            all_files: flag("all_files").unwrap_or(false),
            split: flag("split").unwrap_or(false),
            wrap: flag("wrap"),
            ignore_whitespace: flag("ignore_whitespace").unwrap_or(false),
            hide_tests: flag("hide_tests").unwrap_or(false),
            by_turn: flag("by_turn").unwrap_or(false),
            open_beside: flag("commits_beside"),
            open_wide: flag("commits_wide"),
            timeline_share: (kept.get("commits_share").and_then(Value::as_u64))
                .and_then(|s| u16::try_from(s).ok())
                .filter(|s| *s <= 1000),
        }
    }

    /// `blob` with these choices in it, none for the defaults, and the rest
    /// kept; `None` if `blob` isn't a JSON object, which it would lose.
    pub fn patch(self, blob: Option<&str>) -> Option<String> {
        let mut root = match blob {
            None => Map::new(),
            Some(b) => match serde_json::from_str::<Value>(b).ok()? {
                Value::Object(root) => root,
                _ => return None,
            },
        };
        let mut kept = Map::new();
        let flags = [
            ("all_files", self.all_files),
            ("split", self.split),
            ("ignore_whitespace", self.ignore_whitespace),
            ("hide_tests", self.hide_tests),
            ("by_turn", self.by_turn),
        ];
        for (key, on) in flags {
            if on {
                kept.insert(key.into(), true.into());
            }
        }
        let chosen = [
            ("wrap", self.wrap),
            ("commits_beside", self.open_beside),
            ("commits_wide", self.open_wide),
        ];
        for (key, on) in chosen {
            if let Some(on) = on {
                kept.insert(key.into(), on.into());
            }
        }
        if let Some(share) = self.timeline_share {
            kept.insert("commits_share".into(), share.into());
        }
        if kept.is_empty() {
            root.remove(KEY);
        } else {
            root.insert(KEY.into(), Value::Object(kept));
        }
        Some(Value::Object(root).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_beside_the_rest_of_the_blob() {
        let prefs = ChangesPrefs {
            all_files: true,
            split: true,
            wrap: Some(false),
            ignore_whitespace: true,
            hide_tests: true,
            by_turn: true,
            open_beside: Some(true),
            open_wide: Some(false),
            timeline_share: Some(420),
        };
        let blob = prefs.patch(Some(r#"{"sidebar_hidden":true}"#)).unwrap();
        assert_eq!(ChangesPrefs::parse(Some(&blob)), prefs);
        let v: Value = serde_json::from_str(&blob).unwrap();
        assert_eq!(v["sidebar_hidden"], true);

        let one = ChangesPrefs::default().patch(Some(&blob)).unwrap();
        assert!(!one.contains(KEY), "{one}");
        assert_eq!(ChangesPrefs::parse(Some(&one)), ChangesPrefs::default());
    }

    #[test]
    fn leaves_what_it_cant_read() {
        assert_eq!(ChangesPrefs::parse(None), ChangesPrefs::default());
        assert_eq!(
            ChangesPrefs::parse(Some("not json")),
            ChangesPrefs::default()
        );
        assert_eq!(
            ChangesPrefs::parse(Some(r#"{"changes":"all"}"#)),
            ChangesPrefs::default()
        );
        // A choice it doesn't know leaves the others.
        assert!(ChangesPrefs::parse(Some(r#"{"changes":{"all_files":true,"later":1}}"#)).all_files);
        assert_eq!(ChangesPrefs::default().patch(Some("[1]")), None);
    }
}
