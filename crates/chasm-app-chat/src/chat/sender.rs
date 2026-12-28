//! Who sent a prompt the user didn't, in words: another agent, or chasm
//! and why. The chat says it over the prompt's bubble, a hover card over
//! the start of the prompt.

use std::collections::HashMap;

use chasm_model::{ActionId, ChasmSource, EarlierRun, PromptSource, SessionId};
use chasm_protocol::{Key, Row};

use gpui::{Context, EventEmitter};

use super::agent_report::AgentReport;
use super::{ShowSending, ShowSession};

/// The name of the session whose agent sent a prompt, or is reported on.
pub fn name(rows: Option<&HashMap<Key, Row>>, id: SessionId) -> String {
    rows.and_then(|rows| super::facts::sender_name(rows, id))
        .unwrap_or_else(|| "another agent".to_owned())
}

/// Asks the host to show `session` where it sent `prompt`, or where what it
/// reports on is; without the action that sent it, only the session.
pub(super) fn show<V>(session: SessionId, prompt: Option<ActionId>, cx: &mut Context<V>)
where
    V: EventEmitter<ShowSession> + EventEmitter<ShowSending>,
{
    match prompt {
        Some(prompt) => cx.emit(ShowSending { session, prompt }),
        None => cx.emit(ShowSession(session)),
    }
}

/// Why chasm sent a prompt; `name` names a session.
pub(crate) fn reason(reason: &ChasmSource, name: impl FnOnce(SessionId) -> String) -> String {
    match reason {
        ChasmSource::RateLimit {} => "Continued after the rate limit".to_owned(),
        ChasmSource::Wakeup {
            name, once, run, ..
        } => {
            let name = name.as_ref().map_or(String::new(), |n| format!(" {n}"));
            let run = match once {
                true => String::new(),
                false => format!(" · run {run}"),
            };
            format!("Wake-up{name}{run}")
        }
        ChasmSource::Ci {} => "CI watch".to_owned(),
        ChasmSource::Moved { .. } => "Continued in the new worktree".to_owned(),
        ChasmSource::Watch {} => "Watch findings".to_owned(),
        ChasmSource::Automation { name, .. } => format!("Automation {name}"),
        ChasmSource::Device {} => "Device control".to_owned(),
        ChasmSource::Report { session, .. } => format!("Report on {}", name(*session)),
    }
}

/// Whether the prompt only has the agent go on where its session moved to:
/// the note of the move says that, so the prompt isn't shown.
pub(crate) fn goes_on(source: Option<&PromptSource>) -> bool {
    matches!(
        source,
        Some(PromptSource::Chasm {
            reason: ChasmSource::Moved { .. }
        })
    )
}

/// The sender of the prompt a card shows the start of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sender {
    User,
    /// The agent of the session of this name.
    Agent(String),
    /// Chasm, and what for.
    Chasm(String),
}

/// Who sent the prompt that starts with `text`, and `text` without the
/// header that says the same.
pub fn of<'a>(
    text: &'a str,
    source: Option<&'a PromptSource>,
    name: impl FnOnce(SessionId) -> String,
) -> (Sender, &'a str) {
    match source {
        None => (Sender::User, text),
        Some(PromptSource::Agent { session, .. }) => (
            Sender::Agent(name(*session)),
            chasm_model::without_agent_header(text),
        ),
        Some(PromptSource::Chasm { reason: why }) => {
            let report = matches!(why, ChasmSource::Report { .. })
                .then(|| AgentReport::parse(text))
                .flatten();
            if let Some(report) = report {
                return (Sender::Chasm(report.head), report.body);
            }
            let body = match why {
                ChasmSource::Wakeup { .. } => super::wakeups::wake_parts(text).1,
                ChasmSource::Automation { prompt, .. } => prompt,
                _ => text,
            };
            (Sender::Chasm(reason(why, name)), body)
        }
    }
}

/// The runs before that a run's agent was told of, a line each: when, for
/// one told by itself, and how it ended.
pub(crate) fn earlier(runs: &[EarlierRun], now_ms: i64) -> Vec<(Option<String>, String)> {
    (runs.iter())
        .map(|run| match run {
            EarlierRun::Quiet { count: 1 } => (None, "1 run with nothing to tell".to_owned()),
            EarlierRun::Quiet { count } => (None, format!("{count} runs with nothing to tell")),
            EarlierRun::Told {
                at_ms, how, text, ..
            } => {
                let what = match (how.as_str(), text.as_str()) {
                    ("attention" | "quiet", text) if !text.is_empty() => text.to_owned(),
                    ("unable", text) => format!("Couldn't check: {text}"),
                    (how, "") => crate::fmt::capitalised(how),
                    (how, text) => format!("{}: {text}", crate::fmt::capitalised(how)),
                };
                let at = crate::times::when_title(*at_ms, now_ms);
                (Some(at), what)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> SessionId {
        "01JEB6Q8Z3M4N5P6Q7R8S9T001".parse().unwrap()
    }

    fn read(text: &str, source: Option<PromptSource>) -> (Sender, &str) {
        let source = Box::leak(Box::new(source));
        of(text, source.as_ref(), |_| "Plan the release".to_owned())
    }

    #[test]
    fn an_agent_s_prompt_names_it_and_drops_its_header() {
        let agent = || {
            Some(PromptSource::Agent {
                session: id(),
                no_report: false,
            })
        };
        let from = Sender::Agent("Plan the release".into());
        for header in [
            chasm_model::agent_message_header("app/1"),
            chasm_model::detached_message_header("app/1"),
        ] {
            let sent = format!("{header}Fix it.");
            assert_eq!(read(&sent, agent()), (from.clone(), "Fix it."));
            // As an excerpt, which leaves blank lines out.
            let excerpt = sent.replace("\n\n", "\n");
            assert_eq!(read(&excerpt, agent()), (from.clone(), "Fix it."));
        }
    }
}
