//! Uncommitted changes appear in full colour, or as a dot when numbers
//! won't fit. The dimmed counts include everything since the branch's
//! base. Clicking either opens its scope in the changes panel. Their
//! tooltip says what they count, unless the worktree's hover card does.

use std::rc::Rc;

use chasm_protocol::{ChangeScope, DiffStat};
use gpui::{
    AnyElement, AnyView, App, ClickEvent, Context, Div, MouseButton, SharedString, Stateful,
    Window, div, prelude::*,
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

/// The room a line has for its stats, in design px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Room {
    /// For numbers.
    pub numbers: f32,
    /// For the mark, which a line's name may give way to further.
    pub mark: f32,
}

impl Room {
    /// Room for all of them.
    const ALL: Self = Self {
        numbers: f32::INFINITY,
        mark: f32::INFINITY,
    };

    /// What `group`'s heading leaves in a sidebar `width` px wide.
    pub(super) fn heading(group: &WorktreeGroup, width: f32) -> Self {
        let name = group.label.chars().count().min(NAME_KEPT) as f32 * CHAR;
        let badge = match group.pr.is_some() || group.issue.is_some() {
            true => BADGE,
            false => 0.,
        };
        let room = width - CHROME - badge - name;
        Self {
            numbers: room,
            mark: room,
        }
    }
}

/// A mono caption character's width and the row's chrome around the stats,
/// in design px: card and row insets, the branch icon, and the gaps.
pub(super) const CHAR: f32 = 6.9;
const CHROME: f32 = 48.;
/// A pull request's badge, or an issue's.
pub(super) const BADGE: f32 = 48.;
const MARK: f32 = 9.;
const GAP: f32 = 6.;
/// The name keeps this many characters before the stats take room.
pub(super) const NAME_KEPT: usize = 12;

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

/// The stats a line shows, fitted to its `room`. `None`
/// when there is nothing to show or no room for any of it. The main
/// checkout's branch stat is its own uncommitted one, so it never adds a
/// second.
pub(super) fn plan(group: &WorktreeGroup, room: Room) -> Option<Plan> {
    let uncommitted = changed(group.uncommitted);
    let branch = changed(group.diff);
    let committed = branch.filter(|b| Some(*b) != uncommitted);
    let Room {
        numbers: room,
        mark,
    } = room;
    let fit = match (&uncommitted, &committed) {
        (None, None) => return None,
        (Some(u), Some(c)) if width_of(u) + GAP + width_of(c) <= room => Fit::Both,
        (None, Some(c)) if width_of(c) <= room => Fit::Both,
        (Some(u), _) if width_of(u) <= room => Fit::Uncommitted,
        (Some(_), _) if MARK <= mark => Fit::Mark,
        _ => return None,
    };
    Some(Plan {
        uncommitted,
        committed,
        fit,
    })
}

/// The branch's stat, where it says more than the uncommitted one.
fn beyond_uncommitted(group: &WorktreeGroup) -> Option<DiffStat> {
    changed(group.diff).filter(|b| !group.main && Some(*b) != changed(group.uncommitted))
}

/// `2 commits ahead of main`, if the branch has any.
fn ahead(group: &WorktreeGroup) -> Option<String> {
    let commits = plural(group.commits as usize, "commit", "commits");
    match (group.commits, &group.base) {
        (0, _) => None,
        (_, Some(base)) => Some(format!("{commits} ahead of {base}")),
        (_, None) => Some(format!("{commits} ahead")),
    }
}

/// What the stats count, for a card that shows their numbers above it.
pub(crate) fn summary(group: &WorktreeGroup) -> Option<String> {
    let uncommitted = changed(group.uncommitted)
        .map(|u| plural(u.files as usize, "uncommitted file", "uncommitted files"));
    let branch = beyond_uncommitted(group).map(|b| {
        ahead(group).unwrap_or_else(|| {
            let files = plural(b.files as usize, "file", "files");
            match &group.base {
                Some(base) => format!("{files} changed since {base}"),
                None => format!("{files} changed on the branch"),
            }
        })
    });
    let parts: Vec<String> = uncommitted.into_iter().chain(branch).collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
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
    let branch = beyond_uncommitted(group).map(|b| {
        let lead = ahead(group)
            .unwrap_or_else(|| format!("{} changed", plural(b.files as usize, "file", "files")));
        format!("branch: {lead}{}", signed(&b))
    });
    match (uncommitted, branch) {
        (Some(u), Some(b)) => Some(format!("{u} · {b}")),
        (Some(u), None) => Some(u),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

pub(crate) fn numbers(d: &DiffStat, dim: bool, base: style::ty::Type, tone: Tone) -> Div {
    let tint = |c| style::alpha(tone.of(c), if dim { 0.55 } else { 1. });
    let row = div().flex_none().flex().gap(style::r(GAP));
    if d.added == 0 && d.deleted == 0 {
        let text = plural(d.files as usize, "file", "files");
        row.child(
            div()
                .flex_none()
                .text_color(tint(style::muted()))
                .child(SharedString::from(text))
                .beside(style::ty::CAPTION.mono(), base),
        )
    } else {
        row.child(
            div()
                .flex_none()
                .text_color(tint(style::run()))
                .child(SharedString::from(format!("+{}", d.added)))
                .beside(style::ty::CAPTION.mono(), base),
        )
        .child(
            div()
                .flex_none()
                .text_color(tint(style::fail()))
                .child(SharedString::from(format!("−{}", d.deleted)))
                .beside(style::ty::CAPTION.mono(), base),
        )
    }
}

/// The stats of `group`'s line, if any fit in `room`, each part passed
/// through `wrap` with its id and the scope it counts, on the baseline of
/// the text of role `base` beside them.
fn build(
    group: &WorktreeGroup,
    room: Room,
    base: style::ty::Type,
    tone: Tone,
    wrap: impl Fn(String, ChangeScope, Div) -> AnyElement,
) -> Option<Stateful<Div>> {
    let plan = plan(group, room)?;
    let mut row = div()
        .id(SharedString::from(format!("stats-{}", group.path)))
        .flex_none()
        .flex()
        .items_center()
        .gap(style::r(GAP));
    if let Some(u) = &plan.uncommitted {
        let part = if plan.fit == Fit::Mark {
            div()
                .flex_none()
                .flex()
                .items_center()
                .child(icon(Icon::Dot, style::icon::I9).text_color(tone.of(style::wait())))
        } else {
            numbers(u, false, base, tone)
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
            numbers(&c, true, base, tone),
        ));
    }
    Some(row)
}

/// Whether the card that shows for a hover of the stats' row says what
/// they count.
pub(super) type Carded = Rc<dyn Fn(&App) -> bool>;

/// The stats' tooltip, drawn only while no card says the same: a card can
/// come or go while the pointer rests on them.
struct Tip {
    tip: AnyView,
    id: SharedString,
    carded: Option<Carded>,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let carded = self.carded.as_ref().is_some_and(|carded| carded(cx));
        let id = self.id.clone();
        div().when(!carded, |d| {
            d.debug_selector(move || id.to_string())
                .child(self.tip.clone())
        })
    }
}

/// The stats of `group`'s line that fit in `room`: a click on either opens
/// its scope, and hovering says what they count, unless `carded`.
pub(super) fn view(
    group: &WorktreeGroup,
    worktree: &WorktreeRef,
    room: Room,
    carded: Carded,
    cx: &Ctx,
) -> Option<Stateful<Div>> {
    let on_event = cx.on_event.clone();
    let worktree = worktree.clone();
    linked(
        group,
        room,
        style::ty::CAPTION.mono(),
        "",
        Some(carded),
        cx.props.tone,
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
    linked(
        group,
        Room::ALL,
        style::ty::LABEL,
        "header-",
        None,
        Tone::LIVE,
        open,
    )
}

/// [`build`]'s stats, clickable, their ids led by `prefix`.
fn linked(
    group: &WorktreeGroup,
    room: Room,
    base: style::ty::Type,
    prefix: &str,
    carded: Option<Carded>,
    tone: Tone,
    open: impl Fn(ChangeScope, &mut Window, &mut App) + Clone + 'static,
) -> Option<Stateful<Div>> {
    let tip = SharedString::from(tooltip(group)?);
    let row = build(group, room, base, tone, |id, scope, body| {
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
    let id = SharedString::from(format!("{prefix}stats-tip-{}", group.path));
    Some(row.tooltip_beside(move |_, cx| {
        let tip = Tip {
            tip: crate::tooltip::text(tip.clone(), cx),
            id: id.clone(),
            carded: carded.clone(),
        };
        cx.new(|_| tip).into()
    }))
}

/// All of the same stats with no click or tooltip, for a card that only
/// describes the worktree, beside its name of role `base`.
pub(crate) fn describe(group: &WorktreeGroup, base: style::ty::Type) -> Option<Stateful<Div>> {
    build(group, Room::ALL, base, Tone::LIVE, |_, _, body| {
        body.into_any_element()
    })
}
