//! Outbound ACP messages. The scheduler can reconstruct each pending write
//! from the run and its replayed state, including its outbox and JSON-RPC IDs.

use chasm_acp::wire::{self, Id};
use chasm_model::{
    ActionId, AlwaysOffer, Handshake, LiveState, PromptContent, Question, Request, RunHandshake,
};
use chasm_protocol::QuestionAnswer;
use serde_json::{Map, Value};

use super::{Next, Reply, RunCtx, rpc_id};

/// A session/prompt response ends a turn.
pub(super) fn sync_markers() -> Vec<String> {
    vec![r#""stopReason""#.to_owned()]
}

/// Customize initialize (no stage) or session open (the stage that permits it).
pub(super) fn handshake(
    run: &RunCtx<'_>,
    live: &LiveState,
    valid_id: impl Fn(&str) -> bool,
    customize: impl FnOnce(Option<&Handshake>, &mut Value),
) -> Next {
    let stage = match &live.handshake {
        Some(RunHandshake { run: r, stage }) if *r == run.run => Some(stage),
        _ => None,
    };
    let (step, mut message) = match stage {
        // A session ID chasm can't write back fails the run, rather than
        // every prompt sent to it.
        Some(Handshake::Ready { session }) if !valid_id(session) => {
            return Next::Failed;
        }
        Some(Handshake::Ready { .. }) => return Next::Ready,
        Some(Handshake::Failed {}) => return Next::Failed,
        None => {
            let intent = intent("initialize", run);
            let id = Id::Str(rpc_id(&intent));
            let msg = wire::initialize(id, "chasm", env!("CARGO_PKG_VERSION"));
            (intent, msg)
        }
        Some(Handshake::Initialized { .. } | Handshake::Configured { .. }) => {
            let intent = super::open_intent(run.session, run.run);
            let id = Id::Str(rpc_id(&intent));
            let msg = match run.resume {
                // Until the fork's agent names a session of its own.
                Some(session) if run.fork_at.is_some() && live.provider_session.is_none() => {
                    wire::fork_session(id, session, run.cwd)
                }
                Some(session) => wire::resume_session(id, session, run.cwd),
                None => wire::new_session(id, run.cwd),
            };
            (intent, msg)
        }
    };
    if let wire::Message::Request { params, .. } = &mut message {
        customize(stage, params);
    }
    Next::Write {
        intent: step,
        payload: message.to_line(),
    }
}

/// The handshake step `step` of `run`.
fn intent(step: &str, run: &RunCtx<'_>) -> String {
    format!("{step}:{}:{}", run.session, run.run)
}

pub(super) fn prompt(
    intent: &str,
    action: ActionId,
    content: &[PromptContent],
    session: Option<&str>,
) -> Option<Vec<u8>> {
    Some(prompt_message(intent, action, content, session?).to_line())
}

pub(super) fn prompt_message(
    intent: &str,
    action: ActionId,
    content: &[PromptContent],
    session: &str,
) -> wire::Message {
    let id = Id::Str(rpc_id(intent));
    let blocks = content
        .iter()
        .map(|part| match part {
            PromptContent::Text(text) => wire::text_block(text),
            PromptContent::Image { media_type, data } => wire::image_block(media_type, data),
        })
        .collect();
    wire::prompt_blocks(id, session, blocks, Some(action))
}

pub(super) fn cancel(session: Option<&str>) -> Option<Vec<u8>> {
    Some(wire::cancel(session?).to_line())
}

pub(super) fn reply(
    provider: &str,
    req: &Request,
    reply: Reply<'_>,
    form: impl FnOnce(&[Question], &[QuestionAnswer]) -> Option<Map<String, Value>>,
) -> Option<Vec<u8>> {
    let id = Id::from_provider(provider);
    let msg = match (req, reply) {
        (_, Reply::Refuse) => {
            let method = match req {
                Request::Unsupported { subtype, .. } => subtype.as_str(),
                _ => "this request",
            };
            wire::error(
                id,
                wire::METHOD_NOT_FOUND,
                &format!("chasm doesn't serve {method}"),
            )
        }
        (Request::Approval { options, .. }, Reply::Approve { .. }) => {
            wire::permission_selected(id, options.as_ref()?.allow.as_deref()?)
        }
        (
            Request::Approval { .. },
            Reply::ApproveAlways {
                offer: AlwaysOffer::Option { option_id, .. },
                ..
            },
        ) => wire::permission_selected(id, option_id),
        // ACP's rejection takes no reason.
        (Request::Approval { options, .. }, Reply::Deny { .. }) => {
            match options.as_ref().and_then(|o| o.reject.as_deref()) {
                Some(reject) => wire::permission_selected(id, reject),
                None => wire::permission_cancelled(id),
            }
        }
        (Request::Question { .. }, Reply::Deny { .. }) => wire::elicitation_decline(id),
        (Request::Question { .. }, Reply::Answer { questions, answers }) => {
            wire::elicitation_accept(id, form(questions, answers)?)
        }
        _ => return None,
    };
    Some(msg.to_line())
}
