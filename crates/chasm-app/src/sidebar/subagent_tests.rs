//! A session's subagents in its header label, its glyph and its
//! process's tooltip, read from its `Index` row alone or, for an open
//! chat, from its live state.

use chasm_model::{Harness, SessionId};
use chasm_protocol::{AttentionRank, AttentionReason, EffectiveAttention, SessionStatus};

use super::model::AgentRow;
use super::{IdleStop, StatusLabel, agent_glyph, process_tip, status_label};
use crate::icons::Icon;
use crate::style;
use crate::subagents::Crew;
use crate::subagents::fixtures::{LEAD, Scene, State, one, task_id, three};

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
fn an_open_chat_names_its_lead_from_live_state() {
    let scene = one(State::Working);
    let mut row = row_of(&scene);
    // The row knows no model for the lead; the chat does.
    row.model = None;
    assert_eq!(header(&row).1.as_deref(), Some("Claude Code idle"));
    let live = Crew::of_live(&scene.live, LEAD, Harness::Claude).status();
    let label = status_label(Some(&row), true, live);
    assert_eq!(label.also.as_deref(), Some("Fable 5.2 idle"));
    assert_eq!(label.opens, Some(task_id("a")));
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
fn the_process_tip_says_which_subagents_keep_it_up() {
    let hour = IdleStop(Some(3600));
    let tip = |row: &AgentRow| process_tip(row, 0, hour, None).unwrap();
    let mut one = row_of(&one(State::Working));
    assert_eq!(
        tip(&one),
        "The agent's process is running · Chasm keeps it running while Sonnet 5.5 works on \
         Implement redesigned question cards"
    );
    one.background = Some("pnpm dev".into());
    assert!(tip(&one).ends_with("question cards and pnpm dev runs"));
    let mut idle_three = three();
    idle_three.live.open_requests.clear();
    assert_eq!(
        tip(&row_of(&idle_three)),
        "The agent's process is running · Chasm keeps it running while 3 agents work"
    );
}

#[test]
fn a_busy_session_says_which_subagent_waits() {
    let tip = |row: &AgentRow| process_tip(row, 0, IdleStop(None), None).unwrap();
    let asking = waiting(row_of(&one(State::NeedsApproval)), approval());
    assert_eq!(asking.status, SessionStatus::Blocked {});
    assert_eq!(
        tip(&asking),
        "The agent's process is running · Sonnet 5.5 waits for approval on Implement \
         redesigned question cards"
    );
    // A lead at work alone says only that.
    let mut lead = row_of(&one(State::Finished).lead_busy());
    lead.status = SessionStatus::Working {};
    assert_eq!(tip(&lead), "The agent's process is running");
}

#[test]
fn a_subagents_time_ticks_though_its_lead_is_idle() {
    use crate::subagents::fixtures::{NOW_MS, STARTED_MS};
    let row = row_of(&one(State::Working));
    // Its lead's slot changes once a minute; the subagent, at 2m 30s,
    // at the next minute too.
    let at = super::clock::next_change(&row, NOW_MS).unwrap();
    assert!(at - NOW_MS <= 30_000, "{}", at - NOW_MS);
    // In its first minute, within a second.
    let young = super::clock::next_change(&row, STARTED_MS + 5_400).unwrap();
    assert_eq!(young, STARTED_MS + 6_000);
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
