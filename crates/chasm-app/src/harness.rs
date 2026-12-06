//! How the app shows and picks harnesses: their marks, names, which one a
//! new session starts with, and why one can't run.

use chasm_model::Harness;
use chasm_protocol::{Availability, HarnessRow, ProjectId};
use gpui::{AnyElement, IntoElement, ParentElement, Rgba, Styled, img, px};

use crate::icons::{Icon, icon};
use crate::sidebar::model::SidebarModel;
use crate::style;

/// The harnesses a new session can run, in the order the chooser shows
/// them.
pub const CHOICES: [Harness; 3] = [Harness::Claude, Harness::Pi, Harness::Agy];

/// The name a transcript or a session's fallback title uses.
pub fn short_name(harness: Harness) -> &'static str {
    match harness {
        Harness::Claude => "Claude",
        other => other.display_name(),
    }
}

/// The harness's mark in a `slot` px square. Claude's and Antigravity's
/// keep their colours, at `opacity`; the others are drawn in `tone`.
/// Each sits a little inside the slot, as its own shape needs.
pub fn mark(harness: Harness, slot: f32, tone: Rgba, opacity: f32) -> AnyElement {
    let inner = || {
        gpui::div()
            .flex_none()
            .size(px(slot))
            .flex()
            .items_center()
            .justify_center()
    };
    match harness {
        Harness::Claude => icon(Icon::Claude, slot)
            .text_color(style::alpha(style::claude(), opacity))
            .into_any_element(),
        Harness::Agy => inner()
            .child(
                img(Icon::Agy.path())
                    .size(px(slot * 13. / 14.))
                    .opacity(opacity),
            )
            .into_any_element(),
        Harness::Pi | Harness::Codex => inner()
            .child(icon(Icon::Pi, slot * 12. / 14.).text_color(tone))
            .into_any_element(),
    }
}

/// Whether chasmd can start `harness`'s agents, as `rows` from its
/// `DaemonRow` say. Claude's can run until chasmd says otherwise.
pub fn availability(rows: &[HarnessRow], harness: Harness) -> Availability {
    rows.iter().find(|h| h.harness == harness).map_or(
        if harness == Harness::Claude {
            Availability::Ready {}
        } else {
            Availability::NotBuilt {}
        },
        |h| h.availability.clone(),
    )
}

/// What a new session in `project` runs: the harness its last new session
/// ran, or Claude Code when it has none or that can't run now. The second
/// is the harness it falls back from.
pub fn default_for(
    model: &SidebarModel,
    project: Option<&ProjectId>,
) -> (Harness, Option<Harness>) {
    let last = project
        .and_then(|id| model.projects.iter().find(|p| p.id == *id))
        .and_then(|p| p.last_harness);
    match last {
        Some(h) if availability(&model.harnesses, h).ready() => (h, None),
        Some(h) if h != Harness::Claude => (Harness::Claude, Some(h)),
        _ => (Harness::Claude, None),
    }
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
        Availability::NotBuilt {} => (
            format!("Chasm can't run {} agents yet", harness.display_name()),
            String::new(),
        ),
        Availability::Missing {} => (format!("{name} isn't installed"), install.to_owned()),
        Availability::TooOld { version, minimum } => (
            format!("{name} {version} is older than {minimum}, the oldest version Chasm runs"),
            format!("Update {name}"),
        ),
    })
}
