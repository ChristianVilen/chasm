//! Uncommitted changes appear in full colour, or as a dot when numbers
//! won't fit. The dimmed counts include everything since the branch's
//! base. Clicking either opens its scope in the changes panel.

use chasm_protocol::{ChangeScope, DiffStat};
use gpui::{
    AnyElement, App, ClickEvent, Div, MouseButton, SharedString, Stateful, Window, div, prelude::*,
};

use super::model::WorktreeGroup;
use super::*;
use crate::fmt::plural;

/// What of the stats fits, the richest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fit {
    /// The uncommitted stat and the branch's.
    Both,
    /// The uncommitted stat.
    Uncommitted,
    /// The mark alone: there are uncommitted changes.
    Mark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub uncommitted: Option<DiffStat>,
    /// Absent when it says nothing more than `uncommitted`.
    pub committed: Option<DiffStat>,
    pub fit: Fit,
}

/// A mono caption character's width and the row's chrome around the stats,
/// in design px: card and row insets, the branch icon, and the gaps.
const CHAR: f32 = 6.9;
const CHROME: f32 = 48.;
const PR_BADGE: f32 = 48.;
const MARK: f32 = 9.;
const GAP: f32 = 6.;
/// The name keeps this many characters before the stats take room.
const NAME_KEPT: usize = 12;

fn changed(d: Option<DiffStat>) -> Option<DiffStat> {
    d.filter(|d| d.files > 0)
}

/// The text of a stat: `+N −M`, or its files when only their modes or
/// binary contents changed.
fn counts(d: &DiffStat) -> String {
    if d.added == 0 && d.deleted == 0 {
        plural(d.files as usize, "file", "files")
    } else {
        format!("+{} −{}", d.added, d.deleted)
    }
}

fn width_of(d: &DiffStat) -> f32 {
    counts(d).chars().count() as f32 * CHAR
}

/// The stats a line shows, fitted to a sidebar `width` px wide. `None`
/// when there is nothing to show or no room for any of it. The main
/// checkout's branch stat is its own uncommitted one, so it never adds a
/// second.
pub(super) fn plan(group: &WorktreeGroup, width: f32) -> Option<Plan> {
    let uncommitted = changed(group.uncommitted);
    let branch = changed(group.diff);
    let committed = branch.filter(|b| Some(*b) != uncommitted);
    let name = group.label.chars().count().min(NAME_KEPT) as f32 * CHAR;
    let pr = if group.pr.is_some() { PR_BADGE } else { 0. };
    let room = width - CHROME - pr - name;
    let fit = match (&uncommitted, &committed) {
        (None, None) => return None,
        (Some(u), Some(c)) if width_of(u) + GAP + width_of(c) <= room => Fit::Both,
        (None, Some(c)) if width_of(c) <= room => Fit::Both,
        (Some(u), _) if width_of(u) <= room => Fit::Uncommitted,
        (Some(_), _) if MARK <= room => Fit::Mark,
        _ => return None,
    };
    Some(Plan {
        uncommitted,
        committed,
        fit,
    })
}

/// What the stats say when hovered, as one line.
pub(super) fn tooltip(group: &WorktreeGroup) -> Option<String> {
    let signed = |d: &DiffStat| {
        if d.added == 0 && d.deleted == 0 {
            String::new()
        } else {
            format!(" ({})", counts(d))
        }
    };
    let uncommitted = changed(group.uncommitted).map(|u| {
        format!(
            "{} changed, not committed{}",
            plural(u.files as usize, "file", "files"),
            signed(&u)
        )
    });
    let branch = changed(group.diff)
        .filter(|b| !group.main && Some(*b) != changed(group.uncommitted))
        .map(|b| {
            let ahead = match (group.commits, &group.base) {
                (0, _) => String::new(),
                (n, Some(base)) => format!(
                    "{} ahead of {base}",
                    plural(n as usize, "commit", "commits")
                ),
                (n, None) => format!("{} ahead", plural(n as usize, "commit", "commits")),
            };
            let lead = if ahead.is_empty() {
                format!("{} changed", plural(b.files as usize, "file", "files"))
            } else {
                ahead
            };
            format!("branch: {lead}{}", signed(&b))
        });
    match (uncommitted, branch) {
        (Some(u), Some(b)) => Some(format!("{u} · {b}")),
        (Some(u), None) => Some(u),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn numbers(d: &DiffStat, dim: bool) -> Div {
    let tint = |c| if dim { style::alpha(c, 0.55) } else { c };
    let row = div().flex_none().flex().gap(style::r(GAP));
    if d.added == 0 && d.deleted == 0 {
        let text = plural(d.files as usize, "file", "files");
        row.child(
            div()
                .flex_none()
                .text_color(tint(style::muted()))
                .child(SharedString::from(text)),
        )
    } else {
        row.child(
            div()
                .flex_none()
                .text_color(tint(style::run()))
                .child(SharedString::from(format!("+{}", d.added))),
        )
        .child(
            div()
                .flex_none()
                .text_color(tint(style::fail()))
                .child(SharedString::from(format!("−{}", d.deleted))),
        )
    }
}

/// The stats of `group`'s line, if any fit in `width`, each part passed
/// through `wrap` with its id and the scope it counts.
fn build(
    group: &WorktreeGroup,
    width: f32,
    wrap: impl Fn(String, ChangeScope, Div) -> AnyElement,
) -> Option<Stateful<Div>> {
    let plan = plan(group, width)?;
    let mut row = div()
        .id(SharedString::from(format!("stats-{}", group.path)))
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(GAP))
        .ty(style::ty::CAPTION.mono());
    if let Some(u) = &plan.uncommitted {
        let part = if plan.fit == Fit::Mark {
            div()
                .flex_none()
                .flex()
                .items_center()
                .child(icon(Icon::Dot, style::icon::I9).text_color(style::wait()))
        } else {
            numbers(u, false)
        };
        row = row.child(wrap(
            format!("uncommitted-{}", group.path),
            ChangeScope::Uncommitted {},
            part,
        ));
    }
    if let Some(c) = plan.committed.filter(|_| plan.fit == Fit::Both) {
        row = row.child(wrap(
            format!("branch-{}", group.path),
            ChangeScope::Branch {},
            numbers(&c, true),
        ));
    }
    Some(row)
}

/// The stats of `group`'s line, on a row that holds `chrome` px more than
/// a worktree's line before them: a click on either opens its scope, and
/// hovering says what they count.
pub(super) fn view(
    group: &WorktreeGroup,
    worktree: &WorktreeRef,
    chrome: f32,
    cx: &Ctx,
) -> Option<Stateful<Div>> {
    let on_event = cx.on_event.clone();
    let worktree = worktree.clone();
    linked(
        group,
        cx.props.width - chrome,
        "",
        move |scope, window, cx| {
            on_event(
                SidebarEvent::OpenChanges(worktree.clone(), scope),
                window,
                cx,
            )
        },
    )
}

/// The stats of `group` with room for all of them, as a pane's header
/// shows them beside its place: a click on either passes its scope to
/// `open`, and hovering says what they count.
pub(crate) fn header(
    group: &WorktreeGroup,
    open: impl Fn(ChangeScope, &mut Window, &mut App) + Clone + 'static,
) -> Option<Stateful<Div>> {
    linked(group, f32::INFINITY, "header-", open)
}

/// [`build`]'s stats, clickable, their ids led by `prefix`.
fn linked(
    group: &WorktreeGroup,
    width: f32,
    prefix: &str,
    open: impl Fn(ChangeScope, &mut Window, &mut App) + Clone + 'static,
) -> Option<Stateful<Div>> {
    let tip = SharedString::from(tooltip(group)?);
    let row = build(group, width, |id, scope, body| {
        let open = open.clone();
        let id = format!("{prefix}{id}");
        body.id(SharedString::from(id.clone()))
            .debug_selector(move || id.clone())
            .cursor_pointer()
            .px(style::space::S2)
            .mx(-style::space::S2)
            .rounded(style::radius::R4)
            .hover(|s| s.bg(style::alpha(style::text(), 0.055)))
            // Before a row that acts on the press.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                open(scope.clone(), window, cx)
            })
            .into_any_element()
    })?;
    Some(row.tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx)))
}

/// The same stats with no click or tooltip, for a card that only
/// describes the worktree.
pub(crate) fn describe(group: &WorktreeGroup, width: f32) -> Option<Stateful<Div>> {
    build(group, width, |_, _, body| body.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat(files: u64, added: u64, deleted: u64) -> DiffStat {
        DiffStat {
            files,
            added,
            deleted,
        }
    }

    fn group(
        label: &str,
        diff: Option<DiffStat>,
        uncommitted: Option<DiffStat>,
        commits: u64,
    ) -> WorktreeGroup {
        WorktreeGroup {
            path: "/w".into(),
            label: label.into(),
            detached: false,
            folder: false,
            main: false,
            base: Some("main".into()),
            diff,
            uncommitted,
            commits,
            pr: None,
            committed_ms: None,
            sessions_ms: None,
            agents: Vec::new(),
            shells: Vec::new(),
        }
    }

    #[test]
    fn a_branch_stat_equal_to_the_uncommitted_one_is_hidden() {
        let g = group("feature", Some(stat(3, 12, 4)), Some(stat(3, 12, 4)), 0);
        let p = plan(&g, 336.).unwrap();
        assert_eq!(p.committed, None);
        assert_eq!(p.fit, Fit::Uncommitted);
    }

    #[test]
    fn narrow_rows_drop_the_branch_stat_then_the_numbers() {
        let g = group("feature", Some(stat(9, 1786, 426)), Some(stat(3, 12, 4)), 9);
        assert_eq!(plan(&g, 336.).unwrap().fit, Fit::Both);
        assert_eq!(plan(&g, 200.).unwrap().fit, Fit::Uncommitted);
        assert_eq!(plan(&g, 140.).unwrap().fit, Fit::Uncommitted);
        assert_eq!(plan(&g, 130.).unwrap().fit, Fit::Mark);
        assert_eq!(plan(&g, 100.), None);
    }

    #[test]
    fn unbounded_room_shows_both_stats() {
        let g = group(
            "a-very-long-branch-name",
            Some(stat(9, 1786, 426)),
            Some(stat(3, 12, 4)),
            9,
        );
        assert_eq!(plan(&g, f32::INFINITY).unwrap().fit, Fit::Both);
    }

    #[test]
    fn nothing_changed_shows_nothing() {
        let g = group("feature", Some(stat(0, 0, 0)), Some(stat(0, 0, 0)), 0);
        assert_eq!(plan(&g, 336.), None);
        assert_eq!(tooltip(&g), None);
    }
}
