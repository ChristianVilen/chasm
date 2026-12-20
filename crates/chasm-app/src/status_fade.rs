//! Easing an agent's status change in: its glyph crossfades into the next
//! over [`motion::GLYPH`], and the sidebar row of one that was working and
//! now is done, waits on the user or has failed takes a soft tint in that
//! status's colour, which decays over [`motion::TINT`]. So does the row of
//! one that moved to another worktree, for the eye to find it there.
//!
//! The shell notes a change when a model it already showed is replaced by
//! one that differs ([`note_changes`]); a row that is first drawn, or one
//! that comes back from a reconnect or a re-sort, has no change noted and
//! draws as it is. Drawing reads what was noted. Frames are asked for only
//! while a fade or tint is live, and with reduced motion nothing is noted.

use std::{cell::RefCell, collections::HashMap, time::Instant};

use chasm_model::SessionId;
use gpui::{AnimationExt as _, AnyElement, ElementId, Rems, Rgba, div, prelude::*};

use crate::hosts::HostId;
use crate::icons::{Icon, status_icon};
use crate::sidebar::{SidebarModel, agent_glyph_tone};
use crate::style::{self, GlyphTone, motion};

/// The share of the status colour a tint starts at.
const TINT_ALPHA: f32 = 0.2;

type Glyph = (Icon, GlyphTone);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Change {
    from: Glyph,
    to: Glyph,
    at: Instant,
    /// The tint, noted when a working agent reached a status worth a look
    /// or an agent moved to another worktree, and when.
    tint: Option<(GlyphTone, Instant)>,
}

thread_local! {
    static CHANGES: RefCell<HashMap<(HostId, SessionId), Change>> = RefCell::new(HashMap::new());
}

/// Whether going from `from` to `to` is a working agent arriving somewhere
/// that is worth a look.
fn tints(from: Glyph, to: Glyph) -> bool {
    from.0 == Icon::StatusRunning
        && from.1 == GlyphTone::Run
        && matches!(
            to.1,
            GlyphTone::Done | GlyphTone::Wait | GlyphTone::Ask | GlyphTone::Fail
        )
}

fn record(host: &HostId, id: SessionId, from: Glyph, to: Glyph, moved: bool, now: Instant) {
    let key = (host.clone(), id);
    CHANGES.with_borrow_mut(|changes| {
        changes.retain(|_, c| now.saturating_duration_since(c.at) < motion::TINT);
        let kept = changes
            .get(&key)
            .and_then(|c| c.tint)
            .filter(|(_, at)| now.saturating_duration_since(*at) < motion::TINT);
        let tint = (moved || tints(from, to)).then_some((to.1, now)).or(kept);
        changes.insert(
            key,
            Change {
                from,
                to,
                at: now,
                tint,
            },
        );
    });
}

/// Notes the agents of `host` whose glyph or worktree differs between
/// `old`, which the app showed, and `new`.
pub(crate) fn note_changes_for(host: &HostId, old: &SidebarModel, new: &SidebarModel) {
    let now = Instant::now();
    for row in new.agents() {
        let Some(was) = old.agent(row.id) else {
            continue;
        };
        let (from, to) = (agent_glyph_tone(Some(was)), agent_glyph_tone(Some(row)));
        let moved = was.worktree.is_some() && was.worktree != row.worktree;
        if from != to || moved {
            record(host, row.id, from, to, moved, now);
        }
    }
}

#[cfg(test)]
pub(crate) fn note_changes(old: &SidebarModel, new: &SidebarModel) {
    note_changes_for(&HostId::Local, old, new);
}

/// Forgets every noted change.
#[cfg(test)]
fn clear() {
    CHANGES.with_borrow_mut(HashMap::clear);
}

fn eased(since: Instant, now: Instant, span: std::time::Duration) -> f32 {
    let t = (now.saturating_duration_since(since).as_secs_f32() / span.as_secs_f32()).clamp(0., 1.);
    1. - (1. - t) * (1. - t)
}

/// The glyph `id` shows, crossing over from the one before it while that
/// change is recent.
pub(crate) fn status_glyph(
    id: SessionId,
    scope: &str,
    glyph: Icon,
    size: Rems,
    color: Rgba,
) -> AnyElement {
    status_glyph_for(&HostId::Local, id, scope, glyph, size, color)
}

pub(crate) fn status_glyph_for(
    host: &HostId,
    id: SessionId,
    scope: &str,
    glyph: Icon,
    size: Rems,
    color: Rgba,
) -> AnyElement {
    let now = Instant::now();
    let live = CHANGES.with_borrow(|c| {
        c.get(&(host.clone(), id))
            .copied()
            .filter(|c| c.to.0 == glyph && c.from != c.to)
            .filter(|c| now.saturating_duration_since(c.at) < motion::GLYPH)
    });
    let Some(change) = live else {
        return status_icon(glyph, size, color);
    };
    let t = eased(change.at, now, motion::GLYPH);
    // Spinners are drawn by a spinner layer, so they fade only through an
    // ink frame, not a div's opacity.
    let layer = |glyph: AnyElement, opacity: f32| {
        div().absolute().inset_0().child(crate::icons::ink_frame(
            opacity,
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(glyph),
        ))
    };
    let (from_icon, from_tone) = change.from;
    let slot = div().flex_none().relative().size(size);
    let key = format!("status-glyph-{scope}-{id}-{:?}", change.at);
    // The animation only asks for frames: each draws the fade as far along
    // as the clock is.
    slot.child(layer(
        status_icon(from_icon, size, from_tone.color()),
        1. - t,
    ))
    .child(layer(status_icon(glyph, size, color), t))
    .with_animation(
        ElementId::Name(key.into()),
        gpui::Animation::new(motion::GLYPH),
        |el, _| el,
    )
    .into_any_element()
}

/// The colour a tint of `id`'s row is, and how much of it shows now, while
/// one is live.
pub(crate) fn tint_for(host: &HostId, id: SessionId) -> Option<(Rgba, f32, Instant)> {
    let now = Instant::now();
    CHANGES.with_borrow(|c| {
        let (tone, at) = c.get(&(host.clone(), id))?.tint?;
        (now.saturating_duration_since(at) < motion::TINT).then(|| {
            let left = 1. - eased(at, now, motion::TINT);
            (tone.color(), TINT_ALPHA * left, at)
        })
    })
}

#[cfg(test)]
pub(crate) fn tint(id: SessionId) -> Option<(Rgba, f32, Instant)> {
    tint_for(&HostId::Local, id)
}

/// A layer for a row's frame that tints it, if `id`'s row has a live tint,
/// asking for frames until it has decayed. Place it first among the
/// frame's children.
pub(crate) fn tint_layer(id: SessionId) -> Option<AnyElement> {
    tint_layer_for(&HostId::Local, id)
}

pub(crate) fn tint_layer_for(host: &HostId, id: SessionId) -> Option<AnyElement> {
    let (color, alpha, at) = tint_for(host, id)?;
    let layer = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .rounded(style::radius::R6)
        .bg(Rgba { a: alpha, ..color });
    Some(
        layer
            .with_animation(
                ElementId::Name(format!("status-tint-{id}-{at:?}").into()),
                gpui::Animation::new(motion::TINT),
                |el, _| el,
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> Glyph {
        (Icon::StatusRunning, GlyphTone::Run)
    }
    fn done() -> Glyph {
        (Icon::StatusDone, GlyphTone::Done)
    }

    #[test]
    fn only_a_working_agent_arriving_somewhere_tints() {
        assert!(tints(run(), done()));
        assert!(tints(run(), (Icon::StatusApproval, GlyphTone::Wait)));
        assert!(tints(run(), (Icon::StatusAsk, GlyphTone::Ask)));
        assert!(tints(run(), (Icon::StatusFailed, GlyphTone::Fail)));
        assert!(!tints(done(), run()));
        assert!(!tints(done(), (Icon::StatusIdle, GlyphTone::Muted)));
        assert!(!tints(run(), (Icon::StatusIdle, GlyphTone::Muted)));
        assert!(!tints(run(), (Icon::StatusRunning, GlyphTone::Soft)));
    }

    #[test]
    fn a_tint_decays_to_nothing_and_a_later_change_keeps_a_live_one() {
        clear();
        let id = crate::sidebar::model::tests::id(1);
        let now = Instant::now();
        record(&HostId::Local, id, run(), done(), false, now);
        let tinted = CHANGES.with_borrow(|c| c[&(HostId::Local, id)].tint);
        assert_eq!(tinted, Some((GlyphTone::Done, now)));
        // The glyph changes again while the tint is live: it stays.
        record(
            &HostId::Local,
            id,
            done(),
            (Icon::StatusIdle, GlyphTone::Muted),
            false,
            now,
        );
        assert_eq!(
            CHANGES.with_borrow(|c| c[&(HostId::Local, id)].tint),
            tinted
        );
        clear();
        assert!(tint(id).is_none());
    }

    #[test]
    fn a_model_that_replaces_another_notes_only_what_changed() {
        use crate::sidebar::model::tests::{id, project, session, worktree};
        use chasm_protocol::SessionStatus::{Idle, Working};
        clear();
        let model = |a, b| {
            SidebarModel::build_placed(&[
                session(1, "/a", Some("p"), a),
                session(2, "/a", Some("p"), b),
            ])
        };
        let before = model(Working {}, Working {});
        // Agent 1 finishes, agent 2 stays; agent 3 is new.
        let mut rows = vec![
            session(2, "/a", Some("p"), Working {}),
            session(1, "/a", Some("p"), Idle {}),
            session(3, "/a", Some("p"), Idle {}),
        ];
        // Listed in another order, as a re-sort would.
        rows.reverse();
        let after = SidebarModel::build_placed(&rows);
        note_changes(&before, &after);
        assert!(CHANGES.with_borrow(|c| c.contains_key(&(HostId::Local, id(1)))));
        assert!(!CHANGES.with_borrow(|c| c.contains_key(&(HostId::Local, id(2)))));
        assert!(!CHANGES.with_borrow(|c| c.contains_key(&(HostId::Local, id(3)))));
        // One that moved to another worktree is noted as it is.
        let at = |path: &str| {
            let mut row = session(2, path, Some("p"), Working {});
            if let chasm_protocol::Row::Session(s) = &mut row {
                s.worktree = Some(chasm_protocol::WorktreeRef {
                    project: chasm_protocol::ProjectId("p".into()),
                    path: path.into(),
                });
            }
            SidebarModel::build_placed(&[
                project("p", "p", "/a"),
                worktree("p", "/a", Some("main"), true),
                worktree("p", "/b", Some("b"), false),
                row,
                session(1, "/a", Some("p"), Idle {}),
            ])
        };
        clear();
        note_changes(&at("/a"), &at("/b"));
        assert!(
            CHANGES.with_borrow(|c| c[&(HostId::Local, id(2))].tint.is_some()
                && !c.contains_key(&(HostId::Local, id(1))))
        );
        // The same model again changes nothing.
        clear();
        note_changes(&after, &after);
        assert!(CHANGES.with_borrow(HashMap::is_empty));
    }
}
