//! How the app shows and picks harnesses: their marks, names, which one a
//! new session starts with, and why one can't run.

use chasm_model::Harness;
use chasm_protocol::{Availability, HarnessRow, ProjectId};
use gpui::{AnyElement, IntoElement, ParentElement, Rgba, Styled, StyledImage as _, img};

use crate::icons::{Icon, icon};
use crate::sidebar::model::SidebarModel;
use crate::style;

/// The harnesses a new session can run, in the order the chooser shows
/// them.
pub const CHOICES: [Harness; 4] = [Harness::Claude, Harness::Pi, Harness::Agy, Harness::Codex];

/// The name a transcript or a session's fallback title uses.
pub fn short_name(harness: Harness) -> &'static str {
    match harness {
        Harness::Claude => "Claude",
        other => other.display_name(),
    }
}

/// The harness's mark in a `slot` square. Claude's and Antigravity's
/// keep their colours, at `opacity`; the others are drawn in `tone`.
/// Each sits a little inside the slot, as its own shape needs.
pub fn mark(harness: Harness, slot: gpui::Rems, tone: Rgba, opacity: f32) -> AnyElement {
    draw_mark(harness, slot, tone, opacity, false)
}

/// The harness's mark in `tone` alone, at `opacity`: Claude's drawn in it,
/// Antigravity's in greys.
pub fn plain_mark(harness: Harness, slot: gpui::Rems, tone: Rgba, opacity: f32) -> AnyElement {
    draw_mark(harness, slot, style::alpha(tone, opacity), opacity, true)
}

fn draw_mark(
    harness: Harness,
    slot: gpui::Rems,
    tone: Rgba,
    opacity: f32,
    plain: bool,
) -> AnyElement {
    let inner = || {
        gpui::div()
            .flex_none()
            .size(slot)
            .flex()
            .items_center()
            .justify_center()
    };
    match harness {
        Harness::Claude if plain => icon(Icon::Claude, slot).text_color(tone).into_any_element(),
        Harness::Claude => icon(Icon::Claude, slot)
            .text_color(style::alpha(style::claude(), opacity))
            .into_any_element(),
        Harness::Agy => inner()
            .child(
                img(Icon::Agy.path())
                    .size(slot * (13. / 14.))
                    .grayscale(plain)
                    .opacity(opacity),
            )
            .into_any_element(),
        Harness::Pi => inner()
            .child(icon(Icon::Pi, slot * 12. / 14.).text_color(tone))
            .into_any_element(),
        Harness::Codex => inner()
            .child(icon(Icon::Codex, slot * 13. / 14.).text_color(tone))
            .into_any_element(),
    }
}

/// Whether chasmd can start `harness`'s agents, as `rows` from its
/// `DaemonRow` say. Claude's can run until chasmd says otherwise; no other
/// can before it says.
pub fn availability(rows: &[HarnessRow], harness: Harness) -> Availability {
    rows.iter().find(|h| h.harness == harness).map_or(
        if harness == Harness::Claude {
            Availability::Ready {}
        } else {
            Availability::Missing {}
        },
        |h| h.availability.clone(),
    )
}

/// The harnesses a new session falls back through, in order, when its
/// project's last one can't run.
pub const FALLBACKS: [Harness; 4] = [Harness::Claude, Harness::Codex, Harness::Pi, Harness::Agy];

/// What a new session runs, as `rows` say what its profile can start:
/// `last`, its project's last harness, if that can run, else the first of
/// [`FALLBACKS`] that can, else Claude Code, which its blank chat then
/// says how to set up. The second is `last` when it falls back from it.
pub fn pick(rows: &[HarnessRow], last: Option<Harness>) -> (Harness, Option<Harness>) {
    let ready = |h: Harness| availability(rows, h).ready();
    if let Some(last) = last.filter(|h| ready(*h)) {
        return (last, None);
    }
    let first = (FALLBACKS.into_iter())
        .find(|h| ready(*h))
        .unwrap_or(Harness::Claude);
    (first, last.filter(|h| *h != first))
}

/// What a new session in `project` runs, by [`pick`], with what its
/// profile can start: the project's, or with none chosen yet the one
/// `model` shows.
pub fn default_for(model: &SidebarModel, project: Option<&ProjectId>) -> Harness {
    let group = project.and_then(|id| model.projects.iter().find(|p| p.id == *id));
    let rows = (group.and_then(|p| p.profile.as_deref()))
        .and_then(|id| model.profile(id))
        .map_or(&model.harnesses, |p| &p.harnesses);
    pick(rows, group.and_then(|p| p.last_harness)).0
}

/// How to install `harness`'s command, then sign in to it.
pub fn setup_steps(harness: Harness) -> [&'static str; 2] {
    match harness {
        Harness::Claude => [
            "curl -fsSL https://claude.ai/install.sh | bash",
            "claude auth login",
        ],
        Harness::Codex => [
            "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
            "codex login",
        ],
        Harness::Pi => [
            "npm install -g --ignore-scripts @earendil-works/pi-coding-agent",
            "pi, then /login",
        ],
        Harness::Agy => [
            "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            "agy, then sign in with Google",
        ],
    }
}

/// The harness ⇧⇥ moves to from `current`: the next of [`CHOICES`], in
/// order and wrapping round, that `ready` says can run, or the first that
/// can when `current` isn't a choice; `None` when no other can.
pub fn next_choice(current: Harness, ready: impl Fn(Harness) -> bool) -> Option<Harness> {
    let Some(at) = CHOICES.iter().position(|h| *h == current) else {
        return CHOICES.into_iter().find(|h| ready(*h));
    };
    (1..CHOICES.len())
        .map(|d| CHOICES[(at + d) % CHOICES.len()])
        .find(|h| ready(*h))
}

/// Why `harness` can't run, and what fixes it; `None` if it can.
pub fn unavailable(harness: Harness, availability: &Availability) -> Option<(String, String)> {
    let name = harness.as_str();
    let install = match harness {
        Harness::Agy => "Install the Antigravity CLI",
        _ => "Install it",
    };
    Some(match availability {
        Availability::Ready {} => return None,
        Availability::Missing {} => (format!("{name} isn't installed"), install.to_owned()),
        Availability::Unavailable { reason } => (reason.clone(), String::new()),
        Availability::TooOld { version, minimum } => (
            format!("{name} {version} is older than {minimum}, the oldest version Chasm runs"),
            format!("Update {name}"),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_session_starts_its_project_s_last_harness_or_the_first_that_can_run() {
        let rows = |ready: &[Harness]| -> Vec<HarnessRow> {
            (Harness::ALL.into_iter())
                .map(|harness| HarnessRow {
                    harness,
                    availability: match ready.contains(&harness) {
                        true => Availability::Ready {},
                        false => Availability::Missing {},
                    },
                })
                .collect()
        };
        let all = rows(&Harness::ALL);
        assert_eq!(pick(&all, Some(Harness::Pi)), (Harness::Pi, None));
        assert_eq!(pick(&all, None), (Harness::Claude, None));
        // Only Codex is installed: not Claude, which can't run.
        let codex = rows(&[Harness::Codex]);
        assert_eq!(pick(&codex, None), (Harness::Codex, None));
        assert_eq!(
            pick(&codex, Some(Harness::Pi)),
            (Harness::Codex, Some(Harness::Pi))
        );
        // Codex before Pi before Antigravity.
        let late = rows(&[Harness::Agy, Harness::Pi]);
        assert_eq!(pick(&late, None), (Harness::Pi, None));
        // Nothing can run: Claude, which says how to set one up.
        let none = rows(&[]);
        assert_eq!(pick(&none, None), (Harness::Claude, None));
        assert_eq!(
            pick(&none, Some(Harness::Codex)),
            (Harness::Claude, Some(Harness::Codex))
        );
        // Before chasmd reports, Claude's can run.
        assert_eq!(pick(&[], None), (Harness::Claude, None));
    }

    #[test]
    fn shift_tab_steps_through_the_harnesses_that_can_run() {
        let all = |_| true;
        assert_eq!(next_choice(Harness::Claude, all), Some(Harness::Pi));
        assert_eq!(next_choice(Harness::Pi, all), Some(Harness::Agy));
        assert_eq!(next_choice(Harness::Agy, all), Some(Harness::Codex));
        assert_eq!(next_choice(Harness::Codex, all), Some(Harness::Claude));
        // One that can't run is skipped.
        let no_agy = |h| h != Harness::Agy;
        assert_eq!(next_choice(Harness::Pi, no_agy), Some(Harness::Codex));
        let no_pi = |h| h != Harness::Pi;
        assert_eq!(next_choice(Harness::Claude, no_pi), Some(Harness::Agy));
        // Nothing else can run.
        let only_claude = |h| h == Harness::Claude;
        assert_eq!(next_choice(Harness::Claude, only_claude), None);
        assert_eq!(
            next_choice(Harness::Codex, only_claude),
            Some(Harness::Claude)
        );
    }
}
