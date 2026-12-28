//! Which projects the Focus sidebar folds, which show all their quiet
//! worktrees, the order of each project's worktrees, and whether it lists
//! only the current project: the app's own presentation, kept under the `focus` key of
//! the `Workspace` topic's `ui_state` blob, beside whatever else is in it.
//!
//! Which projects the sidebar lists, and in what order, is chasmd's: the
//! `Workspace` topic's `sidebar_projects`.

use std::collections::{BTreeMap, BTreeSet};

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
    /// Projects that show their quiet worktrees.
    pub quiet_open: BTreeSet<ProjectId>,
    /// The Snoozed group shows its sessions.
    pub snoozed_open: bool,
    /// The Automations section shows as one line.
    pub automations_folded: bool,
    /// Focus mode: the sidebar lists only the project in view.
    pub focused: bool,
    /// Leads whose workers show as a count on the lead's card.
    pub workers_folded: BTreeSet<SessionId>,
    /// The worktree paths of projects whose worktrees the user arranged,
    /// in their order: see [`arrange`].
    pub worktrees: BTreeMap<ProjectId, Vec<String>>,
}

/// Where a dragged project's heading would land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropAt {
    pub project: ProjectId,
    /// After `project`, not before it.
    pub after: bool,
}

/// The place among `listed` that landing beside `at`, after it if
/// `after`, names, said the one way: before the item there, or after the
/// last item at the end. The gap between two neighbours is after one and
/// before the other, so naming it one way keeps its line in one place.
/// `None` when `moving` would land where it is, in the gap before or
/// after itself; an `at` not listed is taken as it is.
pub fn settle<T: PartialEq + Clone>(
    listed: &[T],
    moving: &T,
    at: &T,
    after: bool,
) -> Option<(T, bool)> {
    let Some(k) = listed.iter().position(|x| x == at) else {
        return Some((at.clone(), after));
    };
    let gap = k + usize::from(after);
    if let Some(from) = listed.iter().position(|x| x == moving)
        && (gap == from || gap == from + 1)
    {
        return None;
    }
    match listed.get(gap) {
        Some(next) => Some((next.clone(), false)),
        None => Some((at.clone(), true)),
    }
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

/// Where a dragged worktree's card would land, beside another card of
/// its project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeDropAt {
    pub worktree: chasm_protocol::WorktreeRef,
    /// After `worktree`, not before it.
    pub after: bool,
}

/// Where a dragged tab's line would land, beside a line of another tab
/// of its worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabDropAt {
    pub worktree: chasm_protocol::WorktreeRef,
    pub window: chasm_model::WindowId,
    /// After `window`, not before it.
    pub after: bool,
}

/// Puts `items`, a project's worktrees as `path` gives each one's path
/// and whether it is the main worktree, in `order`: the main worktree
/// stays first, those `order` names follow in its order, and the rest,
/// new since it was set, keep their places after them.
pub fn arrange<T>(items: &mut [T], path: impl Fn(&T) -> (&str, bool), order: Option<&[String]>) {
    let Some(order) = order else {
        return;
    };
    items.sort_by_cached_key(|item| {
        let (p, main) = path(item);
        (
            !main,
            order.iter().position(|o| o == p).unwrap_or(usize::MAX),
        )
    });
}

/// The order of a project's worktrees, `paths` as they are listed now,
/// once `moving` lands beside `at`: the main worktree, which stays first,
/// is left out. `None` when the move goes nowhere.
pub fn moved(paths: &[(String, bool)], moving: &str, at: &str, after: bool) -> Option<Vec<String>> {
    let movable = |p: &str| paths.iter().any(|(q, main)| q == p && !main);
    if moving == at || !movable(moving) || !paths.iter().any(|(q, _)| q == at) {
        return None;
    }
    let mut order: Vec<String> = (paths.iter())
        .filter(|(p, main)| !main && p != moving)
        .map(|(p, _)| p.clone())
        .collect();
    let k = match order.iter().position(|p| p == at) {
        Some(k) => k + usize::from(after),
        // Beside the main worktree is after it.
        None => 0,
    };
    order.insert(k, moving.to_owned());
    Some(order)
}

impl TabDropAt {
    /// Where `moving`, a tab of `worktree`, lands beside `target`, after
    /// it if `after`, settled among `windows`, the tabs in the order
    /// shown: `None` where it would stay.
    pub fn settled(
        worktree: &chasm_protocol::WorktreeRef,
        windows: &[chasm_model::WindowId],
        moving: chasm_model::WindowId,
        target: chasm_model::WindowId,
        after: bool,
    ) -> Option<Self> {
        let (window, after) = settle(windows, &moving, &target, after)?;
        Some(Self {
            worktree: worktree.clone(),
            window,
            after,
        })
    }

    /// The tab `MoveTab` puts `moving` in front of, `None` for the end,
    /// among `windows`, the worktree's tabs in strip order; `None` when
    /// it would stay where it is.
    pub fn before(
        &self,
        windows: &[chasm_model::WindowId],
        moving: chasm_model::WindowId,
    ) -> Option<Option<chasm_model::WindowId>> {
        let k = windows.iter().position(|w| *w == self.window)?;
        let from = windows.iter().position(|w| *w == moving)?;
        let mut before = match self.after {
            true => windows.get(k + 1).copied(),
            false => Some(self.window),
        };
        if before == Some(moving) {
            before = windows.get(from + 1).copied();
        }
        let stays = moving == self.window || windows.get(from + 1).copied() == before;
        (!stays).then_some(before)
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
            automations_folded: focus
                .get("automations_folded")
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
            worktrees: focus
                .get("worktree_order")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(project, paths)| {
                    let paths = (paths.as_array().into_iter().flatten())
                        .filter_map(|p| p.as_str().map(str::to_owned))
                        .collect();
                    (ProjectId(project.clone()), paths)
                })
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
        focus.insert("automations_folded".into(), self.automations_folded.into());
        focus.insert("focused".into(), self.focused.into());
        focus.insert(
            "workers_folded".into(),
            (self.workers_folded.iter())
                .map(|id| Value::String(id.to_string()))
                .collect(),
        );
        focus.insert(
            "worktree_order".into(),
            Value::Object(
                (self.worktrees.iter())
                    .map(|(project, paths)| (project.0.clone(), paths.clone().into()))
                    .collect(),
            ),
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

    pub fn toggle_automations(&mut self) {
        self.automations_folded = !self.automations_folded;
    }

    /// Whether the section of automations was folded, and isn't now.
    pub fn unfold_automations(&mut self) -> bool {
        std::mem::take(&mut self.automations_folded)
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

    #[cfg(test)]
    pub fn is_folded(&self, project: &ProjectId) -> bool {
        self.folded.contains(project)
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
        folds.toggle_automations();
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
    fn settles_a_landing_on_one_name_per_gap() {
        let listed = ["a", "b", "c", "d"];
        let settle = |moving, at, after| super::settle(&listed, &moving, &at, after);
        // After one and before the next are the same gap.
        assert_eq!(settle("a", "b", true), Some(("c", false)));
        assert_eq!(settle("a", "c", false), Some(("c", false)));
        // The end is after the last.
        assert_eq!(settle("a", "d", true), Some(("d", true)));
        assert_eq!(settle("d", "a", false), Some(("a", false)));
        // Either gap beside itself, or itself, leaves it where it is.
        assert_eq!(settle("c", "b", true), None);
        assert_eq!(settle("c", "c", false), None);
        assert_eq!(settle("c", "c", true), None);
        assert_eq!(settle("c", "d", false), None);
        assert_eq!(settle("d", "d", true), None);
        // One not listed can't be still; one it can't place stays named.
        assert_eq!(settle("x", "b", true), Some(("c", false)));
        assert_eq!(settle("a", "x", true), Some(("x", true)));
    }

    #[test]
    fn keeps_the_order_of_worktrees() {
        let mut folds = Folds::default();
        folds
            .worktrees
            .insert(p("a"), vec!["/a/wt/z".into(), "/a/wt/b".into()]);
        let blob = folds.patch(None).unwrap();
        assert_eq!(Folds::parse(Some(&blob)), folds);
    }

    #[test]
    fn arranges_worktrees_main_first_then_in_order_then_new_ones() {
        let mut items = vec![
            ("/a", true),
            ("/a/b", false),
            ("/a/c", false),
            ("/a/d", false),
        ];
        let order = ["/a/d".to_owned(), "/a".to_owned(), "/a/b".to_owned()];
        arrange(&mut items, |&(p, main)| (p, main), Some(&order));
        assert_eq!(
            items,
            [
                ("/a", true),
                ("/a/d", false),
                ("/a/b", false),
                ("/a/c", false)
            ]
        );
        // Without an order they stay as listed.
        let mut items = vec![("/a", true), ("/a/c", false), ("/a/b", false)];
        arrange(&mut items, |&(p, main)| (p, main), None);
        assert_eq!(items, [("/a", true), ("/a/c", false), ("/a/b", false)]);
    }

    #[test]
    fn moves_a_worktree_beside_another_keeping_main_first() {
        let paths: Vec<(String, bool)> = [
            ("/a", true),
            ("/a/b", false),
            ("/a/c", false),
            ("/a/d", false),
        ]
        .into_iter()
        .map(|(p, main)| (p.to_owned(), main))
        .collect();
        let mv = |moving, at, after| moved(&paths, moving, at, after);
        assert_eq!(
            mv("/a/d", "/a/b", false),
            Some(vec!["/a/d".into(), "/a/b".into(), "/a/c".into()])
        );
        assert_eq!(
            mv("/a/b", "/a/d", true),
            Some(vec!["/a/c".into(), "/a/d".into(), "/a/b".into()])
        );
        assert_eq!(
            mv("/a/c", "/a/b", true),
            Some(vec!["/a/b".into(), "/a/c".into(), "/a/d".into()])
        );
        // Onto main lands right after it; main itself doesn't move.
        assert_eq!(
            mv("/a/d", "/a", false),
            Some(vec!["/a/d".into(), "/a/b".into(), "/a/c".into()])
        );
        assert_eq!(mv("/a", "/a/b", true), None);
        assert_eq!(mv("/a/b", "/a/b", true), None);
        assert_eq!(mv("/a/x", "/a/b", true), None);
        assert_eq!(mv("/a/b", "/a/x", true), None);
    }

    #[test]
    fn puts_a_tab_in_front_of_the_one_after_where_it_lands() {
        let w = |n: u8| -> chasm_model::WindowId {
            format!("01JEB6Q8Z3M4N5P6Q7R8S9T{n:03}").parse().unwrap()
        };
        let windows = [w(1), w(2), w(3)];
        let wt = chasm_protocol::WorktreeRef {
            project: p("a"),
            path: "/a".into(),
        };
        let at = |window, after| TabDropAt {
            worktree: wt.clone(),
            window: w(window),
            after,
        };
        let before = |moving, window, after| at(window, after).before(&windows, w(moving));
        assert_eq!(before(3, 1, true), Some(Some(w(2))));
        assert_eq!(before(3, 1, false), Some(Some(w(1))));
        assert_eq!(before(1, 2, true), Some(Some(w(3))));
        assert_eq!(before(1, 3, true), Some(None));
        // Beside where it already is, it stays.
        assert_eq!(before(1, 2, false), None);
        assert_eq!(before(2, 1, true), None);
        assert_eq!(before(3, 2, true), None);
        assert_eq!(before(2, 2, true), None);
        assert_eq!(before(2, 9, true), None);
    }

    #[test]
    fn leaves_what_it_cant_read() {
        assert_eq!(Folds::parse(Some("not json")), Folds::default());
        assert_eq!(Folds::parse(Some("[1]")), Folds::default());
        assert_eq!(Folds::default().patch(Some("not json")), None);
        assert_eq!(Folds::default().patch(Some("[1]")), None);
    }
}
