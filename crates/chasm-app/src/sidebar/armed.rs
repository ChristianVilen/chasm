//! The clock on the line of a session with something armed that can wake
//! its agent without the user, and the words of its tooltip.

use chasm_protocol::{Armed, lower_first};
use gpui::{Div, SharedString, Stateful, prelude::*};

use super::focus::AgentLine;
use crate::chat::heartbeats::clock;
use crate::icons::{Icon, icon};
use crate::style;

/// The design px the [`mark`] takes on a line, without the gap before it.
pub(super) const MARK: f32 = 11.;

/// The clock on `a`'s line, small and grey to read apart from the status
/// glyph. `None` with nothing armed.
pub(super) fn mark(a: &AgentLine) -> Option<Stateful<Div>> {
    let armed = a.row?.armed.clone()?;
    let mark = super::lines::marker(
        SharedString::from(format!("armed-{}", a.id)),
        icon(Icon::Clock, style::icon::I11).text_color(style::muted()),
        move || words(&armed, chasm_core::clock::now_ms()).into(),
    );
    Some(mark.debug_selector(|| format!("armed-{}", a.id)))
}

/// What is armed, a line each: "Wakes at 14:30", "Heartbeat every 30
/// minutes", "Watching CI", "2 watches running".
pub(super) fn words(armed: &Armed, now_ms: i64) -> String {
    let mut lines = Vec::new();
    if let (1.., Some(at)) = (armed.wake_ups, armed.wake_at_ms) {
        let time = clock(at, now_ms);
        // One with its date reads "Wakes Dec 27 00:21".
        let on = if time.contains(' ') { "" } else { "at " };
        lines.push(match armed.wake_ups {
            _ if at <= now_ms => "Wake-up due".to_owned(),
            1 => format!("Wakes {on}{time}"),
            n => format!("{n} wake-ups, first {on}{time}"),
        });
    }
    match (
        armed.heartbeats,
        armed.repeat.as_ref().and_then(|r| r.repeat()),
    ) {
        (0, _) => {}
        (1, Some(repeat)) => lines.push(format!("Heartbeat {}", lower_first(&repeat.words()))),
        (1, None) => lines.push("1 heartbeat".to_owned()),
        (n, _) => lines.push(format!("{n} heartbeats")),
    }
    if armed.ci {
        lines.push("Watching CI".to_owned());
    }
    match armed.watches {
        0 => {}
        1 => lines.push("1 watch running".to_owned()),
        n => lines.push(format!("{n} watches running")),
    }
    lines.join("\n")
}
