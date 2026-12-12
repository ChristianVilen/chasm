//! Which projects the Focus sidebar folds, which show all their quiet
//! worktrees, and whether it lists only the current project: the app's
//! own presentation, kept under the `focus` key of
//! the `Workspace` topic's `ui_state` blob, beside whatever else is in it.
//!
//! Which projects the sidebar lists, and in what order, is chasmd's: the
//! `Workspace` topic's `sidebar_projects`.

use std::collections::BTreeSet;

use chasm_model::SessionId;
use chasm_protocol::{ProjectId, SidebarPlace};
use serde_json::{Map, Value};

/// The blob's version when the app starts one; an existing blob keeps
/// its own, as chasmd reads its older versions' other keys.
const VERSION: u32 = 3;
const KEY: &str = "focus";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folds {
    /// Projects shown as one line.
    pub folded: BTreeSet<ProjectId>,
    /// Projects that show every quiet worktree.
    pub quiet_open: BTreeSet<ProjectId>,
    /// The Snoozed group shows its sessions.
    pub snoozed_open: bool,
    /// Focus mode: the sidebar lists only the project in view.
    pub focused: bool,
    /// Leads whose workers show as a count on the lead's card.
    pub workers_folded: BTreeSet<SessionId>,
}

/// Where a dragged project's heading would land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropAt {
    pub project: ProjectId,
    /// After `project`, not before it.
    pub after: bool,
}

/// Where moving `project` one place up or down among `listed` puts it,
/// if it can move.
pub fn step_place(listed: &[ProjectId], project: &ProjectId, down: bool) -> Option<SidebarPlace> {
    let k = listed.iter().position(|p| p == project)?;
    match down {
        true => listed.get(k + 1).cloned().map(SidebarPlace::After),
        false => k
            .checked_sub(1)
            .map(|k| SidebarPlace::Before(listed[k].clone())),
    }
}

impl DropAt {
    /// Where it puts a project, for chasmd.
    pub fn place(&self) -> SidebarPlace {
        match self.after {
            true => SidebarPlace::After(self.project.clone()),
            false => SidebarPlace::Before(self.project.clone()),
        }
    }
}

impl Folds {
    /// Reads them from a blob; anything else in it, or a blob that
    /// doesn't parse, reads as none folded.
    pub fn parse(blob: Option<&str>) -> Self {
        let focus = blob
            .and_then(|b| serde_json::from_str::<Value>(b).ok())
            .and_then(|mut v| v.get_mut(KEY).map(Value::take))
            .unwrap_or_default();
        let set = |key: &str| -> BTreeSet<ProjectId> {
            focus
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_str().map(|s| ProjectId(s.to_owned())))
                .collect()
        };
        Self {
            folded: set("folded"),
            quiet_open: set("quiet_open"),
            snoozed_open: focus
                .get("snoozed_open")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            focused: focus
                .get("focused")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            workers_folded: focus
                .get("workers_folded")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_str()?.parse().ok())
                .collect(),
        }
    }

    /// `blob` with these in it and the rest kept; `None` if `blob` isn't
    /// a JSON object, which it would lose.
    pub fn patch(&self, blob: Option<&str>) -> Option<String> {
        let mut root = match blob {
            None => {
                let mut root = Map::new();
                root.insert("v".into(), VERSION.into());
                root
            }
            Some(b) => match serde_json::from_str::<Value>(b).ok()? {
                Value::Object(root) => root,
                _ => return None,
            },
        };
        let ids = |set: &BTreeSet<ProjectId>| -> Value {
            set.iter().map(|p| Value::String(p.0.clone())).collect()
        };
        let mut focus = match root.remove(KEY) {
            Some(Value::Object(focus)) => focus,
            _ => Map::new(),
        };
        focus.insert("folded".into(), ids(&self.folded));
        focus.insert("quiet_open".into(), ids(&self.quiet_open));
        focus.insert("snoozed_open".into(), self.snoozed_open.into());
        focus.insert("focused".into(), self.focused.into());
        focus.insert(
            "workers_folded".into(),
            (self.workers_folded.iter())
                .map(|id| Value::String(id.to_string()))
                .collect(),
        );
        root.insert(KEY.into(), Value::Object(focus));
        Some(Value::Object(root).to_string())
    }

    pub fn toggle_fold(&mut self, project: &ProjectId) {
        toggle(&mut self.folded, project);
    }

    pub fn toggle_quiet(&mut self, project: &ProjectId) {
        toggle(&mut self.quiet_open, project);
    }

    pub fn toggle_snoozed(&mut self) {
        self.snoozed_open = !self.snoozed_open;
    }

    /// Folds the workers of `lead`, or unfolds them.
    pub fn toggle_workers(&mut self, lead: SessionId) {
        if !self.workers_folded.remove(&lead) {
            self.workers_folded.insert(lead);
        }
    }

    /// Unfolds the workers of `lead`; whether they were folded.
    pub fn unfold_workers(&mut self, lead: SessionId) -> bool {
        self.workers_folded.remove(&lead)
    }

    pub fn is_folded(&self, project: &ProjectId) -> bool {
        self.folded.contains(project)
    }

    /// Folds `project`, or unfolds it.
    pub fn set_folded(&mut self, project: &ProjectId, folded: bool) {
        if folded {
            self.folded.insert(project.clone());
        } else {
            self.folded.remove(project);
        }
    }

    /// Unfolds `project`; whether it was folded.
    pub fn unfold(&mut self, project: &ProjectId) -> bool {
        self.folded.remove(project)
    }
}

fn toggle(set: &mut BTreeSet<ProjectId>, project: &ProjectId) {
    if !set.remove(project) {
        set.insert(project.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str) -> ProjectId {
        ProjectId(id.into())
    }

    #[test]
    fn round_trips_and_keeps_the_rest() {
        let mut folds = Folds::default();
        folds.toggle_fold(&p("a"));
        folds.toggle_quiet(&p("b"));
        folds.toggle_snoozed();
        folds.focused = true;
        let lead: SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T001".parse().unwrap();
        folds.toggle_workers(lead);
        let blob = folds.patch(None).unwrap();
        assert_eq!(Folds::parse(Some(&blob)), folds);
        assert!(blob.contains(r#""v":3"#));

        // An older blob keeps its version and selection, and other keys.
        let old = r#"{"v":2,"selected":{"agent":"x"},"focus":{"other":1},"notify":true}"#;
        let blob = folds.patch(Some(old)).unwrap();
        let v: Value = serde_json::from_str(&blob).unwrap();
        assert_eq!(v["v"], 2);
        assert_eq!(v["selected"]["agent"], "x");
        assert_eq!(v["notify"], true);
        assert_eq!(v["focus"]["other"], 1);
        assert_eq!(v["focus"]["folded"], serde_json::json!(["a"]));
        assert_eq!(Folds::parse(Some(&blob)), folds);
        assert_eq!(v["focus"]["focused"], true);
        folds.focused = false;
        let blob = folds.patch(Some(&blob)).unwrap();
        assert!(!Folds::parse(Some(&blob)).focused);

        assert!(folds.unfold_workers(lead));
        assert!(!folds.unfold_workers(lead));
        folds.toggle_fold(&p("a"));
        assert!(folds.folded.is_empty());
        assert!(!folds.unfold(&p("a")));
    }

    #[test]
    fn steps_a_project_next_to_its_neighbour() {
        let listed = [p("a"), p("b"), p("c")];
        let step = |project: &str, down| step_place(&listed, &p(project), down);
        assert_eq!(step("c", false), Some(SidebarPlace::Before(p("b"))));
        assert_eq!(step("a", true), Some(SidebarPlace::After(p("b"))));
        assert_eq!(step("a", false), None);
        assert_eq!(step("c", true), None);
        assert_eq!(step("x", true), None);
        let at = DropAt {
            project: p("b"),
            after: true,
        };
        assert_eq!(at.place(), SidebarPlace::After(p("b")));
    }

    #[test]
    fn leaves_what_it_cant_read() {
        assert_eq!(Folds::parse(Some("not json")), Folds::default());
        assert_eq!(Folds::parse(Some("[1]")), Folds::default());
        assert_eq!(Folds::default().patch(Some("not json")), None);
        assert_eq!(Folds::default().patch(Some("[1]")), None);
    }
}
