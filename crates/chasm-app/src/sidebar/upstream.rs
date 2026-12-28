//! How far the main checkout's branch is behind its remote branch: a count
//! on its line, which a click brings up to date, and a line of its card.
//! The count comes after everything else on the line, so that nothing there
//! moves as it comes, changes or goes.

use chasm_protocol::UpstreamRow;

use super::model::WorktreeGroup;
use super::*;
use crate::fmt::plural;

/// The remote branch `group`'s branch is behind, and by how many commits,
/// as far as chasmd knows now.
pub(crate) fn behind(group: &WorktreeGroup) -> Option<(&UpstreamRow, u64)> {
    let upstream = group.upstream.as_ref()?;
    let behind = upstream.behind.filter(|n| *n > 0)?;
    Some((upstream, behind))
}

/// What the count's tooltip says: what a click does.
fn tooltip(label: &str, upstream: &UpstreamRow, behind: u64) -> String {
    let name = &upstream.name;
    match upstream.ahead {
        0 => {
            let commits = plural(behind as usize, "commit", "commits");
            format!("Update {label}: {commits} behind {name}")
        }
        own => format!("Update {label} from {name}: {}", on_top(behind, own)),
    }
}

/// How an update brings `behind` commits to a branch with `own` of its own.
pub(crate) fn on_top(behind: u64, own: u64) -> String {
    format!("{behind} behind, {own} of your own: puts yours on top")
}

/// What an update from `upstream` would do now, as short as a menu has room
/// for beside its name; none if nothing is known to come.
pub(crate) fn update_detail(upstream: &UpstreamRow) -> Option<String> {
    let behind = upstream.behind.filter(|n| *n > 0)?;
    Some(match upstream.ahead {
        0 => format!("{behind} behind"),
        own => format!("{behind} behind, your {own} on top"),
    })
}

/// The line `group`'s card has about its remote branch.
pub(crate) fn summary(group: &WorktreeGroup, now_ms: i64) -> Option<String> {
    let upstream = group.upstream.as_ref()?;
    let name = &upstream.name;
    if upstream.failed {
        let last = match upstream.checked_ms {
            Some(at) if now_ms - at < 60_000 => ", last checked just now".to_owned(),
            Some(at) => format!(", last checked {} ago", ago(at, now_ms)),
            None => String::new(),
        };
        return Some(format!("Couldn't check {name}{last}"));
    }
    let behind = upstream.behind?;
    Some(match (behind, upstream.ahead) {
        (0, 0) => format!("Up to date with {name}"),
        (0, ahead) => format!(
            "{} ahead of {name}",
            plural(ahead as usize, "commit", "commits")
        ),
        (behind, 0) => format!(
            "{} behind {name}",
            plural(behind as usize, "commit", "commits")
        ),
        (behind, ahead) => format!("{ahead} ahead of {name}, {behind} behind"),
    })
}

/// A character's width in the count, its arrow with the gap after it, and
/// the gap before, in design px.
const CHAR: f32 = 6.2;
const LEAD: f32 = 15.;
const GAP: f32 = 7.;

/// The count as `room` px have it: `3 behind`, else `3`.
fn text(behind: u64, room: f32) -> String {
    let full = format!("{behind} behind");
    match width_of(&full) <= room {
        true => full,
        false => behind.to_string(),
    }
}

fn width_of(text: &str) -> f32 {
    text.chars().count() as f32 * CHAR + LEAD
}

/// `group`'s count with the room of a line that leaves `room` px beside its
/// name, and the room it takes. It has a tooltip, so the line's card is to
/// give way to it.
pub(super) fn tag(
    group: &WorktreeGroup,
    worktree: &WorktreeRef,
    room: f32,
    cx: &Ctx,
) -> Option<(Div, f32)> {
    let (upstream, behind) = behind(group)?;
    let text = text(behind, room);
    let takes = width_of(&text) + GAP;
    let tip = SharedString::from(tooltip(&group.label, upstream, behind));
    let id = format!("behind-{}", group.path);
    let on_event = cx.on_event.clone();
    let update = worktree.clone();
    let tag = div()
        .id(SharedString::from(id.clone()))
        .debug_selector({
            let id = id.clone();
            move || id.clone()
        })
        .group(SharedString::from(id.clone()))
        .relative()
        .flex()
        .items_center()
        .gap(style::r(3.))
        .whitespace_nowrap()
        .cursor_pointer()
        .text_color(style::muted())
        .hover(|s| s.text_color(style::text()))
        .child(
            icon(Icon::ArrowDown, style::icon::I12)
                .text_color(style::muted())
                .group_hover(SharedString::from(id), |s| s.text_color(style::text())),
        )
        .child(
            div()
                .child(SharedString::from(text))
                .beside(style::ty::CAPTION, style::ty::CAPTION.mono()),
        )
        .children(crate::dev_control::maybe_target(|| {
            format!("behind-{behind}-{}", crate::paths::basename(&group.path))
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_event(SidebarEvent::UpdateMain(update.clone()), window, cx)
        })
        .tooltip_beside(move |_, cx| crate::tooltip::text(tip.clone(), cx));
    Some((div().flex_none().child(tag), takes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upstream(behind: Option<u64>, ahead: u64) -> UpstreamRow {
        UpstreamRow {
            name: "origin/main".into(),
            behind,
            ahead,
            failed: false,
            checked_ms: None,
        }
    }

    #[test]
    fn the_tip_and_the_menu_say_what_an_update_does() {
        let tip = |ahead| tooltip("main", &upstream(Some(2), ahead), 2);
        assert_eq!(tip(0), "Update main: 2 commits behind origin/main");
        assert_eq!(
            tip(4),
            "Update main from origin/main: 2 behind, 4 of your own: puts yours on top"
        );
        let detail = |behind, ahead| update_detail(&upstream(behind, ahead));
        assert_eq!(detail(Some(2), 0).as_deref(), Some("2 behind"));
        let own = detail(Some(2), 4);
        assert_eq!(own.as_deref(), Some("2 behind, your 4 on top"));
        assert_eq!((detail(Some(0), 4), detail(None, 4)), (None, None));
    }

    #[test]
    fn the_card_tells_of_a_failed_check_and_never_an_old_count() {
        let said = |up: UpstreamRow| {
            let mut group = crate::sidebar::stats::tests::group("main", None, None, 0);
            group.upstream = Some(up);
            assert_eq!(
                behind(&group).is_some(),
                group.upstream.as_ref().unwrap().behind > Some(0)
            );
            summary(&group, 7_200_000)
        };
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(said(upstream(None, 0)), None);
        assert_eq!(
            said(upstream(Some(0), 0)),
            some("Up to date with origin/main")
        );
        assert_eq!(
            said(upstream(Some(0), 2)),
            some("2 commits ahead of origin/main")
        );
        assert_eq!(
            said(upstream(Some(3), 0)),
            some("3 commits behind origin/main")
        );
        assert_eq!(
            said(upstream(Some(3), 1)),
            some("1 ahead of origin/main, 3 behind")
        );
        let failed = |checked_ms| UpstreamRow {
            failed: true,
            checked_ms,
            ..upstream(None, 0)
        };
        assert_eq!(said(failed(None)), some("Couldn't check origin/main"));
        assert_eq!(
            said(failed(Some(0))),
            some("Couldn't check origin/main, last checked 2h ago")
        );
    }
}
