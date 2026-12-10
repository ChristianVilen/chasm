//! A stand-in for agy's driver in debug builds, so the app's agy states
//! can be shown with the fake agents of `scripts/demo-app`: Claude's
//! driver, whose agent is fake-claude, with what agy reports differently:
//! a stdout line `{"chasm_demo": …}` stands for what agy reports that
//! Claude can't ([`Demo`]).
//!
//! [`DEMO_AGY_ENV`] turns it on, and says what agy's install looks like:
//! `ready`, `missing` or `old`. Any other value leaves agy's own driver.

use chasm_model::PromptContent;
use std::collections::BTreeMap;
use std::path::Path;

use chasm_model::{
    ActionId, CanonicalEvent, Handshake, RawJson, Request, RequestId, RunEvidence, RunMapper,
    RunOutcome, RunSeq, TaskId, TurnCause, TurnOutcome,
};
use chasm_protocol::Availability;
use rusqlite::Connection;
use serde::Deserialize;

use super::claude::Claude;
use super::{HarnessDriver, Launch, Reply};
use crate::Shared;
use crate::resume::Check;
use crate::source::RunSource;

pub const DEMO_AGY_ENV: &str = "CHASM_DEMO_AGY";

/// agy's availability as [`DEMO_AGY_ENV`] sets it, if it is set.
pub(crate) fn availability() -> Option<Availability> {
    if !cfg!(debug_assertions) {
        return None;
    }
    Some(match std::env::var(DEMO_AGY_ENV).ok()?.as_str() {
        "ready" => Availability::Ready {},
        "missing" => Availability::Missing {},
        "old" => Availability::TooOld {
            version: "1.4.2".into(),
            minimum: "1.5.5".into(),
        },
        _ => return None,
    })
}

pub(crate) struct DemoAgy;

/// What a `{"chasm_demo": …}` line reports.
#[derive(Deserialize)]
enum Demo {
    /// The turn's end, next, is agy's signed-out error.
    SignedOut,
    /// agy asked for `method`, which chasm refused unseen.
    Refused { method: String },
}

#[derive(Deserialize)]
struct DemoLine {
    chasm_demo: Demo,
}

struct Mapper {
    run: RunSeq,
    inner: Box<dyn RunMapper>,
    signed_out: bool,
    refused: u32,
}

impl RunMapper for Mapper {
    fn evidence(&mut self, ev: RunEvidence<'_>) -> Vec<CanonicalEvent> {
        if let RunEvidence::Out { line, .. } = ev
            && let Ok(demo) = serde_json::from_slice::<DemoLine>(line)
        {
            return match demo.chasm_demo {
                Demo::SignedOut => {
                    self.signed_out = true;
                    Vec::new()
                }
                Demo::Refused { method } => {
                    self.refused += 1;
                    let id = RequestId {
                        run: self.run,
                        provider: format!("refused-{}", self.refused),
                    };
                    let raw = serde_json::value::to_raw_value(&serde_json::json!({
                        "jsonrpc": "2.0",
                        "method": method,
                    }))
                    .expect("JSON");
                    vec![
                        CanonicalEvent::RequestOpened {
                            id: id.clone(),
                            req: Request::Unsupported {
                                subtype: method,
                                raw: RawJson(raw),
                            },
                        },
                        CanonicalEvent::RequestResolved {
                            id,
                            how: chasm_model::Resolution::Refused {},
                        },
                    ]
                }
            };
        }
        let mut events = Vec::new();
        for mut event in self.inner.evidence(ev) {
            if let CanonicalEvent::TurnEnded { outcome, .. } = &mut event
                && std::mem::take(&mut self.signed_out)
            {
                *outcome = TurnOutcome::SignedOut {}
            }
            // agy's handshake opens its session; Claude's init frame,
            // which names it, stands for that.
            let ready = match &event {
                CanonicalEvent::RunStarted {
                    provider_session: Some(session),
                    ..
                } => Some(CanonicalEvent::Handshake {
                    stage: Handshake::Ready {
                        session: session.clone(),
                    },
                }),
                _ => None,
            };
            events.push(event);
            events.extend(ready);
        }
        events
    }

    fn end(&mut self, outcome: RunOutcome) -> Vec<CanonicalEvent> {
        self.inner.end(outcome)
    }
}

impl HarnessDriver for DemoAgy {
    fn argv(
        &self,
        env: &BTreeMap<String, String>,
        data_dir: &Path,
        launch: Launch<'_>,
    ) -> Result<Vec<String>, String> {
        Claude.argv(env, data_dir, launch)
    }

    fn unavailable(&self, _env: &BTreeMap<String, String>) -> Option<String> {
        match availability()? {
            Availability::Ready {} => None,
            Availability::TooOld { version, minimum } => {
                Some(format!("agy {version} is older than {minimum}"))
            }
            Availability::Missing {} | Availability::NotBuilt {} => {
                Some("agy is not installed".to_owned())
            }
            Availability::Unavailable { reason } => Some(reason),
        }
    }

    fn inherits(&self, key: &str) -> bool {
        Claude.inherits(key)
    }

    fn sync_markers(&self) -> Vec<String> {
        Claude.sync_markers()
    }

    fn mapper(&self, run: RunSeq) -> Box<dyn RunMapper> {
        Box::new(Mapper {
            run,
            inner: Claude.mapper(run),
            signed_out: false,
            refused: 0,
        })
    }

    fn tool_output(&self, line: &[u8], id: &str) -> Option<String> {
        Claude.tool_output(line, id)
    }

    fn valid_native_id(&self, id: &str) -> bool {
        Claude.valid_native_id(id)
    }

    fn prompt(
        &self,
        intent: &str,
        action: ActionId,
        content: &[PromptContent],
        session: Option<&str>,
        harness_env: &BTreeMap<String, String>,
    ) -> Option<Vec<u8>> {
        Claude.prompt(intent, action, content, session, harness_env)
    }

    fn interrupt(
        &self,
        intent: &str,
        cause: &TurnCause,
        session: Option<&str>,
        turn: Option<&str>,
    ) -> Option<Vec<u8>> {
        Claude.interrupt(intent, cause, session, turn)
    }

    fn stop_task(&self, _: &str, _: &TaskId) -> Option<Vec<u8>> {
        None
    }

    fn probe_context(&self, _: &str) -> Option<Vec<u8>> {
        None
    }

    fn reply(&self, provider: &str, req: &Request, reply: Reply<'_>) -> Option<Vec<u8>> {
        match reply {
            // agy takes no reason with a denial.
            Reply::Deny { .. } => Claude.reply(provider, req, Reply::Deny { message: None }),
            reply => Claude.reply(provider, req, reply),
        }
    }

    fn resume_check(
        &self,
        shared: &Shared,
        session: &str,
        native: &str,
    ) -> Result<(Check, String, Option<u64>), String> {
        Claude.resume_check(shared, session, native)
    }

    fn capture(
        &self,
        db: &Connection,
        source: &dyn RunSource,
        session: &str,
        run: RunSeq,
        provider: Option<&str>,
    ) -> Result<(), String> {
        Claude.capture(db, source, session, run, provider)
    }

    fn captured(&self, db: &Connection, session: &str, run: &str) -> rusqlite::Result<bool> {
        Claude.captured(db, session, run)
    }
}
