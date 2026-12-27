//! With `sidebar.compact_worktrees`, a worktree with one agent and nothing
//! else is that agent's row, which stands for the worktree too: its hover
//! card and menu tell of both. A second line names the branch, only where
//! there is more to say than the title and the diff. The headings of other
//! worktrees start where these rows do, and their lines a step further in,
//! so that a heading never reads as part of the row above it.

use super::focus::Workers;
use super::*;

/// How far a line is indented under its worktree's heading, so that its
/// number stands under the branch's name.
const LINE_INDENT: f32 = 20.;

/// The indent of a row and of a heading, inside its side border's width.
const START: f32 = 2.;

/// The gap between the parts of a row.
const ROW_GAP: f32 = 7.;

/// What a row holds besides its title, its stats and its end, in design
/// px: the insets of the sidebar, the rail and the row, the number, two
/// glyphs and every gap.
const ROW_CHROME: f32 = 114.;

/// The same of its second line, besides the branch, badge and stats.
const UNDER_CHROME: f32 = 128.;

/// The title's room before the stats take any, and in a sidebar narrower
/// than [`NARROW`].
const TITLE: f32 = 100.;
const NARROW_TITLE: f32 = 78.;
const NARROW: f32 = 300.;

/// A character's width in a title and in a time, on average.
const TITLE_CHAR: f32 = 6.8;
const TIME_CHAR: f32 = 6.5;

/// The room of the chevron that folds a lead's workers.
const CHEVRON: f32 = 16.;

/// The room of a line's markers and of its ports or runaway chip.
const MARKER: f32 = 19.;
const BADGE: f32 = 52.;

/// How far a lead's workers are indented: their guide stands under its
/// status.
const WORKERS_INDENT: f32 = 25.;

/// How much less room a worker has under a compact lead.
pub(super) const WORKERS_LESS: f32 = 9.;

/// What an agent's row holds of its worktree.
pub(super) struct Parts {
    /// After its title.
    pub beside: Vec<AnyElement>,
    /// Its second line.
    pub under: Option<Div>,
}

/// The indent of a line under its worktree's heading, which is `shown` of
/// the way in.
pub(super) fn indented(frame: Stateful<Div>, shown: f32, cx: &Ctx) -> Stateful<Div> {
    match cx.props.compact {
        true => (frame.ml(style::r(LINE_INDENT * shown))).pl(style::r(START)),
        false => frame,
    }
}

/// How far along `worktree` is from the card it had to what it is now, and
/// that card, while it was one row and has a heading now, or the other way
/// round.
pub(super) fn turned<'a>(
    worktree: &WorktreeRef,
    one: bool,
    cx: &'a Ctx,
) -> Option<(f32, &'a Card<'a>)> {
    let swap = (cx.props.swap).filter(|s| s.eases && cx.props.compact)?;
    let before = card_before(swap, worktree)?;
    (before.sole_agent().is_some() != one).then_some((swap.done, before))
}

/// Where a worktree's heading starts.
pub(super) fn heading_start(cx: &Ctx) -> gpui::Rems {
    style::r(if cx.props.compact { START } else { 7. })
}

/// The gap under `part` of `project`'s body, which isn't its last.
pub(super) fn gap_after(project: &FocusProject, part: Part, cx: &Ctx) -> f32 {
    let one = |k: usize| {
        (project.cards.get(k)).is_some_and(|c| c.sole_agent().is_some() && c.workers.is_empty())
    };
    match part {
        _ if !cx.props.compact => 4.,
        Part::Card(k) if one(k) && one(k + 1) => 2.,
        _ => 3.,
    }
}

/// Whether `title` already tells the branch: at least half of the branch's
/// words start as a word of the title does.
fn says(title: &str, branch: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        (text.to_lowercase().split(|c: char| !c.is_alphanumeric()))
            .filter(|w| w.chars().count() > 2)
            .map(str::to_owned)
            .collect()
    };
    let title = words(title);
    let mut branch = words(branch);
    branch.retain(|w| w != "fix");
    let told = (branch.iter())
        .filter(|w| {
            let start: String = w.chars().take(4).collect();
            title.iter().any(|t| t.starts_with(&start))
        })
        .count();
    !branch.is_empty() && told * 2 >= branch.len()
}

/// Whether the worktree of `card` has a second line under `title`.
fn has_under(card: &Card, title: &str, landed: bool, cx: &Ctx) -> bool {
    let group = card.group;
    group.pr.is_some()
        || group.issue.is_some()
        || landed
        || cx.props.ops.contains_key(&card.worktree)
        || upstream::behind(group).is_some()
        || !group.folder && (group.main || group.detached || !says(title, &group.label))
}

/// `card`'s row, which is its agent `a`'s, with the workers it leads.
pub(super) fn row(card: &Card, l: &Line, a: &AgentLine, cx: &Ctx) -> Div {
    let (worktree, group) = (&card.worktree, card.group);
    let selected = cx.props.selected.is_some_and(|s| l.shows(s));
    let quiets = |d: Div| peek::quiets(d, cx.props.peek);
    let title = model::agent_name(a.row);
    let op = cx.props.ops.get(worktree);
    let landed = (cx.props.landed.get(worktree))
        .filter(|_| op.is_none())
        .and_then(|count| merge::landed_tag(count, &group.path, cx));
    let workers = card.workers_at(0);
    let two = has_under(card, &title, landed.is_some(), cx);
    let stats = |room: f32| {
        let carded: stats::Carded = {
            let (carded, id) = (cx.props.peek.worker_carded.clone(), a.id);
            Rc::new(move |cx| carded(id, cx))
        };
        let room = stats::Room {
            numbers: room,
            mark: room,
        };
        stats::view(group, worktree, room, carded, cx)
            .filter(|_| op.is_none() && landed.is_none())
            .map(IntoElement::into_any_element)
    };
    let device = device_mark(group, worktree, cx).map(quiets);

    let mut beside = Vec::new();
    if let Some(w) = workers {
        beside.push(quiets(div().flex_none().child(fold(w, cx))).into_any_element());
    }
    let under = if two {
        let badge = worktree_badge(group, cx);
        // The rows of a chasmd that isn't there say nothing of now.
        let now = op.is_none() && cx.props.lists_current && !cx.props.offline;
        let name = group.label.chars().count().min(stats::NAME_KEPT) as f32 * stats::CHAR;
        let room =
            cx.props.width - UNDER_CHROME - name - if badge.is_some() { stats::BADGE } else { 0. };
        let behind = (now.then(|| upstream::tag(group, worktree, room, cx))).flatten();
        let room = room - behind.as_ref().map_or(0., |(_, takes)| *takes);
        let color = if selected {
            style::text2()
        } else {
            style::muted()
        };
        Some(
            div()
                .debug_selector(|| format!("compact-branch-{}", group.path))
                .relative()
                .flex()
                .items_center()
                .gap(style::r(ROW_GAP))
                .h(style::r(16.))
                .mt(style::r(-1.))
                // Under the harness.
                .pl(style::r(38.))
                .child(tic(worktree_glyph(group, op, style::icon::I12, 1., cx)))
                .child(card_name(worktree_label(group), color))
                .children(badge.map(|b| quiets(div().flex_none().flex().child(b))))
                .children(stats(room))
                .children(landed.map(quiets))
                .children(behind.map(|(tag, _)| quiets(tag)))
                .children(device)
                .children(op.map(|op| {
                    let tag = op_tag(op, worktree, cx);
                    // The card tells of a merge; anything else has a tooltip.
                    match op.merge {
                        Some(_) => tag.into_any_element(),
                        None => quiets(div().flex_none().flex().child(tag)).into_any_element(),
                    }
                })),
        )
    } else {
        beside.extend(stats(stats_room(a, &title, workers, device.is_some(), cx)));
        beside.extend(device.map(IntoElement::into_any_element));
        None
    };

    let on_event = cx.on_event.clone();
    let selection = l.selection();
    let chosen = cx.props.chosen_worktrees.contains(worktree);
    let on = cx.props.worktree == Some(worktree);
    let parts = Parts { beside, under };
    let frame = agent_line(a, cx.shortcut(l.shortcut), selected, Some(parts), cx)
        .mx(px(0.))
        .pl(style::r(START + 1.))
        .pr(style::r(9.))
        .when(two, |d| d.pb(style::space::S4))
        .when(on && !selected, |d| d.bg(style::alpha(style::text(), 0.03)))
        .when(chosen || cx.props.chosen.contains(&a.id), |d| {
            d.bg(style::sel())
        })
        .on_click(move |event: &ClickEvent, window, cx| {
            on_event(clicked(selection, event, cx), window, cx)
        })
        .children(reveal_mark(|s| l.shows(s), cx))
        .children(reveal_worktree_mark(worktree, cx));
    let frame = match worktree_drag(card, cx) {
        Some(drag) => frame.on_drag(drag, |drag, _, _, cx| {
            cx.new(|_| DragChip(drag.name.clone()))
        }),
        None => frame,
    };
    let folded = workers.filter(|w| w.folded);
    let first = match folded {
        Some(w) => div()
            .flex()
            .items_center()
            .child(frame.flex_1().min_w_0())
            .child(folded_badge(w, cx))
            .into_any_element(),
        None => frame.into_any_element(),
    };
    let first = match cx.props.swap {
        Some(swap) => {
            let before = lines_before(swap, worktree);
            swap.show_lines(before, &card.lines, vec![first], cx)
        }
        None => vec![first],
    };
    let card_id = format!("worktree-card-{}", group.path);
    let turned = turned(worktree, true, cx);
    line_stack()
        .debug_selector(move || card_id)
        .children(turned.map(|(done, before)| ease::goes(card_heading(before, cx), done)))
        .child(
            line_stack()
                .when_some(turned, |d, (done, _)| {
                    d.ml(style::r(LINE_INDENT * (1. - done)))
                })
                .children(first),
        )
        .children(workers.and_then(|w| workers::body(w, WORKERS_INDENT, true, cx)))
}

/// The room the row of `a` has for its worktree's stats beside `title`.
fn stats_room(
    a: &AgentLine,
    title: &str,
    workers: Option<&Workers>,
    device: bool,
    cx: &Ctx,
) -> f32 {
    let width = cx.props.width;
    let time = (a.row)
        .and_then(|r| clock::slot(r, cx.props.frozen_ms.unwrap_or(cx.now_ms)))
        .map_or(0., |slot| slot.text.chars().count() as f32 * TIME_CHAR);
    let end = strip_room(a.row).max(time);
    let least = if width < NARROW { NARROW_TITLE } else { TITLE };
    let title = (title.chars().count() as f32 * TITLE_CHAR).min(least);
    let row = a.row;
    let markers = [
        a.detached,
        device,
        row.is_some_and(|r| r.draft),
        row.is_some_and(|r| r.armed.is_some()),
    ];
    let markers = markers.into_iter().filter(|m| *m).count() as f32 * MARKER;
    let badge = !cx.props.ports.agent(a.id, &a.beside).is_empty()
        || cx.props.chips.agent(a.id, &a.beside).is_some();
    let workers = match workers {
        Some(w) if w.folded => CHEVRON + ROW_GAP + BADGE_ROOM,
        Some(_) => CHEVRON + ROW_GAP,
        None => 0.,
    };
    width - ROW_CHROME - ROW_GAP - end - title - markers - workers - if badge { BADGE } else { 0. }
}

/// The chevron after a lead's title that folds its workers.
fn fold(w: &Workers, cx: &Ctx) -> Stateful<Div> {
    let on_toggle = cx.on_event.clone();
    let lead = w.lead;
    workers_disclosure(w, cx)
        .w(style::r(CHEVRON))
        .h(style::r(20.))
        // The press is the chevron's, not the row's under it.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_toggle(SidebarEvent::ToggleWorkers(lead), window, cx)
        })
}

#[cfg(test)]
mod tests {
    use super::says;

    #[test]
    fn a_title_says_a_branch_that_shares_half_its_words() {
        for (title, branch) in [
            (
                "Run in terminal button for Claude's code",
                "run-in-terminal",
            ),
            ("Survey Chasm against T3 Code", "gap-survey"),
            ("Navigating the sidebar", "navigate-sidebar"),
        ] {
            assert!(says(title, branch), "{title} / {branch}");
        }
        for (title, branch) in [
            ("Fix @ autocomplete lag and flicker", "at-menu-speed"),
            ("Fix the build", "fix-parser"),
            ("Untitled", "main"),
            ("Anything", "a-b"),
        ] {
            assert!(!says(title, branch), "{title} / {branch}");
        }
    }
}
