//! The reports chasm sends an agent on the agents it prompted
//! ([`ChasmSource::Report`]): a turn that finished, failed or waits on
//! the user, or a worktree merged. A long one folds into a card that says
//! who and what happened, with the gist of what it says, as a subagent's
//! report does; a short one stays a plain bubble. The user's prompts and
//! the prompts other agents send are never folded so.
//!
//! Folded, the card's body is hidden from find's highlights, but its text
//! is searched: going to a match in it opens the card. Copy copies the
//! whole report whichever way it shows.

use chasm_model::{ChasmSource, PromptSource, RequestId, SessionId};

use super::subagent_cards::gist;

/// The most lines, and bytes, a report's body has and still shows whole.
const SHORT_LINES: usize = 4;
const SHORT_BYTES: usize = 600;

/// What happened to the agent a report is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum What {
    Finished,
    Failed,
    Waiting,
    Merged,
}

/// A report chasm sent, read from its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentReport<'a> {
    pub what: What,
    /// "worker-a finished its turn", "worker-a merged its worktree".
    pub head: String,
    /// What it says under its header line.
    pub body: &'a str,
    /// The first of what it says, on one line.
    pub gist: String,
}

impl<'a> AgentReport<'a> {
    /// Prompt `text` from `source` as a report that folds: one chasm sent
    /// on another agent whose body is too long to read at a glance.
    pub(crate) fn folding(text: &'a str, source: Option<&PromptSource>) -> Option<Self> {
        let Some(PromptSource::Chasm {
            reason: ChasmSource::Report { .. },
        }) = source
        else {
            return None;
        };
        let report = Self::parse(text)?;
        let (_, whole) = gist(report.body);
        let long = report.body.lines().count() > SHORT_LINES || report.body.len() > SHORT_BYTES;
        (!whole && long).then_some(report)
    }

    /// Report `text` by its header, `[Agent <name> <what>, sent through
    /// chasm.]`.
    pub(crate) fn parse(text: &'a str) -> Option<Self> {
        let text = text.trim_start();
        let (line, body) = text.split_once('\n').unwrap_or((text, ""));
        let inner = (line.trim_end())
            .strip_prefix("[Agent ")?
            .strip_suffix(", sent through chasm.]")?;
        let (what, name, suffix) = [
            (What::Finished, " finished its turn"),
            (What::Failed, "'s turn failed"),
            (What::Waiting, " is waiting for the user"),
            (What::Waiting, " asked a question"),
            // How reports kept in older chats say it.
            (What::Waiting, " needs you"),
            (What::Merged, " merged its worktree"),
        ]
        .into_iter()
        .find_map(|(what, end)| Some((what, inner.strip_suffix(end)?, end)))?;
        // A merge's report names its agent with the start of its ID.
        let name = match what {
            What::Merged => name
                .rsplit_once(" (")
                .filter(|(_, id)| id.ends_with(')'))
                .map_or(name, |(name, _)| name),
            _ => name,
        };
        let head = match (what, suffix) {
            (What::Finished, _) => format!("{name} finished its turn"),
            (What::Failed, _) => format!("{name}'s turn failed"),
            (What::Waiting, " asked a question") => format!("{name} asked a question"),
            (What::Waiting, _) => format!("{name} is waiting for the user"),
            (What::Merged, _) => format!("{name} merged its worktree"),
        };
        let body = body.trim();
        Some(Self {
            what,
            head,
            body,
            gist: gist(body).0,
        })
    }
}

/// The session and the request a report on one that waits is about, if it
/// says which.
pub(super) fn on_request(source: Option<&PromptSource>) -> Option<(SessionId, &RequestId)> {
    match source? {
        PromptSource::Chasm {
            reason:
                ChasmSource::Report {
                    session,
                    request: Some(request),
                },
        } => Some((*session, request)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report() -> PromptSource {
        PromptSource::Chasm {
            reason: ChasmSource::Report {
                session: "01JEB6Q8Z3M4N5P6Q7R8S9T001".parse::<SessionId>().unwrap(),
                request: None,
            },
        }
    }

    fn long(head: &str) -> String {
        format!(
            "{head}\n\nAdded the retry and its tests.\n\n## Changes\n\n\
             - a\n- b\n- c\n\nRan the suite 30 times."
        )
    }

    #[test]
    fn reads_each_kind_of_report_by_its_header() {
        let cases = [
            (
                "[Agent worker-a finished its turn, sent through chasm.]",
                What::Finished,
                "worker-a finished its turn",
            ),
            (
                "[Agent worker-a's turn failed, sent through chasm.]",
                What::Failed,
                "worker-a's turn failed",
            ),
            (
                "[Agent worker-a is waiting for the user, sent through chasm.]",
                What::Waiting,
                "worker-a is waiting for the user",
            ),
            (
                "[Agent worker-a asked a question, sent through chasm.]",
                What::Waiting,
                "worker-a asked a question",
            ),
            (
                "[Agent worker-a needs you, sent through chasm.]",
                What::Waiting,
                "worker-a is waiting for the user",
            ),
            (
                "[Agent worker-a (01M9JANFQK) merged its worktree, sent through chasm.]",
                What::Merged,
                "worker-a merged its worktree",
            ),
        ];
        for (header, what, head) in cases {
            let text = long(header);
            let report = AgentReport::parse(&text).unwrap();
            assert_eq!((report.what, report.head.as_str()), (what, head));
            assert!(report.body.starts_with("Added the retry"));
            assert_eq!(report.gist, "Added the retry and its tests.");
        }
    }

    #[test]
    fn only_a_long_report_from_chasm_folds() {
        let text = long("[Agent w finished its turn, sent through chasm.]");
        assert!(AgentReport::folding(&text, Some(&report())).is_some());
        // The user's prompt, another agent's and a wake-up's never fold.
        let agent = PromptSource::Agent {
            session: "01JEB6Q8Z3M4N5P6Q7R8S9T001".parse::<SessionId>().unwrap(),
            no_report: false,
        };
        let ci = PromptSource::Chasm {
            reason: ChasmSource::Ci {},
        };
        for source in [None, Some(&agent), Some(&ci)] {
            assert_eq!(AgentReport::folding(&text, source), None);
        }
        // A short report reads whole.
        let short = "[Agent w is waiting for the user, sent through chasm.]\n\n\
                     It waits on approval to run Bash. The user sees this in that agent's chat \
                     and can answer there. Don't ask them again, or answer for them \
                     unless they told you to. Look with: chasm agent read 01M9";
        assert_eq!(AgentReport::folding(short, Some(&report())), None);
        let failed = "[Agent w's turn failed, sent through chasm.]\n\n\
                      boom\n\nLook with: chasm agent read 01M9";
        assert_eq!(AgentReport::folding(failed, Some(&report())), None);
        // Text that only looks like one isn't read as a report.
        assert_eq!(AgentReport::parse("[Agent w did a thing]\n\nhi"), None);
        assert_eq!(AgentReport::parse("hello"), None);
    }
}
