//! Shared CLI formatting helpers.

use std::fmt::Write;

use chasm_protocol::{BusyAgent, BusyReason, Rejection};

/// Appends `text` with every non-empty line indented two spaces.
pub fn indent(out: &mut String, text: &str) {
    for line in text.trim_end().lines() {
        match line.is_empty() {
            true => out.push('\n'),
            false => {
                let _ = writeln!(out, "  {line}");
            }
        }
    }
}

/// Human-readable explanation for a rejected chasmd action.
pub fn rejection(reason: &Rejection) -> String {
    match reason {
        Rejection::NotReady {} => "chasmd is still starting; try again".to_owned(),
        Rejection::DaemonFailed {} => {
            "chasmd hit errors and needs a restart: `chasm ctl restart`".to_owned()
        }
        Rejection::InProgress {} => "it is still under way; try again once it is done".to_owned(),
        Rejection::RunUnavailable {} => "the agent's run can't take it now; try again".to_owned(),
        Rejection::PayloadMismatch {} => {
            "that action ID was already used with a different request".to_owned()
        }
        Rejection::NotFound {} => "not found: the target is gone".to_owned(),
        Rejection::AlreadyResolved {} => "already answered or done".to_owned(),
        Rejection::Expired {} => "the request's run has ended".to_owned(),
        Rejection::NotCurrentTurn {} => "that turn has already ended".to_owned(),
        Rejection::TaskNotRunning {} => "that background task is not running".to_owned(),
        Rejection::DraftConflict { .. } => "the draft changed meanwhile; retry".to_owned(),
        Rejection::UnsupportedRequest {} => {
            "the agent waits on a request chasm can't answer: deny it or interrupt".to_owned()
        }
        Rejection::Unsupported {} => "the agent's harness doesn't support that".to_owned(),
        Rejection::AutomationChanged {} => "it was changed meanwhile; look at it again".to_owned(),
        Rejection::WrongStore {} => "the request targeted a different daemon store".to_owned(),
        Rejection::BadAttachment { reason }
        | Rejection::BadProjectIcon { reason }
        | Rejection::BadAutomation { reason }
        | Rejection::BadHeartbeat { reason }
        | Rejection::BadWatch { reason }
        | Rejection::BadStatusItem { reason }
        | Rejection::CannotFork { reason }
        | Rejection::CannotRewind { reason }
        | Rejection::CannotDelete { reason }
        | Rejection::CannotWriteConfig { reason }
        | Rejection::BadProjectRoot { reason }
        | Rejection::CannotChangeProfile { reason } => reason.clone(),
        Rejection::CannotMove { reason } => format!("can't move it: {reason}"),
        Rejection::CannotHandOver { reason } => format!("can't hand it over: {reason}"),
        Rejection::ProfileRequired { path } => format!("choose a profile for {path} first"),
        Rejection::HarnessUnavailable { harness, reason } => {
            format!("chasm can't run {}: {reason}", harness.as_str())
        }
        Rejection::LayoutConflict { .. } => {
            "layout changed, check the current panes and retry".to_owned()
        }
        Rejection::ProjectCloseChanged {} => {
            "the project's work changed meanwhile; review and retry".to_owned()
        }
        Rejection::AlreadyPlaced {} => "already displayed in a pane".to_owned(),
        Rejection::NotPlaceable {} => {
            "cannot place this resource in the target worktree".to_owned()
        }
        Rejection::LayoutLimit {} => "workspace layout limit reached".to_owned(),
        Rejection::StaleRun { current } => {
            format!("the terminal moved on to run {current}; retry")
        }
        Rejection::RunNotEnded {} => "the terminal's current run hasn't ended yet".to_owned(),
        Rejection::CwdGone { path, .. } => format!("directory no longer exists: {path}"),
        Rejection::NotARepository { path, message } => {
            format!("{path} is not a git repository: {message}")
        }
        Rejection::CreateProjectFailed { path, message } => {
            format!("could not create project at {path}: {message}")
        }
        Rejection::Device(problem) if problem.hint.is_empty() => problem.message.clone(),
        Rejection::Device(problem) => format!("{}. {}", problem.message, problem.hint),
        Rejection::WorktreeFailed(failure) => {
            let mut message = failure.message.clone();
            if !failure.output.trim().is_empty() {
                message += "\n";
                message += failure.output.trim_end();
            }
            message
        }
        Rejection::WorktreeChanged { changes, .. } => {
            format!("the worktree changed meanwhile: {}", changes.join(", "))
        }
        Rejection::Git(refused) => refused.to_string(),
        Rejection::RebaseStopped {
            onto, conflicts, ..
        } => format!(
            "the rebase onto {onto} stopped on conflicts in {}; resolve them and run \
             `git rebase --continue`, or `git rebase --abort`",
            conflicts.join(", ")
        ),
        Rejection::MergeConflict { into, conflicts } => format!(
            "rebasing onto {into} conflicts in {}, so {into} didn't move; `chasm worktree rebase` \
             it and resolve them, then merge again",
            conflicts.join(", ")
        ),
        Rejection::WorktreeBusy {} => "another worktree operation is running".to_owned(),
        Rejection::Archived {} => {
            "the agent is archived; `chasm agent restore` it first".to_owned()
        }
        Rejection::Busy {
            reason,
            agent: Some(agent),
        } => busy_agent(&agent.session.to_string(), agent, reason),
        Rejection::Busy {
            reason,
            agent: None,
        } => match reason {
            BusyReason::Turn {} => "the agent is working; --force interrupts it".to_owned(),
            BusyReason::Request {} => "the agent waits on a request".to_owned(),
            BusyReason::Prompt {} => "the agent has prompts queued or on their way".to_owned(),
            BusyReason::Task {} => "a background task the agent started is running".to_owned(),
            BusyReason::AlreadyRan {} => {
                "the agent has already run, so it can't change this".to_owned()
            }
        },
        Rejection::StopPending {} => "the agent's run is still stopping; try again".to_owned(),
        Rejection::Internal { message } => message.clone(),
    }
}

/// Why `agent`, called `name`, keeps an action from going ahead: "chasm/2
/// in /code/chasm waits on a request".
pub fn busy_agent(name: &str, agent: &BusyAgent, reason: &BusyReason) -> String {
    let doing = match reason {
        BusyReason::Turn {} => "is working",
        BusyReason::Request {} => "waits on a request (a question or an approval)",
        BusyReason::Prompt {} => "has prompts queued or on their way",
        BusyReason::Task {} => "has a background task running",
        BusyReason::AlreadyRan {} => "has already run",
    };
    format!("{name} in {} {doing}", agent.checkout)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another agent's work that refuses an action names that agent and
    /// its checkout.
    #[test]
    fn a_busy_agent_is_named_with_its_checkout() {
        let agent = BusyAgent {
            session: "01JEB6R2A1B2C3D4E5F6G7H8J9".parse().unwrap(),
            checkout: "/code/chasm".to_owned(),
            rebase_onto: None,
        };
        assert_eq!(
            busy_agent("chasm/2", &agent, &BusyReason::Request {}),
            "chasm/2 in /code/chasm waits on a request (a question or an approval)"
        );
        assert_eq!(
            rejection(&Rejection::Busy {
                reason: BusyReason::Turn {},
                agent: Some(agent),
            }),
            "01JEB6R2A1B2C3D4E5F6G7H8J9 in /code/chasm is working"
        );
    }

    #[test]
    fn indent_adds_two_spaces_and_preserves_blank_lines() {
        let mut out = String::new();
        indent(&mut out, "first\n\nsecond\n");
        assert_eq!(out, "  first\n\n  second\n");
    }
}
