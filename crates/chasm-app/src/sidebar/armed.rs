//! The clock on the line of a session with something armed that can wake
//! its agent without the user, and the words of its tooltip.

use chasm_protocol::{Armed, lower_first};
use gpui::{Div, SharedString, Stateful, prelude::*};

use super::focus::AgentLine;
use crate::chat::wakeups::at;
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

/// What is armed, a line each: "Wakes at 14:30", "Wake-up every 30 minutes,
/// next at 14:30", "3 wake-ups, next at 14:30", "Watching CI", "2 watches
/// running".
pub(super) fn words(armed: &Armed, now_ms: i64) -> String {
    let mut lines = Vec::new();
    let set = armed.wake_ups + armed.repeating;
    // An older chasmd says only when one that wakes once is due.
    let next = (armed.next_ms).or(armed.wake_at_ms.filter(|_| armed.repeating == 0));
    let then = match next {
        Some(ms) if ms <= now_ms => ", one due".to_owned(),
        Some(ms) => format!(", next {}", at(ms, now_ms)),
        None => String::new(),
    };
    let repeat = armed.repeat.as_ref().and_then(|r| r.repeat());
    match (set, repeat, next) {
        (0, ..) => {}
        (1, _, Some(ms)) if ms <= now_ms => lines.push("Wake-up due".to_owned()),
        (1, Some(repeat), _) => {
            lines.push(format!("Wake-up {}{then}", lower_first(&repeat.words())))
        }
        (1, None, Some(ms)) => lines.push(format!("Wakes {}", at(ms, now_ms))),
        (1, None, None) => lines.push("1 wake-up".to_owned()),
        (n, ..) => lines.push(format!("{n} wake-ups{then}")),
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
