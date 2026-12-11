//! A worktree line's diff stats: what is not committed yet, in full
//! colour behind a mark, then everything on the branch since its base,
//! dimmed. They are the Uncommitted and Branch scopes of the changes
//! panel, and a click on either opens its scope.

use chasm_protocol::{ChangeScope, DiffStat};
use gpui::{AnyElement, ClickEvent, Div, MouseButton, SharedString, Stateful, div, prelude::*};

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
    let with_mark = |d: &DiffStat| MARK + GAP + width_of(d);
    let fit = match (&uncommitted, &committed) {
        (None, None) => return None,
        (Some(u), Some(c)) if with_mark(u) + GAP + width_of(c) <= room => Fit::Both,
        (None, Some(c)) if width_of(c) <= room => Fit::Both,
        (Some(u), _) if with_mark(u) <= room => Fit::Uncommitted,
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
        let mut part = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(style::r(GAP))
            .child(icon(Icon::Dot, style::icon::I9).text_color(style::wait()));
        if plan.fit != Fit::Mark {
            part = part.child(numbers(u, false));
        }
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

/// The stats of `group`'s line: a click on either opens its scope, and
/// hovering says what they count.
pub(super) fn view(
    group: &WorktreeGroup,
    worktree: &WorktreeRef,
    cx: &Ctx,
) -> Option<Stateful<Div>> {
    let tip = SharedString::from(tooltip(group)?);
    let row = build(group, cx.props.width, |id, scope, body| {
        let on_event = cx.on_event.clone();
        let worktree = worktree.clone();
        body.id(SharedString::from(id))
            .cursor_pointer()
            // Before a row that acts on the press.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_event(
                    SidebarEvent::OpenChanges(worktree.clone(), scope.clone()),
                    window,
                    cx,
                )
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
            agents: Vec::new(),
            shells: Vec::new(),
        }
    }

    #[test]
    fn both_show_when_there_is_room() {
        let g = group("feature", Some(stat(9, 1786, 426)), Some(stat(3, 12, 4)), 9);
        let p = plan(&g, 336.).unwrap();
        assert_eq!(p.fit, Fit::Both);
        assert_eq!(p.committed, Some(stat(9, 1786, 426)));
    }

    #[test]
    fn a_branch_stat_equal_to_the_uncommitted_one_is_hidden() {
        let g = group("feature", Some(stat(3, 12, 4)), Some(stat(3, 12, 4)), 0);
        let p = plan(&g, 336.).unwrap();
        assert_eq!(p.committed, None);
        assert_eq!(p.fit, Fit::Uncommitted);
    }

    #[test]
    fn committed_work_alone_has_no_mark() {
        let g = group("feature", Some(stat(2, 8, 1)), Some(stat(0, 0, 0)), 2);
        let p = plan(&g, 336.).unwrap();
        assert_eq!((p.uncommitted, p.fit), (None, Fit::Both));
    }

    #[test]
    fn narrow_rows_drop_the_branch_stat_then_the_numbers() {
        let g = group("feature", Some(stat(9, 1786, 426)), Some(stat(3, 12, 4)), 9);
        assert_eq!(plan(&g, 336.).unwrap().fit, Fit::Both);
        assert_eq!(plan(&g, 200.).unwrap().fit, Fit::Uncommitted);
        assert_eq!(plan(&g, 130.).unwrap().fit, Fit::Mark);
        assert_eq!(plan(&g, 100.), None);
    }

    #[test]
    fn nothing_changed_shows_nothing() {
        let g = group("feature", Some(stat(0, 0, 0)), Some(stat(0, 0, 0)), 0);
        assert_eq!(plan(&g, 336.), None);
        assert_eq!(tooltip(&g), None);
    }

    #[test]
    fn the_main_checkout_shows_its_uncommitted_stat_on_a_typical_sidebar() {
        // The Changes panel's "16 files · +31 −397" for the main checkout:
        // its branch stat is the same, so only the uncommitted one shows.
        let mut main = group("main", Some(stat(16, 31, 397)), Some(stat(16, 31, 397)), 0);
        main.main = true;
        for width in [240., 260., 336.] {
            let p = plan(&main, width).unwrap();
            assert_eq!(p.fit, Fit::Uncommitted, "at {width}px");
            assert_eq!(p.uncommitted, Some(stat(16, 31, 397)));
            assert_eq!(p.committed, None);
        }
    }

    #[test]
    fn a_long_name_and_a_pull_request_still_leave_room_for_the_numbers() {
        let mut g = group(
            "a-long-branch-name",
            Some(stat(16, 31, 397)),
            Some(stat(16, 31, 397)),
            0,
        );
        g.pr = Some(chasm_protocol::PullRequest {
            number: 1234,
            url: String::new(),
            state: chasm_protocol::PrState::Open,
            checks: None,
            review: None,
            head_sha: None,
            base: None,
        });
        assert_eq!(plan(&g, 260.).unwrap().fit, Fit::Uncommitted);
    }

    #[test]
    fn the_tooltip_names_both_stats() {
        let g = group("feature", Some(stat(9, 1786, 426)), Some(stat(3, 12, 4)), 9);
        assert_eq!(
            tooltip(&g).unwrap(),
            "3 files changed, not committed (+12 −4) · branch: 9 commits ahead of main (+1786 −426)"
        );
        let mut main = group("main", Some(stat(3, 12, 4)), Some(stat(3, 12, 4)), 0);
        main.main = true;
        assert_eq!(
            tooltip(&main).unwrap(),
            "3 files changed, not committed (+12 −4)"
        );
    }
}
