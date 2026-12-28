//! With `sidebar.compact_worktrees`, a worktree with one agent and nothing
//! else is that agent's row, which stands for the worktree too: its hover
//! card and menu tell of both. Its second line is the worktree's: the
//! branch and how it stands. The headings of other worktrees start where these rows do, and their lines a step further in,
//! so that a heading never reads as part of the row above it.

use super::focus::Workers;
use super::*;

/// How far a line is indented under its worktree's heading, and its number
/// inside it, which so stands under the branch's name.
const LINE_INDENT: f32 = 17.;
const LINE_START: f32 = 5.;

/// The indent of a row and of a heading, inside its side border's width.
const START: f32 = 2.;

/// The gap between the parts of a row.
const ROW_GAP: f32 = 7.;

/// What the second line holds besides the branch, badge and stats, in
/// design px: the insets of the sidebar, the rail and the row, the glyph
/// and what it stands under, and every gap.
const UNDER_CHROME: f32 = 128.;

/// The room of the chevron that folds a lead's workers.
const CHEVRON: f32 = 16.;

/// Where the middle of a row's status glyph is, past its indent, number and
/// a gap. The guides of an agent's subagents and of its workers both stand
/// under it, so that they are one line.
const STATUS: f32 = START + 1. + 10. + ROW_GAP + 7.;

/// The guide of a row's subagents, inside the row's indent.
pub(super) const SUBAGENTS: f32 = STATUS - START - 1.;

/// How much less room a worker has under a compact lead.
pub(super) const WORKERS_LESS: f32 = 11.;

/// What an agent's row holds of its worktree.
pub(super) struct Parts {
    /// The chevron that folds its workers, after its title.
    pub fold: Option<AnyElement>,
    /// Its second line.
    pub under: Div,
}

/// The indent of a line under its worktree's heading, which is `shown` of
/// the way in.
pub(super) fn indented(frame: Stateful<Div>, shown: f32, cx: &Ctx) -> Stateful<Div> {
    match cx.props.compact {
        true => (frame.ml(style::r(LINE_INDENT * shown)))
            .pl(style::r(START + (LINE_START - START) * shown)),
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

/// `card`'s row, which is its agent `a`'s, with the workers it leads.
pub(super) fn row(card: &Card, l: &Line, a: &AgentLine, cx: &Ctx) -> Div {
    let (worktree, group) = (&card.worktree, card.group);
    let selected = cx.props.selected.is_some_and(|s| l.shows(s));
    let quiets = |d: Div| peek::quiets(d, cx.props.peek);
    let op = cx.props.ops.get(worktree);
    let landed = (cx.props.landed.get(worktree))
        .filter(|_| op.is_none())
        .and_then(|count| merge_card::landed_tag(count, worktree, cx));
    let workers = card.workers_at(0);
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

    let folded = workers.filter(|w| w.folded);
    let fold = workers.map(|w| quiets(div().flex_none().child(fold(w, cx))).into_any_element());
    let under = {
        let badge = worktree_badge(group, worktree, cx);
        // The rows of a chasmd that isn't there say nothing of now.
        let now = op.is_none() && cx.props.lists_current && !cx.props.offline;
        let name = group.label.chars().count().min(stats::NAME_KEPT) as f32 * stats::CHAR;
        let taken = if badge.is_some() { stats::BADGE } else { 0. }
            + if folded.is_some() { BADGE_ROOM } else { 0. };
        let room = cx.props.width - UNDER_CHROME - name - taken;
        let behind = (now.then(|| upstream::tag(group, worktree, room, cx))).flatten();
        let room = room - behind.as_ref().map_or(0., |(_, takes)| *takes);
        let color = if selected {
            style::text2()
        } else {
            style::muted()
        };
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
            }))
            // At the line's end and no taller than it.
            .children(folded.map(|w| {
                let badge = folded_badge(w, cx)
                    .h(style::r(16.))
                    .min_w(px(0.))
                    .mr(px(0.));
                quiets(div().flex_none().flex().ml_auto().child(badge))
            }))
    };

    let on_event = cx.on_event.clone();
    let selection = l.selection();
    let chosen = cx.props.chosen_worktrees.contains(worktree);
    let on = cx.props.worktree == Some(worktree);
    let parts = Parts { fold, under };
    let frame = agent_line(a, cx.shortcut(l.shortcut), selected, Some(parts), cx)
        .mx(px(0.))
        .pl(style::r(START + 1.))
        .pr(style::r(9.))
        .pb(style::space::S4)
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
    let first = frame.into_any_element();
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
                    // From where its number stood under the heading.
                    let from = LINE_INDENT + LINE_START - START - 1.;
                    d.ml(style::r(from * (1. - done)))
                })
                .children(first),
        )
        .children(workers.and_then(|w| workers::body(w, STATUS, true, cx)))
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
