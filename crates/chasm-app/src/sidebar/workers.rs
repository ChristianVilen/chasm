//! A lead's workers under its line, a compact row each along a guide:
//! the worker's branch, with the tail that tells it from its siblings
//! bright, its diff and its time. A
//! disclosure beside the lead's line folds them, and while folded a badge
//! counts them, or names how many wait on the user and goes to the most
//! pressing: on the worktree's line when the card has one lead, else on
//! the lead's own line.

use super::*;
use chasm_ui::fade::Hover;
use focus::{Worker, Workers};

/// How much more a worker's row holds before its diff stats than a
/// worktree's line: the guide's indent, the number and the status glyph.
const ROW_CHROME: f32 = 48.;

/// The room a folded lead's badge takes from its worktree's line.
pub(super) const BADGE_ROOM: f32 = 84.;

/// A lead's line with its workers under it while they show; folded, the
/// badge counting them beside the line when `badge`.
pub(super) fn lead_group(
    l: &Line,
    w: &Workers,
    worktree: &WorktreeRef,
    badge: bool,
    cx: &Ctx,
) -> Div {
    let lead =
        lead_line(l, w, worktree, cx).when(badge && w.folded, |d| d.child(folded_badge(w, cx)));
    line_stack()
        .child(lead)
        .when(!w.folded, |d| d.child(rows(w, cx)))
}

/// The lead's line, behind the disclosure that folds its workers.
fn lead_line(l: &Line, w: &Workers, worktree: &WorktreeRef, cx: &Ctx) -> Div {
    let hides = w.folded && w.holds(cx.props.worktree, cx.props.selected);
    let tip = match w.folded {
        true => "Show workers",
        false => "Fold workers",
    };
    let toggle = disclosure(
        SharedString::from(format!("workers-fold-{}", w.lead)),
        !w.folded,
        hides,
        tip,
    );
    let on_toggle = cx.on_event.clone();
    let lead = w.lead;
    div()
        .flex()
        .items_center()
        .child(toggle.on_click(move |_: &ClickEvent, window, cx| {
            on_toggle(SidebarEvent::ToggleWorkers(lead), window, cx)
        }))
        .child(line_styled(l, cx, |d| {
            tab_drag_source(
                d.flex_1().min_w_0().ml(px(0.)).pl(style::r(3.)),
                l,
                worktree,
                cx,
            )
        }))
}

/// A chevron that folds or unfolds, filled while it hides the selection.
fn disclosure(id: SharedString, open: bool, hides: bool, tip: &'static str) -> Stateful<Div> {
    let group = SharedString::from(format!("{id}-hover"));
    div()
        .id(id)
        .group(group.clone())
        .flex_none()
        .w(style::r(20.))
        .h(style::r(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(style::radius::R5)
        .cursor_pointer()
        .when(hides, |d| d.bg(style::sel()))
        .when(!hides, |d| d.hover(|s| s.bg(style::hover())))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip, cx))
        .child(
            icon(
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                style::icon::I12,
            )
            .text_color(if hides {
                style::accent()
            } else {
                style::faint()
            })
            .group_hover(group, |s| s.text_color(style::strong())),
        )
}

/// What a folded lead says of its workers, beside its worktree's or its
/// own line rather than in it, clear of that line's hover strip: how many
/// need the user, in the glyph and colour of the most pressing cause, and
/// going to it; else how many there are, unfolding them.
pub(super) fn folded_badge(w: &Workers, cx: &Ctx) -> Stateful<Div> {
    let waiting = w.waiting();
    let on_event = cx.on_event.clone();
    let badge = div()
        .id(SharedString::from(format!("workers-badge-{}", w.lead)))
        .flex_none()
        .mr(style::r(4.))
        .flex()
        .items_center()
        .gap(style::r(4.))
        .h(style::r(20.))
        .px(style::r(6.))
        .rounded(style::radius::R5)
        .ty(style::ty::CAPTION)
        .whitespace_nowrap()
        .cursor_pointer()
        // Before the worktree's line, which acts on the press.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    let Some(first) = waiting.first() else {
        let lead = w.lead;
        return badge
            .bg(style::alpha(style::text(), 0.055))
            .text_color(style::text2())
            .hover(|s| s.bg(style::edge()))
            .tooltip_beside(|_, cx| crate::tooltip::text("Show workers", cx))
            .on_click(move |_: &ClickEvent, window, cx| {
                cx.stop_propagation();
                on_event(SidebarEvent::ShowWorkers(lead), window, cx)
            })
            .child(SharedString::from(crate::fmt::plural(
                w.rows.len(),
                "worker",
                "workers",
            )));
    };
    let target = first.id;
    let (glyph, color) = agent_glyph(Some(first));
    let questions = waiting.iter().all(|a| {
        (a.effective.as_ref()).is_some_and(|e| {
            matches!(
                e.reason,
                AttentionReason::Secret {} | AttentionReason::Question {}
            )
        })
    });
    let (count, why) = match (questions, waiting.len()) {
        (true, _) => ("waiting", "waiting for your answer"),
        (false, 1) => ("needs you", "which needs you"),
        (false, _) => ("need you", "which needs you"),
    };
    let lead = w.lead;
    let tip = SharedString::from(format!("Go to {}, {why}", first.title));
    badge
        .bg(style::alpha(color, 0.125))
        .text_color(color)
        .font_weight(FontWeight::MEDIUM)
        .hover(move |s| s.bg(style::alpha(color, 0.21)))
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx))
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            // Unfolded first: the selection may not move, which is what
            // otherwise unfolds a worker's lead.
            on_event(SidebarEvent::ShowWorkers(lead), window, cx);
            on_event(SidebarEvent::Select(Selection::Agent(target)), window, cx)
        })
        .child(status_icon(glyph, style::icon::I12, color))
        .child(SharedString::from(format!("{} {count}", waiting.len())))
}

/// The rows of `w`, along a guide from the lead's line.
fn rows(w: &Workers, cx: &Ctx) -> Div {
    let n = w.rows.len();
    div()
        .flex()
        .flex_col()
        .ml(style::r(10.))
        .children((w.rows.iter().enumerate()).map(|(k, r)| guided(r, k == 0, k + 1 == n, cx)))
}

/// A worker's row with its piece of the guide: an elbow to it, and the
/// rail on to the next. Two pixels part adjacent rows, which the rail
/// spans.
fn guided(w: &Worker, first: bool, last: bool, cx: &Ctx) -> Div {
    let elbow = div()
        .absolute()
        .left_0()
        .top(style::r(if first { -5. } else { 0. }))
        .h(style::r(if first { 18. } else { 13. }))
        .w(style::r(7.))
        .border_l_1()
        .border_b_1()
        .border_color(style::border())
        .rounded_bl(style::radius::R5);
    let rail = (!last).then(|| {
        div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .border_l_1()
            .border_color(style::border())
    });
    div()
        .relative()
        .pl(style::r(8.))
        .when(!last, |d| d.pb(px(2.)))
        .children(rail)
        .child(elbow)
        .child(compact_row(w, cx))
}

/// The colour of a worker's branch after its common part: `attention`'s
/// when it needs the user, bright when it is a tail its siblings share a
/// part before, else an agent title's.
fn branch_color(tail: bool, attention: Option<Rgba>, selected: bool) -> Rgba {
    match attention {
        Some(color) => color,
        None if tail => style::strong(),
        None if selected => style::text(),
        None => style::muted(),
    }
}

/// A worker's row: its number and status, its branch with the tail that
/// tells it from its siblings bright, its diff and its time. Its title
/// shows in its hover card. Hovered, a session line's buttons cover its
/// diff and time, or stand before what a merge, a setup or a question says
/// there.
fn compact_row(w: &Worker, cx: &Ctx) -> AnyElement {
    let l = &w.line;
    let LineKind::Agent(a) = &l.kind else {
        return line(l, cx);
    };
    let row = a.row;
    let selected = cx.props.selected.is_some_and(|s| l.shows(s));
    let (glyph, color) = agent_glyph(row);
    let needs = row.is_some_and(|r| r.needs_attention() && r.needs_you);
    // The common part gives way first, then the tail.
    let give_way = |mut d: Div| {
        d.style().flex_shrink = Some(1000.);
        d
    };
    let label = &w.group.label;
    let (common, tail) = label.split_at(w.tail.min(label.len()));
    let tail_color = branch_color(w.tail > 0, needs.then_some(color), selected);
    let branch = div()
        .debug_selector(|| format!("worker-branch-{}", a.id))
        .relative()
        .flex_1()
        .min_w_0()
        .flex()
        .ty(style::ty::CAPTION.mono())
        .child(give_way(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(style::text2())
                .child(SharedString::from(common.to_owned())),
        ))
        .child(
            div()
                .flex_initial()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(tail_color)
                .child(SharedString::from(tail.to_owned())),
        );
    // What the agent asks of the user goes before how its merge ended.
    let op = (cx.props.ops.get(&w.worktree))
        .filter(|op| !needs || (op.merge.as_ref()).is_none_or(|m| m.row.active()));
    let merge = op.and_then(|op| op.merge.as_ref());
    // Its glyph moves only while the merge does.
    let lead = (merge.filter(|_| !needs))
        .and_then(|m| m.glyph(style::icon::I14))
        .unwrap_or_else(|| status_icon(glyph, style::icon::I14, color));
    // Their tooltips, not the row's hover card, which tells of a merge.
    let diff = match op {
        Some(op) if merge.is_some() => Some(op_tag(op, &w.worktree, cx)),
        Some(op) => Some(peek::quiets(op_tag(op, &w.worktree, cx), cx.props.peek)),
        None => stats::view(w.group, &w.worktree, ROW_CHROME, None, cx)
            .map(|d| peek::quiets(d, cx.props.peek)),
    };
    // The branch takes the title's place, so spell out an open question.
    let asks = glyph == Icon::StatusAsk && needs && diff.is_none();
    let time = row.filter(|_| diff.is_none()).and_then(|r| {
        let id = SharedString::from(format!("time-{}", a.id));
        if asks {
            let label = match r.status {
                SessionStatus::Working {} => "Question",
                _ => "Waiting",
            };
            Some(time_label(label.into(), color).id(id))
        } else {
            clock::slot(r, cx.now_ms).map(|slot| time_slot(id, slot))
        }
    });
    let group = SharedString::from(format!("ag-{}", a.id));
    let highlighted = selected || cx.props.chosen.contains(&a.id);
    let actions = session_actions(a, &group, highlighted, cx);
    let end = (diff.is_some() || time.is_some())
        .then(|| div().flex_none().children(diff).children(time))
        .map(|d| d.debug_selector(|| format!("worker-end-{}", a.id)));
    // What the end says of a merge, a setup or a question stays in view and
    // in reach: the strip stands before it, over the branch's end.
    let (before, over, end) = match op.is_some() || asks {
        true => (actions, None, end),
        false => (None, actions, end.map(|d| covered(d, a, &group, cx))),
    };
    let selection = l.selection();
    let on_event = cx.on_event.clone();
    let frame = line_frame(SharedString::from(format!("agent-{}", a.id)), highlighted)
        .pl(style::r(3.))
        .on_click(move |event: &ClickEvent, window, cx| {
            on_event(clicked(selection, event, cx), window, cx)
        });
    let frame = match row {
        Some(_) => on_right_click(frame, a.id, cx),
        None => frame,
    };
    let merge = (cx.props.ops.get(&w.worktree)).and_then(|op| op.merge.as_ref());
    peek::hook_worker(frame, a, selected, cx.props, self::detail, cx.now_ms, merge)
        .group(group.clone())
        .child(Hover::probe(group))
        .child(
            l1().gap(style::r(7.))
                .child(shortcut(l.shortcut, selected))
                .child(tic(lead))
                .child(tic(
                    icon(Icon::Branch, style::icon::I13).text_color(style::muted())
                ))
                .child(branch.children(before))
                .children(end)
                .children(over),
        )
        // Its glyph sits a gap narrower than an agent line's.
        .children(row.and_then(|r| subagent_rows(r, GUIDE - 1., cx)))
        .children(reveal_mark(|s| l.shows(s), cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_shared_tail_is_bright() {
        let red = style::ask();
        assert_eq!(branch_color(true, None, false), style::strong());
        assert_eq!(branch_color(true, None, true), style::strong());
        // A branch told apart whole reads as an agent title does.
        assert_eq!(branch_color(false, None, false), style::muted());
        assert_eq!(branch_color(false, None, true), style::text());
        // What needs the user keeps its colour either way.
        assert_eq!(branch_color(true, Some(red), false), red);
        assert_eq!(branch_color(false, Some(red), true), red);
    }
}
