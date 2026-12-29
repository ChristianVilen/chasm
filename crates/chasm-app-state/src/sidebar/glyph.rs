//! The glyph of an agent's state.

use chasm_model::{InterruptReason, RunOutcome};
use chasm_protocol::{AttentionReason, Checks, PrState, SessionStatus};
use gpui::{Rgba, Styled as _};

use super::model::{AgentRow, Setup};
use crate::icons::Icon;
use crate::style;
use crate::times::AsOf;

/// The glyph and semantic colour role of an agent's state: what it waits on,
/// else what it or a subagent of its does. A subagent at work shows its
/// session at work, or waiting for approval, even once its lead's turn has
/// finished.
pub fn agent_glyph_tone(row: Option<&AgentRow>) -> (Icon, style::GlyphTone) {
    use style::GlyphTone;

    let Some(row) = row else {
        return (Icon::StatusIdle, GlyphTone::Faint);
    };
    let works = row.works_on_prompt();
    let cause = (row.effective.as_ref()).filter(|_| row.needs_attention() && !works);
    let finished = cause.is_some_and(|c| matches!(c.reason, AttentionReason::TurnCompleted {}));
    // A finished turn gives way to what follows it: subagents at work, or
    // a prompt chasmd holds.
    let follows =
        !row.subagents.is_empty() || (row.status == SessionStatus::Idle {} && row.queued > 0);
    // Nothing runs in a session whose worktree is still being set up.
    match row.setup {
        Some(Setup::Running) => return (Icon::StatusRunning, GlyphTone::Run),
        Some(Setup::Failed) => return (Icon::StatusFailed, GlyphTone::Fail),
        Some(Setup::Interrupted) => return (Icon::StatusStopped, GlyphTone::Wait),
        None => {}
    }
    if let Some(cause) = cause.filter(|_| !(finished && follows)) {
        return match cause.reason {
            AttentionReason::Approval { .. } => (Icon::StatusApproval, GlyphTone::Wait),
            AttentionReason::Secret {}
            | AttentionReason::Question {}
            | AttentionReason::UnsupportedRequest { .. } => (Icon::StatusAsk, GlyphTone::Ask),
            AttentionReason::RateLimited { .. } => (Icon::StatusLimited, GlyphTone::Wait),
            AttentionReason::TurnFailed { .. }
            | AttentionReason::SignedOut {}
            | AttentionReason::SpawnFailed { .. }
            | AttentionReason::RunLost { .. }
            | AttentionReason::SetupStopped { message: Some(_) } => {
                (Icon::StatusFailed, GlyphTone::Fail)
            }
            AttentionReason::SetupStopped { message: None } => {
                (Icon::StatusStopped, GlyphTone::Wait)
            }
            AttentionReason::TurnCompleted {} => (Icon::StatusDone, GlyphTone::Done),
        };
    }
    if !works && row.waited_limit().is_some() {
        return (Icon::StatusLimited, GlyphTone::Soft);
    }
    if !works && row.last_turn_failed {
        return (Icon::StatusFailed, GlyphTone::Fail);
    }
    if row.subagents.iter().any(|s| s.needs_approval) {
        return (Icon::StatusApproval, GlyphTone::Wait);
    }
    if works || !row.subagents.is_empty() {
        return (Icon::StatusRunning, GlyphTone::Run);
    }
    match row.status {
        SessionStatus::Working {} => (Icon::StatusRunning, GlyphTone::Run),
        SessionStatus::Failed { .. } => (Icon::StatusFailed, GlyphTone::Fail),
        // A prompt sent to it starts its process again.
        SessionStatus::Ended { starting: true, .. } => (Icon::StatusRunning, GlyphTone::Run),
        // A dashed ring has no process, and is red when it died badly; a
        // solid one has.
        SessionStatus::Ended {
            ref outcome,
            stopped,
            ..
        } => match abnormal_exit(outcome, stopped) {
            Some(_) => (Icon::StatusStopped, GlyphTone::Fail),
            None => (Icon::StatusStopped, GlyphTone::Faint),
        },
        SessionStatus::New {} => (Icon::StatusIdle, GlyphTone::Faint),
        // chasmd holds the prompt, as while a merge rewrites its checkout;
        // the chat shows it sent.
        SessionStatus::Idle {} if row.queued > 0 => (Icon::StatusRunning, GlyphTone::Soft),
        SessionStatus::Idle {} if row.background.is_some() => {
            (Icon::StatusBackground, GlyphTone::Muted)
        }
        // The mark of a finished turn, without the colour that asks the
        // user to look.
        SessionStatus::Idle {} if row.finished_for_agents() => (Icon::StatusDone, GlyphTone::Muted),
        SessionStatus::Idle {} | SessionStatus::Blocked {} => (Icon::StatusIdle, GlyphTone::Muted),
    }
}

/// `glyph` as an agent has it that was last heard `as_of`: what ran when its
/// machine was lost shows as a still, quiet ring.
pub fn glyph_as_of(glyph: (Icon, style::GlyphTone), as_of: AsOf) -> (Icon, style::GlyphTone) {
    match glyph.0 {
        Icon::StatusRunning | Icon::StatusBackground if as_of.lost() => {
            (Icon::StatusIdle, style::GlyphTone::Muted)
        }
        _ => glyph,
    }
}

/// How an agent's process died when that wasn't calm, as a few words: a
/// non-zero status, a signal or a crashed shim. A process the user stopped,
/// that Chasm stopped, or that a restart took, died calmly.
pub fn abnormal_exit(outcome: &RunOutcome, stopped: bool) -> Option<String> {
    if stopped {
        return None;
    }
    match outcome {
        RunOutcome::Exited {
            signal: Some(signal),
            ..
        } => Some(format!("signal {signal}")),
        RunOutcome::Exited {
            status: Some(status),
            ..
        } if *status != 0 => Some(format!("code {status}")),
        RunOutcome::Interrupted {
            reason: InterruptReason::ShimCrash,
        } => Some("crashed".to_owned()),
        _ => None,
    }
}

/// A pull request's colour, from its state and checks: its state's, or
/// failing checks' while it is open or a draft.
pub fn pr_state_color(state: PrState, checks: Option<Checks>) -> Rgba {
    match state {
        PrState::Merged => style::merged(),
        _ if checks == Some(Checks::Failing) => style::fail(),
        PrState::Closed => style::faint(),
        PrState::Open => style::run(),
        PrState::Draft => style::draft(),
    }
}

/// The glyph and colour of a pull request's checks.
pub fn check_look(state: Checks) -> (Icon, Rgba) {
    match state {
        Checks::Passing => (Icon::ChecksPassing, style::run()),
        Checks::Failing => (Icon::ChecksFailing, style::fail()),
        Checks::Pending => (Icon::ChecksPending, style::wait()),
    }
}

/// The mark for how a pull request's checks stand.
pub fn checks_mark(checks: Checks) -> gpui::Svg {
    let (glyph, color) = check_look(checks);
    crate::icons::icon(glyph, style::icon::I9).text_color(color)
}
