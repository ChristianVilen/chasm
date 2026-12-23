//! A turn's clock on an agent's line: what its time slot shows, the words
//! its hovers use, and when the slot next reads differently.
//!
//! The clock counts work: it pauses while the turn waits on the user's
//! answer, and the slot then says how long it has waited instead.

use chasm_protocol::{AttentionReason, SessionStatus, TurnClock};
use gpui::Rgba;

use super::model::AgentRow;
use super::{agent_glyph, ago};
use crate::fmt::duration;
use crate::style;

const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// A turn's work where room is short: `12s` in its first minute, then
/// `4m`, `1h 3m` and `1d 2h`, rounded down.
pub fn run_time(ms: i64) -> String {
    let secs = ms.max(0) / SECOND;
    let (m, h) = (secs / 60, secs / 3600);
    let (d, sub) = (h / 24, |n: i64, unit| {
        if n > 0 {
            format!(" {n}{unit}")
        } else {
            String::new()
        }
    });
    match () {
        _ if secs < 60 => format!("{secs}s"),
        _ if m < 60 => format!("{m}m"),
        _ if h < 24 => format!("{h}h{}", sub(m % 60, "m")),
        _ => format!("{d}d{}", sub(h % 24, "h")),
    }
}

/// Where an agent's turn is, as its line's time slot tells it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    /// The turn works and has worked `worked_ms`.
    Working { worked_ms: i64 },
    /// A request has waited on the user since `since_ms`; the turn had
    /// worked `worked_ms`, if one runs.
    Waiting {
        since_ms: i64,
        worked_ms: Option<i64>,
    },
    /// No turn works: the slot is how long ago `ms` was, and the last
    /// turn worked `worked_ms`, if known.
    Quiet { ms: i64, worked_ms: Option<i64> },
}

fn phase(row: &AgentRow, now_ms: i64) -> Option<Phase> {
    // A draft or a session setting up has no turn yet.
    if row.status == (SessionStatus::New {}) {
        return None;
    }
    let cause_ms = row
        .effective
        .as_ref()
        .filter(|_| row.needs_attention())
        .map(|c| c.cause_ms);
    let phase = match (&row.status, row.clock) {
        (SessionStatus::Working {}, Some(clock @ TurnClock::Working { .. })) => Phase::Working {
            worked_ms: clock.worked_ms(now_ms).unwrap_or(0),
        },
        (
            SessionStatus::Blocked {},
            Some(TurnClock::Waiting {
                since_ms,
                worked_ms,
            }),
        ) => Phase::Waiting {
            since_ms,
            worked_ms,
        },
        (SessionStatus::Blocked {}, _) => Phase::Waiting {
            since_ms: cause_ms.unwrap_or(row.last_activity_ms),
            worked_ms: None,
        },
        (_, clock) => Phase::Quiet {
            ms: cause_ms.unwrap_or(row.last_activity_ms),
            worked_ms: match clock {
                Some(TurnClock::Ended { worked_ms }) => Some(worked_ms),
                _ => None,
            },
        },
    };
    match phase {
        Phase::Waiting { since_ms: ms, .. } | Phase::Quiet { ms, .. } if ms <= 0 => None,
        phase => Some(phase),
    }
}

/// What an agent line's time slot shows, and its hover.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Slot {
    pub text: String,
    pub color: Rgba,
    pub tip: Option<String>,
}

/// The time slot of `row`'s line at `now_ms`. Working, it is the turn's
/// clock in the run colour. Waiting on the user, it is how long it has
/// waited, in the glyph's colour. Otherwise, how long ago it last did
/// anything, faint, with how long its last turn worked on hover.
pub(super) fn slot(row: &AgentRow, now_ms: i64) -> Option<Slot> {
    Some(match phase(row, now_ms)? {
        Phase::Working { worked_ms } => Slot {
            text: run_time(worked_ms),
            color: style::working_text(),
            tip: Some("How long this turn has worked".to_owned()),
        },
        Phase::Waiting {
            since_ms,
            worked_ms,
        } => {
            let what = match row.effective.as_ref().map(|c| &c.reason) {
                Some(
                    AttentionReason::Secret {}
                    | AttentionReason::Question {}
                    | AttentionReason::UnsupportedRequest { .. },
                ) => "Waiting for your answer",
                _ => "Waiting for approval",
            };
            let before = worked_ms.map_or_else(String::new, |ms| {
                format!(" · worked {} before that", duration(ms / SECOND))
            });
            Slot {
                text: ago(since_ms, now_ms),
                color: agent_glyph(Some(row)).1,
                tip: Some(format!("{what}{before}")),
            }
        }
        Phase::Quiet { ms, worked_ms } => Slot {
            text: ago(ms, now_ms),
            color: style::faint(),
            tip: worked_ms.map(|ms| format!("Its last turn worked for {}", duration(ms / SECOND))),
        },
    })
}

/// `row`'s times in words, for hovers with room for exact ones: `working
/// 4m 12s`, `waiting 3m · worked 2m 14s`. `None` while no turn runs.
pub fn words(row: &AgentRow, now_ms: i64) -> Option<String> {
    match phase(row, now_ms)? {
        Phase::Working { worked_ms } => Some(format!("working {}", duration(worked_ms / SECOND))),
        Phase::Waiting {
            since_ms,
            worked_ms,
        } => {
            let waited = match ago(since_ms, now_ms) {
                now if now == "now" => "waiting since just now".to_owned(),
                ago => format!("waiting {ago}"),
            };
            Some(match worked_ms {
                Some(ms) => format!("{waited} · worked {}", duration(ms / SECOND)),
                None => waited,
            })
        }
        Phase::Quiet { .. } => None,
    }
}

/// What `row`'s time slot tells, in words as coarse as the slot, so they
/// hold until it next changes: `last active 3h ago`, `working for 4m`.
pub(super) fn activity(row: &AgentRow, now_ms: i64) -> Option<String> {
    let since = |ms| match ago(ms, now_ms) {
        now if now == "now" => None,
        ago => Some(ago),
    };
    Some(match phase(row, now_ms)? {
        Phase::Working { worked_ms } => format!("working for {}", run_time(worked_ms)),
        Phase::Waiting { since_ms, .. } => since(since_ms).map_or_else(
            || "waiting for you since just now".to_owned(),
            |ago| format!("waiting for you for {ago}"),
        ),
        Phase::Quiet { ms, .. } => since(ms).map_or_else(
            || "last active just now".to_owned(),
            |ago| format!("last active {ago} ago"),
        ),
    })
}

/// When `row`'s time slot, or the time of a subagent at work under it,
/// next reads differently after `now_ms`. A duration keeps a second unit
/// (e.g. `1h 3m`) where an age shows only the largest one (`1h`).
pub fn next_change(row: &AgentRow, now_ms: i64) -> Option<i64> {
    let at = |elapsed: i64, step: i64| now_ms + step - elapsed % step;
    let running = |elapsed| match elapsed {
        t if t < MINUTE => at(t, SECOND),
        t if t < DAY => at(t, MINUTE),
        t => at(t, HOUR),
    };
    let lead = phase(row, now_ms).map(|phase| match phase {
        Phase::Working { worked_ms } => running(worked_ms),
        Phase::Waiting { since_ms: ms, .. } | Phase::Quiet { ms, .. } => {
            match (now_ms - ms).max(0) {
                t if t < HOUR => at(t, MINUTE),
                t if t < DAY => at(t, HOUR),
                t => at(t, DAY),
            }
        }
    });
    let subagents = (row.subagents.iter())
        .filter(|s| !s.needs_approval)
        .filter_map(|s| Some(running((now_ms - s.started_ms?).max(0))));
    lead.into_iter().chain(subagents).min()
}

#[cfg(test)]
mod tests {
    use chasm_protocol::{AttentionRank, EffectiveAttention};

    use super::*;
    use crate::sidebar::menu::tests::row;

    fn working(since_ms: i64, prior_ms: i64) -> AgentRow {
        AgentRow {
            clock: Some(TurnClock::Working { since_ms, prior_ms }),
            ..row(SessionStatus::Working {})
        }
    }

    fn waiting(reason: AttentionReason, since_ms: i64, worked_ms: Option<i64>) -> AgentRow {
        AgentRow {
            clock: Some(TurnClock::Waiting {
                since_ms,
                worked_ms,
            }),
            needs_you: true,
            effective: Some(EffectiveAttention {
                rank: AttentionRank::NeedsYou,
                reason,
                cause_id: "c".into(),
                cause_ms: since_ms,
            }),
            ..row(SessionStatus::Blocked {})
        }
    }

    #[test]
    fn a_working_line_shows_its_turns_work_in_the_run_colour() {
        // 75s of work before a wait, then 4m 12s since it resumed.
        let now = 1_000_000;
        let row = working(now - 252 * SECOND, 75 * SECOND);
        let shown = slot(&row, now).unwrap();
        assert_eq!(
            (shown.text.as_str(), shown.color),
            ("5m", style::working_text())
        );
        assert_eq!(words(&row, now).as_deref(), Some("working 5m 27s"));
        // Past a minute it changes on the minute of work.
        assert_eq!(next_change(&row, now), Some(now + 33 * SECOND));
        // In the first, each second.
        let fresh = working(now - 12_400, 0);
        assert_eq!(slot_text(&fresh, now), "12s");
        assert_eq!(next_change(&fresh, now), Some(now + 600));
    }

    fn slot_text(row: &AgentRow, now: i64) -> String {
        slot(row, now).unwrap().text
    }

    #[test]
    fn older_clocks_wake_at_the_next_visible_change() {
        let now = 10 * DAY;
        let check = |agent: AgentRow, delay| {
            let due = now + delay;
            assert_eq!(next_change(&agent, now), Some(due));
            assert_eq!(slot_text(&agent, now), slot_text(&agent, due - 1));
            assert_ne!(slot_text(&agent, now), slot_text(&agent, due));
        };
        for (age, delay) in [
            (HOUR - 1, 1),
            (HOUR, HOUR),
            (DAY - MINUTE, MINUTE),
            (DAY + HOUR, DAY - HOUR),
        ] {
            let mut idle = row(SessionStatus::Idle {});
            idle.last_activity_ms = now - age;
            check(idle, delay);
            check(
                waiting(AttentionReason::Question {}, now - age, None),
                delay,
            );
        }
        check(working(now - HOUR, 0), MINUTE);
        check(working(now - DAY, MINUTE), HOUR - MINUTE);
    }

    #[test]
    fn a_waiting_line_shows_how_long_it_waited_in_the_glyphs_colour() {
        let now = 10_000_000;
        let approval = waiting(
            AttentionReason::Approval {
                tool: "Bash".into(),
            },
            now - 3 * MINUTE - 5 * SECOND,
            Some(134 * SECOND),
        );
        let shown = slot(&approval, now).unwrap();
        assert_eq!((shown.text.as_str(), shown.color), ("3m", style::wait()));
        assert_eq!(
            shown.tip.as_deref(),
            Some("Waiting for approval · worked 2m 14s before that")
        );
        assert_eq!(
            words(&approval, now).as_deref(),
            Some("waiting 3m · worked 2m 14s")
        );
        assert_eq!(next_change(&approval, now), Some(now + 55 * SECOND));

        let question = waiting(AttentionReason::Question {}, now - 20 * SECOND, None);
        let shown = slot(&question, now).unwrap();
        assert_eq!((shown.text.as_str(), shown.color), ("now", style::ask()));
        assert_eq!(shown.tip.as_deref(), Some("Waiting for your answer"));
        assert_eq!(
            words(&question, now).as_deref(),
            Some("waiting since just now")
        );
    }
}
