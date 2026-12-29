//! `chasm usage`: how much of each plan's usage limits is used, as the
//! app's status bar shows it.

use anyhow::{Result, bail};
use chasm_core::channel::ChannelPaths;
use chasm_core::clock::now_ms;
use chasm_model::{Harness, PlanSpan, PlanUsage, PlanWindow};
use chasm_protocol::{HarnessUsage, Row, Topic, TopicSnapshot};

use crate::agent::digest::age;

pub(crate) fn run(paths: &ChannelPaths) -> Result<()> {
    let TopicSnapshot::Index { rows } = crate::layout::first_snapshot(paths, Topic::Index {})?
    else {
        bail!("unexpected Index snapshot");
    };
    let usage = rows.into_iter().find_map(|row| match row {
        Row::Daemon(daemon) => Some(daemon.usage),
        _ => None,
    });
    let lines = lines(&usage.unwrap_or_default(), now_ms());
    if lines.is_empty() {
        println!("no agent has reported its plan's usage yet");
    }
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

/// A line for each window, columns aligned.
fn lines(usage: &[HarnessUsage], now_ms: i64) -> Vec<String> {
    let rows: Vec<[String; 5]> = (usage.iter())
        .flat_map(|u| (u.usage.windows.iter()).map(|w| row(u.harness, w, u.usage.at_ms, now_ms)))
        .collect();
    let width = |column: usize| rows.iter().map(|r| r[column].chars().count()).max();
    let [name_w, span_w, used_w, reset_w] = [0, 1, 2, 3].map(|c| width(c).unwrap_or(0));
    (rows.iter())
        .map(|[name, span, used, reset, read]| {
            format!("{name:name_w$}  {span:span_w$}  {used:>used_w$}   {reset:reset_w$}   {read}")
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// Whose window `w` is, its length, how much of it is used, when it resets
/// and, if that is long ago, when it was read.
fn row(harness: Harness, w: &PlanWindow, at_ms: i64, now_ms: i64) -> [String; 5] {
    let name = match harness {
        Harness::Claude => "Claude",
        other => other.display_name(),
    };
    let name = match w.group.as_deref() {
        Some(group) => {
            let short = (group.strip_suffix(" Models")).or_else(|| group.strip_suffix(" models"));
            format!("{name}, {}", short.unwrap_or(group))
        }
        None => name.to_owned(),
    };
    let span = match w.span {
        PlanSpan::FiveHours => "5h",
        PlanSpan::SevenDays => "week",
    };
    let over = w.ends_ms(at_ms) <= now_ms;
    let used = match over {
        true => "?".to_owned(),
        false => format!("{}%", w.used_pct),
    };
    let reset = w
        .resets_at_ms
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|t| t.with_timezone(&chrono::Local).format("%a %-d %b %H:%M"));
    let reset = match (reset, over) {
        (Some(at), false) => format!("resets {at}"),
        (Some(at), true) => format!("was reset {at}"),
        (None, false) if w.used_pct == 0 => "not started".to_owned(),
        (None, _) => String::new(),
    };
    let read = match PlanUsage::is_old(at_ms, now_ms) {
        true => format!("read {} ago", age(now_ms - at_ms)),
        false => String::new(),
    };
    [name, span.to_owned(), used, reset, read]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_figure_from_before_its_window_s_reset_isn_t_shown() {
        const HOUR: i64 = 3_600_000;
        let window = |span, used_pct, resets_at_ms| PlanWindow {
            span,
            used_pct,
            resets_at_ms,
            group: None,
        };
        let usage = [HarnessUsage {
            harness: Harness::Codex,
            usage: PlanUsage {
                at_ms: 0,
                windows: vec![
                    window(PlanSpan::FiveHours, 85, Some(2 * HOUR)),
                    window(PlanSpan::FiveHours, 86, None),
                    window(PlanSpan::SevenDays, 14, Some(90 * HOUR)),
                ],
            },
            account: None,
        }];
        let shown = |now| {
            lines(&usage, now)
                .iter()
                .map(|l| ["85%", "86%", "14%"].map(|used| l.contains(used)))
                .collect::<Vec<_>>()
        };
        let week = [false, false, true];
        assert_eq!(
            shown(HOUR),
            [[true, false, false], [false, true, false], week]
        );
        assert_eq!(shown(2 * HOUR), [[false; 3], [false, true, false], week]);
        assert_eq!(shown(5 * HOUR), [[false; 3], [false; 3], week]);
    }
}
