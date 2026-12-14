//! Runs of heartbeat turns, which `chasm history show` and `chasm agent read`
//! fold into one entry each, so a session's own work isn't lost among
//! wakes that found nothing.

use std::ops::Range;

/// The heartbeat whose wake started a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Beat {
    /// Its name, if it has one.
    pub name: Option<String>,
    /// Its name, else its ID: the same for every wake of one heartbeat.
    pub key: String,
    pub run: u32,
}

/// What a page shows, in order: a turn, or a run of turns, by index into
/// the page's turns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Turn(usize),
    /// Consecutive turns that wakes of one heartbeat started.
    Beats(Range<usize>),
}

/// The entries of turns whose heartbeats are `beats`, with consecutive
/// wakes of one heartbeat folded into one entry when `fold`.
pub fn entries(beats: &[Option<Beat>], fold: bool) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < beats.len() {
        let Some(beat) = beats[i].as_ref().filter(|_| fold) else {
            out.push(Entry::Turn(i));
            i += 1;
            continue;
        };
        let end = (i..beats.len())
            .find(|&j| beats[j].as_ref().is_none_or(|b| b.key != beat.key))
            .unwrap_or(beats.len());
        out.push(Entry::Beats(i..end));
        i = end;
    }
    out
}

/// A run of one heartbeat's wakes, as `heartbeat "ci" runs 4-9`.
pub fn label(first: &Beat, last: &Beat) -> String {
    let name = match &first.name {
        Some(name) => format!("\"{name}\""),
        None => first.key.clone(),
    };
    match first.run == last.run {
        true => format!("heartbeat {name} run {}", first.run),
        false => format!("heartbeat {name} runs {}-{}", first.run, last.run),
    }
}

/// A count of characters, short: `640 chars`, `3.2k chars`.
pub fn chars(n: usize) -> String {
    match n {
        0..1000 => format!("{n} chars"),
        _ => format!("{:.1}k chars", n as f64 / 1000.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beat(key: &str, run: u32) -> Option<Beat> {
        Some(Beat {
            name: Some(key.into()),
            key: key.into(),
            run,
        })
    }

    #[test]
    fn consecutive_wakes_of_one_heartbeat_fold_into_one_entry() {
        let beats = [
            None,
            beat("ci", 1),
            beat("ci", 2),
            beat("okta", 1),
            None,
            beat("ci", 3),
        ];
        assert_eq!(
            entries(&beats, true),
            [
                Entry::Turn(0),
                Entry::Beats(1..3),
                Entry::Beats(3..4),
                Entry::Turn(4),
                Entry::Beats(5..6),
            ]
        );
        assert_eq!(
            entries(&beats, false),
            (0..6).map(Entry::Turn).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_run_is_labelled_by_its_heartbeat_and_runs() {
        let (a, b) = (beat("ci", 4).unwrap(), beat("ci", 9).unwrap());
        assert_eq!(label(&a, &b), "heartbeat \"ci\" runs 4-9");
        let unnamed = Beat {
            name: None,
            key: "k3x9".into(),
            run: 2,
        };
        assert_eq!(label(&unnamed, &unnamed), "heartbeat k3x9 run 2");
        assert_eq!(chars(640), "640 chars");
        assert_eq!(chars(3_249), "3.2k chars");
    }
}
