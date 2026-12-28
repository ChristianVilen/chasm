//! A Codex file change names the whole patch while it awaits approval.
//! Once split into edits, each file has its own diff instead.

use chasm_model::{ItemBody, ToolKind};
use serde_json::Value;

use super::rows::ToolState;

pub(super) struct Patch<'a> {
    files: Vec<(&'static str, &'a str)>,
    reason: Option<&'a str>,
}

impl<'a> Patch<'a> {
    pub fn of(body: &'a ItemBody) -> Option<Self> {
        let ItemBody::ToolCall {
            tool: ToolKind::Other,
            name,
            input,
            ..
        } = body
        else {
            return None;
        };
        Self::parse(name, input)
    }

    /// Only replace the generic input when we can show every field.
    pub fn parse(name: &str, input: &'a Value) -> Option<Self> {
        if name != "apply_patch" {
            return None;
        }
        let changes = input["changes"].as_array()?;
        let reason = input["reason"].as_str();
        if changes.len() < 2 || input.as_object()?.len() != 1 + usize::from(reason.is_some()) {
            return None;
        }
        let mut files = Vec::with_capacity(changes.len());
        for change in changes {
            let path = change["file_path"].as_str()?;
            if change.as_object()?.len() != 2
                || path.trim().is_empty()
                || path.contains(char::is_control)
            {
                return None;
            }
            let action = match change["kind"].as_str()? {
                "add" => "Add",
                "update" => "Update",
                "delete" => "Delete",
                _ => return None,
            };
            files.push((action, path));
        }
        Some(Self { files, reason })
    }

    pub fn summary(&self, state: ToolState) -> String {
        let verb = match state {
            ToolState::Waiting | ToolState::Queued => "Waiting to edit",
            ToolState::Running => "Editing",
            ToolState::Done => "Edited",
            ToolState::Failed | ToolState::Interrupted => "Tried to edit",
        };
        format!("{verb} {} files", self.files.len())
    }

    pub fn text(&self, dirs: &[String]) -> String {
        // Use one root for the whole list. Stripping the cwd and the
        // worktree independently could give two files the same name.
        let root = dirs.last().map_or(&[][..], std::slice::from_ref);
        let mut lines = Vec::new();
        for (action, path) in &self.files {
            let path = match dirs.first() {
                Some(cwd) if !std::path::Path::new(path).has_root() && !path.starts_with("~/") => {
                    crate::paths::shown_path(&format!("{cwd}/{path}"), root)
                }
                _ => crate::paths::shown_path(path, root),
            };
            lines.push(format!("{action:<8}{path}"));
        }
        if let Some(reason) = self.reason {
            lines.push(format!("\n{reason}"));
        }
        lines.join("\n")
    }

    /// The file list itself can also be the entire result.
    pub fn echoes_paths(&self, output: &str) -> bool {
        output.lines().eq(self.files.iter().map(|(_, path)| *path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_patch_keeps_the_worktree_paths_distinct_and_the_approval_reason() {
        let input = json!({"changes":[
            {"file_path":"/w/test.rs","kind":"update"},
            {"file_path":"test.rs","kind":"add"},
            {"file_path":"/w-other/test.rs","kind":"delete"}
        ], "reason":"Allow this change?"});
        let patch = Patch::parse("apply_patch", &input).unwrap();
        assert_eq!(patch.summary(ToolState::Running), "Editing 3 files");
        assert_eq!(
            patch.summary(ToolState::Interrupted),
            "Tried to edit 3 files"
        );
        assert_eq!(
            patch.text(&["/w/src".into(), "/w".into()]),
            "Update  test.rs\nAdd     src/test.rs\nDelete  /w-other/test.rs\n\nAllow this change?"
        );
        assert!(patch.echoes_paths("/w/test.rs\ntest.rs\n/w-other/test.rs\n"));
        assert!(!patch.echoes_paths("/w/test.rs\ntest.rs\n/w-other/test.rs\nwarning"));
    }

    #[test]
    fn other_tools_single_edits_and_unrecognized_fields_stay_generic() {
        let file = json!({"file_path":"a","kind":"update"});
        let other = json!({"file_path":"b","kind":"add"});
        let input = json!({"changes":[file,other]});
        assert!(Patch::parse("another_tool", &input).is_none());
        for input in [
            json!({"changes":[]}),
            json!({"changes":[file]}),
            json!({"changes":[file,other],"extra":true}),
            json!({"changes":[file,{"file_path":"b","kind":"move"}]}),
            json!({"changes":[file,{"file_path":"b","kind":"add","diff":"..."}]}),
            json!({"changes":[file,{"kind":"update"}]}),
        ] {
            assert!(Patch::parse("apply_patch", &input).is_none(), "{input}");
        }
    }
}
