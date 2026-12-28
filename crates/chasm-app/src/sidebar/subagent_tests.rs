//! A session's subagents in its header label, its glyph and its
//! process's tooltip, read from its `Index` row alone or, for an open
//! chat, from its live state.

use chasm_model::SessionId;
use chasm_protocol::{AttentionRank, AttentionReason, EffectiveAttention, SessionStatus};

use super::model::AgentRow;
use super::{StatusLabel, agent_glyph, status_label};
use crate::icons::Icon;
use crate::style;
use crate::subagents::fixtures::{Scene, State, one, three};

fn session() -> SessionId {
    format!("{:026}", 9).parse().unwrap()
}

/// `scene`'s session as the sidebar has it, never opened.
fn row_of(scene: &Scene) -> AgentRow {
    AgentRow::new(&scene.summary(session()))
}

/// The same, with `reason` what the session waits on.
fn waiting(mut row: AgentRow, reason: AttentionReason) -> AgentRow {
    row.effective = Some(EffectiveAttention {
        rank: AttentionRank::NeedsYou,
        reason,
        cause_id: "cause".into(),
        cause_ms: 0,
    });
    row
}

fn approval() -> AttentionReason {
    AttentionReason::Approval {
        tool: "Bash".into(),
    }
}

/// What the header says: text, what follows quieter, its colour and
/// glyph.
fn said(label: StatusLabel) -> (String, Option<String>, gpui::Rgba, Icon) {
    (label.text, label.also, label.color, label.glyph)
}

fn header(row: &AgentRow) -> (String, Option<String>, gpui::Rgba, Icon) {
    said(status_label(Some(row), true, None))
}

fn s(text: &str) -> String {
    text.to_owned()
}

#[test]
fn the_header_names_the_lead_and_its_subagents() {
    let (run, wait) = (style::run(), style::wait());
    let (running, asking) = (Icon::StatusRunning, Icon::StatusApproval);
    let mut idle_three = three();
    idle_three.live.open_requests.clear();
    let cases = [
        (
            "lead idle, one working",
            row_of(&one(State::Working)),
            (
                s("Sonnet 5.5 working"),
                Some(s("Fable 5.2 idle")),
                run,
                running,
            ),
        ),
        (
            "lead busy, one working",
            row_of(&one(State::Working).lead_busy()),
            (s("Fable 5.2 and Sonnet 5.5 working"), None, run, running),
        ),
        (
            "three working",
            row_of(&idle_three),
            (
                s("3 agents working"),
                Some(s("Fable 5.2 idle")),
                run,
                running,
            ),
        ),
        (
            "one needs approval",
            waiting(row_of(&one(State::NeedsApproval)), approval()),
            (s("Sonnet 5.5 needs approval"), None, wait, asking),
        ),
        (
            "the lead's turn finished while one works",
            waiting(
                row_of(&one(State::Working)),
                AttentionReason::TurnCompleted {},
            ),
            (
                s("Sonnet 5.5 working"),
                Some(s("Fable 5.2 idle")),
                run,
                running,
            ),
        ),
        (
            "the lead asks while one works",
            waiting(row_of(&one(State::Working)), AttentionReason::Question {}),
            (
                s("Waiting for your answer"),
                None,
                style::ask(),
                Icon::StatusAsk,
            ),
        ),
        (
            "the lead's own approval while one works",
            waiting(row_of(&one(State::Working).lead_busy()), approval()),
            (s("Waiting for approval"), None, wait, asking),
        ),
        (
            "only finished",
            row_of(&one(State::Finished)),
            (s("Idle"), None, style::soft(), Icon::StatusIdle),
        ),
    ];
    for (name, row, expected) in cases {
        assert_eq!(header(&row), expected, "{name}");
    }
}

#[test]
fn a_background_command_alone_still_reads_as_idle() {
    let mut row = row_of(&one(State::Finished));
    row.background = Some("pnpm dev".into());
    assert_eq!(header(&row).0, "Idle · pnpm dev running");
    assert_eq!(agent_glyph(Some(&row)).0, Icon::StatusBackground);
    // A subagent at work speaks for the session over the command.
    let mut busy = row_of(&one(State::Working));
    busy.background = Some("pnpm dev".into());
    assert_eq!(header(&busy).0, "Sonnet 5.5 working");
    assert_eq!(agent_glyph(Some(&busy)).0, Icon::StatusRunning);
}

#[test]
fn a_live_subagent_lights_an_unopened_sessions_glyph() {
    let glyph = |row: &AgentRow| agent_glyph(Some(row));
    let working = row_of(&one(State::Working));
    assert_eq!(working.status, SessionStatus::Idle {});
    assert_eq!(glyph(&working), (Icon::StatusRunning, style::run()));
    // Snoozed, it still shows its subagents' work.
    let snoozed = AgentRow {
        disposition: Some(chasm_protocol::Disposition::Snoozed {
            until: chasm_protocol::SnoozeUntil::UntilWoken {},
            since_ms: 1,
        }),
        ..working.clone()
    };
    assert_eq!(glyph(&snoozed), (Icon::StatusRunning, style::run()));
    // Over the check of a turn that finished.
    let finished = waiting(working.clone(), AttentionReason::TurnCompleted {});
    assert_eq!(glyph(&finished), (Icon::StatusRunning, style::run()));
    // An approval the session waits on, even unattributed.
    let asking = row_of(&one(State::NeedsApproval));
    assert_eq!(glyph(&asking), (Icon::StatusApproval, style::wait()));
    // Nothing at work, nothing lit.
    let done = row_of(&one(State::Finished));
    assert_eq!(glyph(&done).0, Icon::StatusIdle);
}

#[test]
fn a_subagent_at_work_keeps_its_process_from_being_stopped() {
    let row = row_of(&one(State::Working));
    assert_eq!(
        crate::resources::stop_blocker(&row, None).as_deref(),
        Some("1 agent working")
    );
    assert_eq!(
        crate::resources::stop_blocker(&row_of(&one(State::Finished)), None),
        None
    );
}
