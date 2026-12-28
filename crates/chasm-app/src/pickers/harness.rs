//! The harness picker: the agents a session can start on a machine, and
//! the choices of the menu.

use chasm_model::Harness;
use chasm_protocol::HarnessRow;
use chasm_ui::menu::MenuItem;
use gpui::prelude::*;

use super::Menu;
use crate::harness::{availability, offered, pick, unavailable};
use crate::icons::Icon;
use crate::style;

pub(crate) const MENU: Menu = Menu {
    id: "agent-menu",
    filter: Some("Filter agents"),
    described: Some(96.),
    below: true,
};

/// What a machine offers for a new session in a project.
pub(crate) struct Offer<'a> {
    /// What its profile can start there.
    pub rows: &'a [HarnessRow],
    /// Its `agents.order`.
    pub order: Option<&'a [Harness]>,
    /// The harness the project's last new session ran.
    pub last: Option<Harness>,
    /// The project's name.
    pub project: Option<&'a str>,
}

impl Offer<'_> {
    /// The agents offered that can run, and `current` even if it can't.
    pub fn shown(&self, current: Harness) -> Vec<Harness> {
        offered(self.order)
            .iter()
            .copied()
            .filter(|h| *h == current || availability(self.rows, *h).ready())
            .collect()
    }

    /// The menu's rows, `current` ticked; `action` is what choosing one
    /// does.
    pub fn items<A>(&self, current: Harness, action: impl Fn(Harness) -> A) -> Vec<MenuItem<A>> {
        self.shown(current)
            .into_iter()
            .map(|h| {
                let runs = availability(self.rows, h);
                MenuItem::action(h.display_name(), action(h))
                    .checked(h == current)
                    .enabled(runs.ready())
                    .icon(glyph(h).path(), 14.)
                    .icon_color(match h {
                        Harness::Claude => style::claude(),
                        _ => style::text(),
                    })
                    .icon_image(h == Harness::Agy)
                    .when_some(
                        unavailable(h, &runs)
                            .map(|(reason, _)| reason)
                            .or_else(|| default_why(h, self)),
                        MenuItem::subtitle,
                    )
            })
            .collect()
    }
}

/// Why a new session in the project starts `harness`, if it does: the
/// project's last harness, or the first that can run when that can't.
fn default_why(harness: Harness, offer: &Offer) -> Option<String> {
    if pick(offer.rows, offer.last, offer.order).0 != harness {
        return None;
    }
    Some(match (offer.last, offer.project) {
        (Some(last), Some(project)) if last == harness => format!("last used in {project}"),
        (Some(last), None) if last == harness => "last used".to_owned(),
        _ => "the default".to_owned(),
    })
}

/// The glyph that stands for `harness` in a menu, drawn in one colour.
/// Antigravity's coloured mark is drawn as an image instead, which
/// `MenuItem::icon_image` asks for.
fn glyph(harness: Harness) -> Icon {
    match harness {
        Harness::Claude => Icon::Claude,
        Harness::Agy => Icon::Agy,
        Harness::OpenCode => Icon::OpenCode,
        Harness::Pi => Icon::Pi,
        Harness::Codex => Icon::Codex,
    }
}
