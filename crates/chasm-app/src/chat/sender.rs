//! Who sent a prompt the user didn't, in words: another agent, or chasm
//! and why. The chat says it over the prompt's bubble, a hover card over
//! the start of the prompt.

use std::collections::HashMap;

use chasm_model::{ChasmSource, EarlierRun, PromptSource, SessionId};
use chasm_protocol::{Key, Row};

use super::agent_report::AgentReport;

/// The name of the session whose agent sent a prompt, or is reported on.
pub(crate) fn name(rows: Option<&HashMap<Key, Row>>, id: SessionId) -> String {
    rows.and_then(|rows| super::facts::sender_name(rows, id))
        .unwrap_or_else(|| "another agent".to_owned())
}

/// Why chasm sent a prompt; `name` names a session.
pub(crate) fn reason(reason: &ChasmSource, name: impl FnOnce(SessionId) -> String) -> String {
    match reason {
        ChasmSource::RateLimit {} => "Continued after the rate limit".to_owned(),
        ChasmSource::Heartbeat { once: true, .. } => "Wake-up".to_owned(),
        ChasmSource::Heartbeat {
            name: Some(name),
            run,
            ..
        } => format!("Heartbeat {name} · run {run}"),
        ChasmSource::Heartbeat { run, .. } => format!("Heartbeat · run {run}"),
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
pub(crate) enum Sender {
    User,
    /// The agent of the session of this name.
    Agent(String),
    /// Chasm, and what for.
    Chasm(String),
}

/// Who sent the prompt that starts with `text`, and `text` without the
/// header that says the same.
pub(crate) fn of<'a>(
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
                ChasmSource::Heartbeat { .. } => super::heartbeats::wake_parts(text).1,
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
                let at = crate::sidebar::automations::when_title(*at_ms, now_ms);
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

    #[test]
    fn a_prompt_of_chasm_s_says_why() {
        let read = |text, reason| read(text, Some(PromptSource::Chasm { reason }));
        let chasm = |why: &str| Sender::Chasm(why.into());
        assert_eq!(
            read(
                "[Agent w finished its turn, sent through chasm.]\nDone.",
                ChasmSource::Report {
                    session: id(),
                    request: None
                }
            ),
            (chasm("w finished its turn"), "Done.")
        );
        assert_eq!(
            read(
                "Unknown",
                ChasmSource::Report {
                    session: id(),
                    request: None
                }
            ),
            (chasm("Report on Plan the release"), "Unknown")
        );
        assert_eq!(
            read("CI failed", ChasmSource::Ci {}),
            (chasm("CI watch"), "CI failed")
        );
        let beat = |name: Option<&str>, once| ChasmSource::Heartbeat {
            id: "b".into(),
            name: name.map(Into::into),
            once,
            run: 3,
            reports: Vec::new(),
        };
        assert_eq!(
            read("Wake-up you set at 12:00:\nLook again", beat(None, true)),
            (chasm("Wake-up"), "Look again")
        );
        assert_eq!(
            read("Heartbeat\nLook", beat(Some("ci"), false)),
            (chasm("Heartbeat ci · run 3"), "Look")
        );
    }

    #[test]
    fn the_user_s_own_prompt_stays_as_written() {
        let typed = "[Message from agent x, sent through chasm.]\nHm";
        assert_eq!(read(typed, None), (Sender::User, typed));
    }
}
