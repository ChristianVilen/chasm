//! The worktrees whose device pane is open, kept under the `devices` key of
//! the `Workspace` topic's `ui_state` blob, beside whatever else is in it.
//! Only the pane is: the device is chasmd's, and showing the pane again
//! starts none.

use chasm_protocol::{ProjectId, WorktreeRef};
use serde_json::{Map, Value};

const KEY: &str = "devices";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::shell) struct Opened(Vec<WorktreeRef>);

impl Opened {
    /// Reads them from a blob; one without them, or that doesn't parse, has
    /// none.
    pub fn parse(blob: Option<&str>) -> Self {
        let root = blob.and_then(|b| serde_json::from_str::<Value>(b).ok());
        let list = root.as_ref().and_then(|v| v.get(KEY)?.as_array());
        let worktree = |v: &Value| {
            Some(WorktreeRef {
                project: ProjectId(v.get("project")?.as_str()?.to_owned()),
                path: v.get("path")?.as_str()?.to_owned(),
            })
        };
        Self(list.into_iter().flatten().filter_map(worktree).collect())
    }

    /// `blob` with these in it and the rest kept; `None` if `blob` isn't a
    /// JSON object, which it would lose.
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
            let list = (self.0.iter())
                .map(|w| serde_json::json!({ "project": w.project.0, "path": w.path }))
                .collect();
            root.insert(KEY.into(), Value::Array(list));
        }
        Some(Value::Object(root).to_string())
    }

    pub fn contains(&self, worktree: &WorktreeRef) -> bool {
        self.0.contains(worktree)
    }

    /// Whether anything changed.
    pub fn set(&mut self, worktree: &WorktreeRef, open: bool) -> bool {
        if self.contains(worktree) == open {
            return false;
        }
        match open {
            true => self.0.push(worktree.clone()),
            false => self.0.retain(|w| w != worktree),
        }
        true
    }

    /// Forgets those `keep` refuses. Whether there were any.
    pub fn retain(&mut self, keep: impl Fn(&WorktreeRef) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(keep);
        self.0.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_panes_are_kept_beside_what_else_the_blob_holds() {
        let worktree = WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w".into(),
        };
        let mut opened = Opened::default();
        assert!(opened.set(&worktree, true));
        assert!(!opened.set(&worktree, true));
        let blob = opened.patch(Some(r#"{"visits":{}}"#)).unwrap();
        assert_eq!(Opened::parse(Some(&blob)), opened);
        assert!(opened.retain(|_| false));
        assert_eq!(opened.patch(Some(&blob)).unwrap(), r#"{"visits":{}}"#);
        assert_eq!(opened.patch(Some("[]")), None);
    }
}
