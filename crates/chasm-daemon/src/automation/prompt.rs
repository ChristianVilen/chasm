//! What a run's agent is told: the run it is, what those before it said,
//! the automation's own prompt and how to report.

use chasm_model::{ChasmSource, EarlierRun, PromptSource};
use chasm_protocol::{
    AutomationId, AutomationLate, AutomationOutcome, AutomationRunRow, ReportKind,
};
use chrono::{DateTime, Local, TimeZone};
use rusqlite::Connection;

use super::store::Definition;

/// The most runs told of one by one; the quiet ones between them are
/// counted.
const TOLD: usize = 8;

/// The most of a run's report told, in characters.
const TEXT_MAX: usize = 500;

const REPORT: &str = r#"<chasm-automation-report>
Every run ends with a report, also when all is well and whatever the prompt above says about
staying silent. The user reads this line, often nothing else. Send one of:

chasm automation report quiet "<one line>"      # you did the job, and nothing needs the user
chasm automation report attention "<one line>"  # you did the job, and the user should know what came of it
chasm automation report unable "<one line>"     # you couldn't do the job, such as when a machine doesn't answer

- A check that ran and found something broken is attention, not unable.
- The user already knows what an earlier run reported. The same problem again, also when it
  happened again since, is quiet: say that it's still there. It is attention only if it is
  clearly worse or something new came with it.
- Say what you found or did, with the number, name or place that matters.
- Report once the work is really over. If something still runs in the background, end your turn
  without a report: you are woken when it ends, and report then. The last report counts.
- To wait for something else, set a single wake-up (`chasm agent heartbeat add --in`) or
  `chasm agent ci watch`. Repeating heartbeats and watches aren't available in a run.
- If the user replies with something that should hold for later runs, such as "ignore that from
  now on", put it in the automation's prompt and tell them: later runs can't count on reading
  this chat. `chasm automation show {id} --json` has it as `prompt`, and
  `chasm automation change {id} --file -` replaces all of it.
</chasm-automation-report>"#;

/// The runs that ended before, `runs`, newest first, as the next is told
/// of them: findings and failures one by one, the same failure again once,
/// and quiet ones counted.
pub(super) fn earlier(
    db: &Connection,
    runs: &[AutomationRunRow],
) -> rusqlite::Result<Vec<EarlierRun>> {
    let mut out: Vec<EarlierRun> = Vec::new();
    let mut told = 0;
    let mut i = 0;
    while i < runs.len() {
        let run = &runs[i];
        i += 1;
        let Some(outcome) = &run.outcome else {
            continue;
        };
        let replied = replied(db, run)?;
        let (how, mut text) = match outcome {
            AutomationOutcome::Reported {
                kind: ReportKind::Quiet,
                ..
            } if !replied => {
                match out.last_mut() {
                    Some(EarlierRun::Quiet { count }) => *count += 1,
                    _ => out.push(EarlierRun::Quiet { count: 1 }),
                }
                continue;
            }
            AutomationOutcome::Reported { kind, text } => (
                match kind {
                    ReportKind::Quiet => "quiet",
                    ReportKind::Attention => "attention",
                    ReportKind::Unable => "unable",
                },
                excerpt(text),
            ),
            AutomationOutcome::Failed { message, .. } => (
                "failed",
                chasm_model::error_label(message).unwrap_or_else(|| excerpt(message)),
            ),
            AutomationOutcome::Stopped {} => ("stopped by the user", String::new()),
        };
        if told == TOLD {
            break;
        }
        told += 1;
        if let Some(code) = outcome.failure() {
            let mut same = 0;
            while let Some(next) = runs.get(i)
                && same_failure(outcome, code, next)
                && !self::replied(db, next)?
            {
                (same, i) = (same + 1, i + 1);
            }
            if same > 0 {
                text += &format!(" (and {same} before it, for the same reason)");
            }
        }
        out.push(EarlierRun::Told {
            at_ms: run.due_ms.unwrap_or(run.begun_ms),
            how: how.to_owned(),
            text,
            session: (run.session).filter(|_| !run.chat_deleted),
            replied,
        });
    }
    Ok(out)
}

/// Whether `run` failed as `outcome`, whose code is `code`, did. Agents
/// that couldn't do the job share a code, whatever kept them from it.
fn same_failure(outcome: &AutomationOutcome, code: &str, run: &AutomationRunRow) -> bool {
    (run.outcome.as_ref()).is_some_and(|other| match outcome {
        AutomationOutcome::Reported { .. } => other == outcome,
        _ => other.failure() == Some(code),
    })
}

/// Whether the user wrote in the chat of `run`; for one whose chat was
/// deleted, after it ended.
pub(super) fn replied(db: &Connection, run: &AutomationRunRow) -> rusqlite::Result<bool> {
    let Some(session) = run.session else {
        return Ok(false);
    };
    if run.chat_deleted {
        return super::store::replied_since(db, &run.id);
    }
    db.prepare_cached("SELECT EXISTS (SELECT 1 FROM prompt_history WHERE session_id = ?1)")?
        .query_row([session.to_string()], |r| r.get(0))
}

/// Whether `prompt` starts with a slash command, such as `/triage`, rather
/// than a path.
fn is_command(prompt: &str) -> bool {
    (prompt.trim_start().strip_prefix('/')).is_some_and(|rest| {
        let name = rest.split_whitespace().next().unwrap_or_default();
        rest.starts_with(char::is_alphanumeric) && !name.contains('/')
    })
}

/// What Chasm tells a run starts with this.
const RUN: &str = "<chasm-automation-run>";

/// What was sent to a run's agent as its command, and what Chasm put after
/// that ([`compose`]).
pub(crate) fn split_command(text: &str) -> (&str, &str) {
    let at = text.find(&format!("\n\n{RUN}\n"));
    text.split_at(at.unwrap_or(text.len()))
}

/// `text` on one line, cut to [`TEXT_MAX`].
fn excerpt(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(TEXT_MAX) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

pub(super) fn local(ms: i64) -> DateTime<Local> {
    Local
        .timestamp_millis_opt(ms)
        .earliest()
        .unwrap_or_default()
}

/// The first prompt of `run`, which starts at `now`, and who sent it.
pub(super) fn compose(
    id: &AutomationId,
    used: &Definition,
    run: &AutomationRunRow,
    earlier: Vec<EarlierRun>,
    now: i64,
) -> (String, PromptSource) {
    let by = match run.due_ms {
        Some(_) => "started by its schedule",
        None => "started because someone asked for a run now",
    };
    let mut text = format!(
        "{RUN}\nThis is a run of the automation \"{}\": a new chat, {by}. The \
         user isn't\nat this chat; a question waits until they come back.\n",
        used.name
    );
    let full = "%A %-d %B %Y, %H:%M";
    let started = local(now);
    match run.due_ms.map(local) {
        Some(due) => {
            let same_day = due.date_naive() == started.date_naive();
            let at = started.format(if same_day { "%H:%M" } else { full });
            text += &format!("Due: {}. Started: {at}", due.format(full));
        }
        None => text += &format!("Started: {}", started.format(full)),
    }
    text += match run.late {
        Some(AutomationLate::Asleep) => ", late because the machine was asleep.\n",
        Some(AutomationLate::Down) => ", late because chasm wasn't running.\n",
        None => ".\n",
    };
    if earlier.is_empty() {
        text += "This is the first run.\n";
    } else {
        text += "Earlier runs, newest first:\n";
    }
    for (i, run) in earlier.iter().enumerate() {
        text += &match run {
            EarlierRun::Quiet { count } => format!(
                "- {count} quiet run{}{}\n",
                if *count == 1 { "" } else { "s" },
                if i == 0 { "" } else { " before that" }
            ),
            EarlierRun::Told {
                at_ms,
                how,
                text,
                session,
                replied,
            } => {
                let mut line = format!("- {}, {how}", local(*at_ms).format("%a %-d %b %H:%M"));
                if !text.is_empty() {
                    line += &format!(": {text}");
                }
                let read = session.map(|session| format!("chasm agent read {session}"));
                line += &match (replied, read) {
                    (true, Some(read)) => format!(" (the user replied: {read})"),
                    // Its chat is on another machine, or gone.
                    (true, None) => " (the user replied)".to_owned(),
                    (false, Some(read)) => format!(" ({read})"),
                    (false, None) => String::new(),
                };
                line + "\n"
            }
        };
    }
    text += "</chasm-automation-run>";
    let report = REPORT.replace("{id}", &id.0);
    // Agents take a command only at the very start.
    let text = match is_command(&used.prompt) {
        true => format!("{}\n\n{text}\n\n{report}", used.prompt.trim_start()),
        false => format!("{text}\n\n{}\n\n{report}", used.prompt),
    };
    let source = PromptSource::Chasm {
        reason: ChasmSource::Automation {
            name: used.name.clone(),
            prompt: used.prompt.clone(),
            earlier,
        },
    };
    (text, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_no_command() {
        for (prompt, is) in [
            ("/triage", true),
            ("\n/plugin:triage open issues\nin /var/log", true),
            ("/var/log/syslog: look for errors", false),
            ("/ is full", false),
            ("Run /triage", false),
        ] {
            assert_eq!(is_command(prompt), is, "{prompt}");
        }
    }
}
