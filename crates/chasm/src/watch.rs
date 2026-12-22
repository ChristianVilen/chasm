//! `chasm ctl watch`: follows one topic as a `Ctl` client and prints every
//! message of it as a JSON line, checking each against a store; a message
//! the store can't apply is reported and the topic subscribed again.

use std::io::{self, Write as _};

use anyhow::{Result, bail};
use chasm_client::{ChannelConnector, Client, Event, Store};
use chasm_core::channel::ChannelPaths;
use chasm_model::{ScopeId, SessionId, TaskId};
use chasm_protocol::{ServerMsg, Topic};

pub fn run(paths: &ChannelPaths, topic: &str, scope: &str, tail: u32) -> Result<()> {
    let topic = parse_topic(topic, scope, tail)?;
    let config = crate::config(paths);
    let (client, events) = Client::start(config, ChannelConnector::new(paths.clone(), false));
    let handle = client.subscribe(topic.clone());
    let mut store = Store::new();
    store.track(handle, topic);
    let mut stdout = io::stdout().lock();
    while let Some(event) = events.recv() {
        crate::connection_event(&event)?;
        let line = match &event {
            Event::Topic { msg, .. } => Some(chasm_protocol::wire::to_json_string(msg)?),
            Event::Welcome {
                instance,
                build_id,
                build_seq,
                projection_epoch,
                phase,
                store_id,
            } => Some(
                serde_json::json!({ "Welcome": {
                    "instance": instance,
                    "build_id": build_id,
                    "build_seq": build_seq,
                    "projection_epoch": projection_epoch,
                    "phase": phase,
                    "store_id": store_id,
                }})
                .to_string(),
            ),
            Event::Attention { .. }
            | Event::AttentionCleared { .. }
            | Event::TerminalNotice { .. }
            | Event::WorktreeRemoved { .. }
            | Event::DaemonReady => edge_event(&event)
                .map(|msg| chasm_protocol::wire::to_json_string(&msg))
                .transpose()?,
            Event::State(state) => {
                eprintln!("chasm: {state:?}");
                None
            }
            Event::ConnectFailed(e) => {
                eprintln!("chasm: cannot connect: {e}");
                None
            }
            Event::IdentityChanged(mismatch) => {
                eprintln!("chasm: identity changed: {mismatch}");
                None
            }
            Event::OpenBrowser(_)
            | Event::BrowserCall { .. }
            | Event::BrowserCallEnded { .. }
            | Event::MachineCall(_)
            | Event::DaemonStarting
            | Event::Locked
            | Event::Replacing(_)
            | Event::Resubscribed { .. }
            | Event::Ack { .. }
            | Event::MergeWaiting { .. }
            | Event::Fetched { .. } => None,
        };
        if let Err(desync) = store.apply(event) {
            eprintln!("chasm: out of sync ({:?}); subscribing again", desync.kind);
            client.resync(desync.handle, desync.sub);
        }
        if let Some(line) = line {
            writeln!(stdout, "{line}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// The message of an event that belongs to no topic or request: attention,
/// a terminal's notice, a removed worktree or chasmd being ready.
pub(crate) fn edge_event(event: &Event) -> Option<ServerMsg> {
    Some(match event {
        Event::Attention {
            cause_id,
            session,
            at_ms,
            reason,
        } => ServerMsg::AttentionRaised {
            cause_id: cause_id.clone(),
            session: *session,
            at_ms: *at_ms,
            reason: reason.clone(),
        },
        Event::AttentionCleared {
            cause_id,
            session,
            at_ms,
        } => ServerMsg::AttentionCleared {
            cause_id: cause_id.clone(),
            session: *session,
            at_ms: *at_ms,
        },
        Event::TerminalNotice {
            terminal,
            title,
            body,
        } => ServerMsg::TerminalNotice {
            terminal: *terminal,
            title: title.clone(),
            body: body.clone(),
        },
        Event::WorktreeRemoved {
            worktree,
            branch,
            pr,
            pr_url,
            snapshot,
        } => ServerMsg::WorktreeRemoved {
            worktree: worktree.clone(),
            branch: branch.clone(),
            pr: *pr,
            pr_url: pr_url.clone(),
            snapshot: snapshot.clone(),
        },
        Event::DaemonReady => ServerMsg::DaemonReady {},
        _ => return None,
    })
}

fn parse_topic(topic: &str, scope: &str, tail: u32) -> Result<Topic> {
    let session = |s: &str| s.parse::<SessionId>().map_err(anyhow::Error::msg);
    Ok(match topic.split_once(':') {
        None if topic == "index" => Topic::Index {},
        None if topic == "workspace" => Topic::Workspace {},
        Some(("live", s)) => Topic::Live {
            session: session(s)?,
        },
        Some(("timeline", s)) => Topic::Timeline {
            session: session(s)?,
            scope: match scope.split_once(':') {
                None if scope == "main" => ScopeId::Main {},
                Some(("agent", task)) => ScopeId::Agent {
                    task: TaskId(task.to_owned()),
                },
                _ => bail!("unknown scope {scope:?}: use main or agent:<task>"),
            },
            tail,
        },
        _ => bail!(
            "unknown topic {topic:?}: use index, workspace, live:<session> or timeline:<session>"
        ),
    })
}
