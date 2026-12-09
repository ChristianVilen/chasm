//! Which projects the Focus sidebar folds, which show all their quiet
//! worktrees, and whether it lists only the current project: the app's
//! own presentation, kept under the `focus` key of
//! the `Workspace` topic's `ui_state` blob, beside whatever else is in it.

use std::collections::BTreeSet;

use chasm_protocol::ProjectId;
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
    /// The projects the sidebar keeps listed, with live work or without,
    /// in the user's order; `None` until the first are noted.
    pub order: Option<Vec<ProjectId>>,
    /// What a click on a project's heading shows.
    pub click: Click,
}

/// What a click on a project's heading shows in the main area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Click {
    /// Where the user was in the project, as the project switcher does.
    #[default]
    Resume,
    /// The project's overview page.
    Overview,
    /// Where the user was while the project has live work, else its
    /// overview page.
    Hybrid,
}

impl Click {
    pub const ALL: [Click; 3] = [Click::Resume, Click::Overview, Click::Hybrid];

    pub fn name(self) -> &'static str {
        match self {
            Click::Resume => "resume",
            Click::Overview => "overview",
            Click::Hybrid => "hybrid",
        }
    }

    /// What it does, for the hint that names it.
    pub fn describe(self) -> &'static str {
        match self {
            Click::Resume => "A: resume where you were",
            Click::Overview => "B: project overview",
            Click::Hybrid => "C: resume, or the overview when the project is empty",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Click::Resume => Click::Overview,
            Click::Overview => Click::Hybrid,
            Click::Hybrid => Click::Resume,
        }
    }
}

/// Where a dragged project's heading would land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropAt {
    pub project: ProjectId,
    /// After `project`, not before it.
    pub after: bool,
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
            order: focus.get("projects").and_then(Value::as_array).map(|ids| {
                ids.iter()
                    .filter_map(|id| id.as_str().map(|s| ProjectId(s.to_owned())))
                    .collect()
            }),
            click: (focus.get("project_click").and_then(Value::as_str))
                .and_then(|name| Click::ALL.into_iter().find(|c| c.name() == name))
                .unwrap_or_default(),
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
        match &self.order {
            Some(order) => {
                let ids: Value = order.iter().map(|p| Value::String(p.0.clone())).collect();
                focus.insert("projects".into(), ids);
            }
            None => {
                focus.remove("projects");
            }
        }
        if self.click == Click::default() {
            focus.remove("project_click");
        } else {
            focus.insert("project_click".into(), self.click.name().into());
        }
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

    /// Keeps each of `live`, the projects with live work in the order
    /// theirs began, listed from now on: one not kept yet goes last.
    /// Whether any was added.
    pub fn keep(&mut self, live: impl IntoIterator<Item = ProjectId>) -> bool {
        let seeded = self.order.is_some();
        let order = self.order.get_or_insert_with(Vec::new);
        let before = order.len();
        for project in live {
            if !order.contains(&project) {
                order.push(project);
            }
        }
        !seeded || order.len() != before
    }

    /// Stops keeping `project`; whether it was kept.
    pub fn forget(&mut self, project: &ProjectId) -> bool {
        let Some(order) = &mut self.order else {
            return false;
        };
        let before = order.len();
        order.retain(|p| p != project);
        order.len() != before
    }

    /// Moves `project` to just before or after `at.project` among
    /// `listed`, the projects as the sidebar lists them, which becomes
    /// the order kept. Whether the order changed.
    pub fn move_to(&mut self, listed: &[ProjectId], project: &ProjectId, at: &DropAt) -> bool {
        if *project == at.project || !listed.contains(project) {
            return false;
        }
        let mut order: Vec<ProjectId> = listed.iter().filter(|p| *p != project).cloned().collect();
        let Some(k) = order.iter().position(|p| *p == at.project) else {
            return false;
        };
        order.insert(k + usize::from(at.after), project.clone());
        self.reorder(listed, order)
    }

    /// Moves `project` one place up or down among `listed`. Whether the
    /// order changed.
    pub fn step(&mut self, listed: &[ProjectId], project: &ProjectId, down: bool) -> bool {
        let mut order = listed.to_vec();
        let Some(k) = order.iter().position(|p| p == project) else {
            return false;
        };
        let to = match down {
            true if k + 1 < order.len() => k + 1,
            false if k > 0 => k - 1,
            _ => return false,
        };
        order.swap(k, to);
        self.reorder(listed, order)
    }

    /// Takes `order`, a permutation of `listed`, keeping the kept
    /// projects that aren't listed now after them.
    fn reorder(&mut self, listed: &[ProjectId], mut order: Vec<ProjectId>) -> bool {
        let unlisted = (self.order.iter().flatten())
            .filter(|p| !listed.contains(p))
            .cloned();
        order.extend(unlisted.collect::<Vec<_>>());
        if self.order.as_ref() == Some(&order) {
            return false;
        }
        self.order = Some(order);
        true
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

        folds.toggle_fold(&p("a"));
        assert!(folds.folded.is_empty());
        assert!(!folds.unfold(&p("a")));
    }

    #[test]
    fn keeps_projects_in_the_users_order_through_the_blob() {
        let mut folds = Folds::default();
        // The first note seeds the list, even an empty one.
        assert!(folds.keep([]));
        assert!(folds.keep([p("a"), p("b")]));
        assert!(!folds.keep([p("b"), p("a")]));
        assert!(folds.keep([p("c")]));
        let listed = [p("a"), p("b"), p("c")];
        assert!(folds.step(&listed, &p("c"), false));
        assert!(!folds.step(&listed, &p("a"), false));
        assert_eq!(folds.order, Some(vec![p("a"), p("c"), p("b")]));
        let listed = [p("a"), p("c"), p("b")];
        let at = |project: &str, after| DropAt {
            project: p(project),
            after,
        };
        assert!(folds.move_to(&listed, &p("b"), &at("a", false)));
        assert_eq!(folds.order, Some(vec![p("b"), p("a"), p("c")]));
        let listed = [p("b"), p("a"), p("c")];
        assert!(folds.move_to(&listed, &p("b"), &at("c", true)));
        assert!(!folds.move_to(&listed, &p("b"), &at("b", true)));
        assert_eq!(folds.order, Some(vec![p("a"), p("c"), p("b")]));
        folds.click = Click::Hybrid;
        let blob = folds.patch(Some(r#"{"v":3,"visits":{}}"#)).unwrap();
        assert_eq!(Folds::parse(Some(&blob)), folds);
        assert!(folds.forget(&p("c")) && !folds.forget(&p("c")));
        assert_eq!(folds.order, Some(vec![p("a"), p("b")]));
    }

    #[test]
    fn leaves_what_it_cant_read() {
        assert_eq!(Folds::parse(Some("not json")), Folds::default());
        assert_eq!(Folds::parse(Some("[1]")), Folds::default());
        assert_eq!(Folds::default().patch(Some("not json")), None);
        assert_eq!(Folds::default().patch(Some("[1]")), None);
    }
}
