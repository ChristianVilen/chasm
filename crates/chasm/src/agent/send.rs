//! Prompt reading, sending, interrupting, and request-answering for `chasm agent`.

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chasm_model::{ActionId, RequestId, SessionId, TurnState};
use chasm_protocol::{ActResult, Action, QuestionAnswer, Rejection, SendMode};

use super::address::Agent;
use super::digest;
use super::wait::{self, Outcome};
use super::{Ctx, Wait, deadline, me, rejection};

/// The prompt: `text`, else `file`'s content, else stdin.
pub(super) fn prompt(text: Option<String>, file: Option<PathBuf>) -> Result<String> {
    let text = match (text, file) {
        (Some(text), _) => text,
        (None, Some(file)) => std::fs::read_to_string(&file)
            .with_context(|| format!("cannot read {}", file.display()))?,
        (None, None) => {
            use std::io::IsTerminal as _;
            if std::io::stdin().is_terminal() {
                bail!("give the prompt as an argument, with --file, or on stdin");
            }
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            text
        }
    };
    if text.trim().is_empty() {
        bail!("the prompt is empty: give it as an argument, with --file, or on stdin");
    }
    Ok(text)
}

/// Sends `text` to `agent`, then with `--wait` waits for the turn it
/// starts and prints the digest. From another agent, the turn that takes
/// it is reported back when the sender started `agent`, or with `report`.
#[allow(clippy::too_many_arguments)]
pub(super) fn send(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    text: &str,
    mode: SendMode,
    report: bool,
    wait: &Wait,
    json: bool,
) -> Result<ExitCode> {
    let report = report || (me().is_some() && agent.summary.parent == me());
    send_as(
        ctx,
        agent,
        text,
        mode,
        wait,
        json,
        None,
        Sent::Reported(report),
    )
}

/// How a prompt from another agent names its sender, and whether the turn
/// that takes it is reported back.
#[derive(Clone, Copy)]
pub(super) enum Sent {
    /// From the sender, reported back to it if `true`.
    Reported(bool),
    /// The first prompt of a session started with `--detach`: it names its
    /// sender only in its text, so its turn is reported to nobody.
    Detached,
}

/// [`send`], whose `--json` output also has `started`, the start `new`
/// chose, as `start`, and whose prompt is `sent` as given.
#[allow(clippy::too_many_arguments)]
pub(super) fn send_as(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    text: &str,
    mode: SendMode,
    wait: &Wait,
    json: bool,
    started: Option<serde_json::Value>,
    sent_as: Sent,
) -> Result<ExitCode> {
    let json = match json {
        true => Some(started.unwrap_or(serde_json::Value::Null)),
        false => None,
    };
    if me() == Some(agent.id()) {
        bail!("{} is you", agent.address);
    }
    let (text, from) = sender_text(ctx, text, matches!(sent_as, Sent::Detached));
    let live = ctx.live(agent.id())?;
    let running = matches!(live.state.turn, TurnState::Running { .. });
    let ahead = live.queued.len();
    let id = chasm_client::new_action_id();
    // Followed before sending, so the turn the prompt starts can't be
    // missed.
    let watch = wait
        .wait
        .then(|| wait::Watch::follow_send(&mut ctx.chasmd, agent.id(), id).after(&live));
    // A prompt that waits behind a running turn can't start its own for a
    // while; otherwise it is confirmed started.
    let start = (!wait.wait && !running).then(|| {
        let watch = wait::Watch::follow_send(&mut ctx.chasmd, agent.id(), id).after(&live);
        match digest::State::of(agent) {
            digest::State::Failed => watch.after_failure(&live),
            _ => watch,
        }
    });
    let action = Action::Send {
        session: agent.id(),
        text,
        attachments: Vec::new(),
        mode,
        consumes_draft_rev: None,
        from,
        no_report: matches!(sent_as, Sent::Reported(false)),
    };
    match ctx.chasmd.act_with_id(id, action)? {
        ActResult::Done { .. } => {}
        ActResult::Rejected { reason } => bail!("{}", rejection(&reason)),
    }
    if let Some(watch) = start {
        confirm_start(ctx, agent, watch)?;
    }
    let (result, line) = sent(&agent.address, mode, running, ahead);
    report_sent(ctx, agent, id, (result, &line), watch, wait, json)
}

/// `text` with the header that names the agent sending it, if one does,
/// and the session it is sent `from`: `None` for a `detached` prompt.
pub(super) fn sender_text(
    ctx: &Ctx<'_>,
    text: &str,
    detached: bool,
) -> (String, Option<SessionId>) {
    match (me(), detached) {
        (Some(me), false) => {
            let header = chasm_model::agent_message_header(&ctx.agents.name(me));
            (header + text, Some(me))
        }
        (Some(me), true) => {
            let header = chasm_model::detached_message_header(&ctx.agents.name(me));
            (header + text, None)
        }
        (None, _) => (text.to_owned(), None),
    }
}

/// What `send` tells of a prompt sent to the agent at `address` in `mode`,
/// with its turn `running` and `ahead` prompts queued before it: its
/// `--json` result, and the line it prints.
fn sent(address: &str, mode: SendMode, running: bool, ahead: usize) -> (&'static str, String) {
    match (mode, running, ahead) {
        (SendMode::Steer, true, _) => (
            "steered",
            format!("steered into {address}'s running turn: it sees it once its current step ends"),
        ),
        (_, false, 0) => ("sent", format!("sent: {address} started a turn for it")),
        (_, _, ahead) => (
            "queued",
            format!("queued until {address}'s turn ends ({ahead} ahead): it hasn't seen it yet"),
        ),
    }
}

/// How long a prompt may take to start its turn before `send` and `new`
/// give up on it.
const START_WAIT: Duration = Duration::from_secs(60);

/// Returns once the prompt sent to `agent` has started its turn; an
/// error says why it can't.
pub(super) fn confirm_start(ctx: &mut Ctx<'_>, agent: &Agent, watch: wait::Watch) -> Result<()> {
    let reason = match wait::started(ctx, &watch, deadline(START_WAIT)?)? {
        Some(Ok(())) => return Ok(()),
        Some(Err(reason)) => reason,
        None => {
            ctx.refresh()?;
            let state = digest::State::of(&ctx.agent(agent.id())?);
            format!("it is still {}", state.as_str())
        }
    };
    bail!("{} did not start its turn: {reason}", agent.address)
}

/// Reports the prompt `id` sent to `agent` as `sent`, its `--json`
/// result and the line printed otherwise, after waiting for its turn with
/// `watch`, if the command waits.
/// `json` is `Some` for `--json`, holding the start `new` chose, or
/// `null` for none, which it prints as `start`.
pub(super) fn report_sent(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    id: ActionId,
    (result, sent): (&str, &str),
    watch: Option<wait::Watch>,
    wait: &Wait,
    json: Option<serde_json::Value>,
) -> Result<ExitCode> {
    let Some(watch) = watch else {
        match json {
            Some(start) => {
                let mut out = serde_json::json!({
                    "agent": agent.address,
                    "session": agent.id(),
                    "result": result,
                    "action_id": id,
                });
                if !start.is_null() {
                    out["start"] = start;
                }
                println!("{out}");
            }
            None => println!("{sent}"),
        }
        return Ok(ExitCode::SUCCESS);
    };
    if json.is_none() {
        println!("{sent}");
    }
    let mut inbox = me().map(|me| wait::Inbox::follow(&mut ctx.chasmd, me));
    let (outcomes, arrived) = wait::until(
        ctx,
        &[watch],
        false,
        inbox.as_mut(),
        deadline(wait.timeout)?,
    )?;
    ctx.refresh()?;
    if let Some(arrived) = arrived {
        let line = wait::arrived_line(&ctx.agents, arrived);
        match json {
            Some(_) => println!(
                "{}",
                serde_json::json!({"outcome": "message", "line": line})
            ),
            None => println!("{line}"),
        }
        return Ok(ExitCode::from(wait::MESSAGE_EXIT));
    }
    let outcome = outcomes[0];
    let agent = ctx.agent(agent.id())?;
    let Some(start) = json else {
        if outcome == Outcome::Timeout {
            println!(
                "timed out waiting; still {}",
                digest::State::of(&agent).as_str()
            );
        }
        ctx.print_digest(&agent, digest::Shown::LATEST, false)?;
        return Ok(outcome.exit_code());
    };
    let mut digest = ctx.digest_json(&agent, 1)?;
    if !start.is_null() {
        digest["start"] = start;
    }
    println!("{digest}");
    Ok(outcome.exit_code())
}

/// Interrupts the agent's running turn, if one runs; whether one did.
pub(super) fn interrupt_turn(ctx: &mut Ctx<'_>, agent: &Agent) -> Result<bool> {
    let live = ctx.live(agent.id())?;
    let TurnState::Running { turn, .. } = live.state.turn else {
        return Ok(false);
    };
    match ctx.chasmd.act(Action::Interrupt {
        session: agent.id(),
        turn,
    })? {
        ActResult::Done { .. } => Ok(true),
        ActResult::Rejected {
            reason: Rejection::NotCurrentTurn {},
        } => Ok(false),
        ActResult::Rejected { reason } => bail!("{}", rejection(&reason)),
    }
}

/// How long an interrupted turn may take to end.
pub(super) const SETTLE_WAIT: Duration = Duration::from_secs(30);

/// Interrupts the running turn, if any, and waits until it has ended.
pub(super) fn interrupt_and_settle(ctx: &mut Ctx<'_>, agent: &Agent) -> Result<()> {
    if !interrupt_turn(ctx, agent)? {
        return Ok(());
    }
    let deadline = Instant::now() + SETTLE_WAIT;
    while matches!(ctx.live(agent.id())?.state.turn, TurnState::Running { .. }) {
        if Instant::now() >= deadline {
            bail!("the interrupted turn of {} hasn't ended", agent.address);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// What `chasm agent answer` or `approve` can target, numbered as `read` prints
/// them: blocking open requests first, then unanswered inline questions.
pub(super) enum AnswerTarget {
    Request(RequestId, chasm_model::Request),
    Inline(chasm_model::PendingQuestion),
}

/// The open request or inline question `n` (from 1), or the only one.
pub(super) fn answer_target(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    n: Option<usize>,
) -> Result<AnswerTarget> {
    let live = ctx.live(agent.id())?;
    let requests = &live.state.open_requests;
    let inline = live.open_pending_questions();
    let total = requests.len() + inline.len();
    let index = match (n, total) {
        (_, 0) => bail!("{} isn't waiting on anything", agent.address),
        (None, 1) => 0,
        (None, k) => bail!(
            "{} has {k} open requests; pick one with --request (see `chasm agent read {}`)",
            agent.address,
            agent.address
        ),
        (Some(n), k) if n == 0 || n > k => bail!("no request {n}; {} has {k}", agent.address),
        (Some(n), _) => n - 1,
    };
    Ok(match requests.get(index) {
        Some(open) => AnswerTarget::Request(open.id.clone(), open.req.clone()),
        None => AnswerTarget::Inline(inline[index - requests.len()].clone()),
    })
}

/// Resolves the choice for a single inline question: option number (from 1),
/// case-insensitive option label, or free text.
pub(super) fn inline_answer(
    question: &chasm_model::PendingQuestion,
    choices: &[String],
) -> Result<String> {
    if choices.len() != 1 {
        bail!(
            "1 question asked, {} answers given: give one answer",
            choices.len()
        );
    }
    let choice = choices[0].trim();
    if choice.is_empty() {
        bail!("the answer is empty");
    }
    if let Ok(n) = choice.parse::<usize>()
        && let Some(label) = n.checked_sub(1).and_then(|i| question.options.get(i))
    {
        return Ok(label.clone());
    }
    if let Some(label) = question
        .options
        .iter()
        .find(|o| o.eq_ignore_ascii_case(choice))
    {
        return Ok(label.clone());
    }
    Ok(choice.to_owned())
}

/// The open request `n` (from 1), or the only one.
pub(super) fn open_request(
    ctx: &mut Ctx<'_>,
    agent: &Agent,
    n: Option<usize>,
) -> Result<(RequestId, chasm_model::Request)> {
    let live = ctx.live(agent.id())?;
    let requests = &live.state.open_requests;
    let found = match (n, requests.len()) {
        (_, 0) => bail!("{} isn't waiting on anything", agent.address),
        (None, 1) => &requests[0],
        (None, k) => bail!(
            "{} has {k} open requests; pick one with --request (see `chasm agent read {}`)",
            agent.address,
            agent.address
        ),
        (Some(n), k) if n == 0 || n > k => bail!("no request {n}; {} has {k}", agent.address),
        (Some(n), _) => &requests[n - 1],
    };
    Ok((found.id.clone(), found.req.clone()))
}

/// How long an answered request may take to close.
const CLOSE_WAIT: Duration = Duration::from_secs(10);

/// Waits until the agent no longer holds request `id`, so a `wait` right
/// after an answer doesn't stop on it; gives up quietly after
/// [`CLOSE_WAIT`].
pub(super) fn closed(ctx: &mut Ctx<'_>, agent: &Agent, id: &RequestId) -> Result<()> {
    let deadline = Instant::now() + CLOSE_WAIT;
    while Instant::now() < deadline {
        let live = ctx.live(agent.id())?;
        if !live.state.open_requests.iter().any(|r| r.id == *id) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Each question's answer from its choice: option numbers or labels,
/// comma-separated for a multi-select, else free text.
pub(super) fn answers(
    questions: &[chasm_model::Question],
    choices: &[String],
) -> Result<Vec<QuestionAnswer>> {
    if choices.len() != questions.len() {
        bail!(
            "{} questions asked, {} answers given: one per question, in order",
            questions.len(),
            choices.len()
        );
    }
    let mut out = Vec::new();
    for (question, choice) in questions.iter().zip(choices) {
        let pick = |part: &str| -> Option<String> {
            let part = part.trim();
            if let Ok(n) = part.parse::<usize>() {
                return question
                    .options
                    .get(n.checked_sub(1)?)
                    .map(|o| o.label.clone());
            }
            question
                .options
                .iter()
                .find(|o| o.label.eq_ignore_ascii_case(part))
                .map(|o| o.label.clone())
        };
        let parts: Vec<&str> = match question.multi_select {
            true => choice.split(',').collect(),
            false => vec![choice.as_str()],
        };
        let labels: Option<Vec<String>> = parts.iter().map(|p| pick(p)).collect();
        out.push(match labels {
            Some(labels) => QuestionAnswer {
                question: question.question.clone(),
                labels,
                text: None,
            },
            None => QuestionAnswer {
                question: question.question.clone(),
                labels: Vec::new(),
                text: Some(choice.clone()),
            },
        });
    }
    Ok(out)
}
