use chasm_acp::{Route, wire::RpcError};
use chasm_model::{
    AgentInfo, CanonicalEvent as Event, ItemId, ProviderRetry, RateLimitInfo, RunSeq, RunTracker,
    TaskId, TaskKind, TaskState, TaskStatus, parse_time, preview,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub const CHILDREN: &str = "opencode/child-session-updates";
const CHILD: &str = "opencode/child-session";

pub fn capabilities(client: &mut Value) {
    client["_meta"][CHILDREN] = json!(true);
    client["session"]["compaction"] = json!({});
}

#[derive(Default)]
pub(super) struct Live {
    pub children_enabled: bool,
    children: HashMap<String, TaskState>,
    generation: u64,
    retry: Option<Value>,
    compacting: Option<String>,
    compacted: HashSet<String>,
    limited: bool,
}

fn id(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

impl Live {
    pub fn notification(
        &mut self,
        run: &RunTracker,
        method: &str,
        p: &Value,
        at_ms: i64,
        out: &mut Vec<Event>,
    ) -> Route {
        let update = &p["update"];
        if p["_meta"]["isReplay"] == true || update["_meta"]["isReplay"] == true {
            return Route::Consumed;
        }
        if method == "opencode/session/child_update" {
            return self.child(run, p, out).unwrap_or(Route::Consumed);
        }
        if method != "session/update" {
            return Route::Standard;
        }
        // Without negotiation OpenCode projects some child chunks onto
        // the root. They have no reliable end marker in that mode.
        if run.session().is_some_and(|s| p["sessionId"] != s)
            || update["_meta"].get(CHILD).is_some()
        {
            return Route::Consumed;
        }
        let meta = &update["_meta"];
        match update["sessionUpdate"].as_str() {
            Some("session_info_update") => {
                if let Some(retry) = meta.get("opencode/retry") {
                    self.retry(retry, at_ms, out)
                }
                if let Some(marker) = meta.get("opencode/compaction") {
                    self.compaction(marker, out)
                }
            }
            Some("compaction_update") => self.compaction(update, out),
            Some("compaction_summary_chunk") => {}
            _ => return Route::Standard,
        }
        Route::Consumed
    }

    fn compaction(&mut self, u: &Value, out: &mut Vec<Event>) {
        let Some(key) = id(&u["compactionId"]).or_else(|| id(&u["messageId"])) else {
            return;
        };
        if self.compacted.contains(key) {
            return;
        }
        let event = match u["status"].as_str() {
            Some("in_progress" | "started") => {
                if self.compacting.is_none() {
                    self.compacting = Some(key.to_owned());
                    out.push(Event::Compacting {});
                }
                return;
            }
            _ if self.compacting.as_deref().is_some_and(|s| s != key) => return,
            Some("completed") => Event::Compacted {
                pre_tokens: None,
                post_tokens: None,
            },
            Some("cancelled") => Event::CompactFailed {
                message: Some("Compaction cancelled".into()),
            },
            Some("failed") => Event::CompactFailed {
                message: u["error"]
                    .as_str()
                    .or_else(|| u["error"]["message"].as_str())
                    .map(str::to_owned),
            },
            _ => return,
        };
        self.compacting = None;
        self.compacted.insert(key.to_owned());
        out.push(event);
    }

    fn retry(&mut self, value: &Value, at_ms: i64, out: &mut Vec<Event>) {
        if value.is_null() {
            if self.retry.take().is_some() {
                out.push(Event::ProviderRetry { retry: None })
            }
            return;
        }
        if self.retry.as_ref() == Some(value) {
            return;
        }
        let Some(attempt) = value["attempt"].as_u64().filter(|n| *n > 0) else {
            return;
        };
        let error = &value["error"];
        let delay = value["nextRetryAt"]
            .as_str()
            .and_then(parse_time)
            .map(|t| t.saturating_sub(at_ms).max(0) as u64)
            .or_else(|| error["retryAfterMs"].as_u64());
        self.retry = Some(value.clone());
        out.push(Event::ProviderRetry {
            retry: Some(ProviderRetry {
                attempt: Some(attempt),
                delay_ms: delay,
                reason: id(&error["message"]).map(str::to_owned),
                max_attempts: None,
            }),
        });
    }

    pub fn prompt_finished(
        &mut self,
        result: Result<&Value, &RpcError>,
        at_ms: i64,
        out: &mut Vec<Event>,
    ) {
        // A cancelled prompt echoes the pending retry in its response.
        // The turn's end already settles it.
        self.retry = None;
        self.compacting = None;
        let data = result.err().and_then(|e| e.data.as_ref());
        if let Some(data) = data
            && data["service"] == "session"
            && data["status"] == 429
            && matches!(
                data["errorName"].as_str(),
                Some("provider.rate-limit" | "provider.quota")
            )
        {
            self.limited = true;
            out.push(Event::RateLimit {
                limit: RateLimitInfo {
                    status: "rejected".into(),
                    resets_at_ms: data["retryAfterMs"]
                        .as_i64()
                        .filter(|n| *n > 0)
                        .and_then(|n| at_ms.checked_add(n)),
                    windows: vec![],
                },
            });
        } else if self.limited
            && result.is_ok_and(|r| r["stopReason"] == "end_turn" && r["usage"].is_object())
        {
            self.limited = false;
            out.push(Event::RateLimit {
                limit: RateLimitInfo {
                    status: "allowed".into(),
                    resets_at_ms: None,
                    windows: vec![],
                },
            });
        }
    }

    pub fn request_scope(&self, run: &RunTracker, p: &Value) -> Option<chasm_model::ScopeId> {
        use chasm_model::ScopeId;
        if p.get("sessionId").is_some() && p["sessionId"] != run.session()? {
            return None;
        }
        let call = &p["toolCall"];
        let Some(meta) = call["_meta"].get(CHILD) else {
            return Some(ScopeId::Main {});
        };
        if p["sessionId"] != run.session()? {
            return None;
        }
        let child = id(&meta["id"])?;
        let task = self.children.get(child)?;
        let (prefix, _) = id(&call["toolCallId"])?.split_once(':')?;
        (prefix == child && task.status == TaskStatus::Running).then(|| ScopeId::Agent {
            task: task.id.clone(),
        })
    }

    fn start(
        &mut self,
        run: RunSeq,
        session: &str,
        parent: Option<TaskId>,
        title: &str,
    ) -> &mut TaskState {
        self.generation += 1;
        // A follow-up to a settled session starts a new task. Completed
        // reports are immutable and may refer back to an earlier run.
        let mut task = TaskState::started(
            TaskId(format!("opencode:{run}:{session}:{}", self.generation)),
            TaskKind::Subagent,
            title,
        );
        task.parent = parent;
        task.backgrounded = true;
        self.children.insert(session.to_owned(), task);
        self.children.get_mut(session).unwrap()
    }

    pub fn launch(
        &mut self,
        run: RunSeq,
        call: &Value,
        item: &ItemId,
        parent: Option<&TaskId>,
        out: &mut Vec<Event>,
    ) -> Option<TaskId> {
        let meta = &call["rawOutput"]["metadata"];
        if !self.children_enabled
            || call["name"] != "subagent"
            || call["status"] != "completed"
            || meta["status"] != "running"
        {
            return None;
        }
        let session = id(&meta["sessionID"])?;
        if self
            .children
            .get(session)
            .is_none_or(|t| t.item.is_some() && t.status != TaskStatus::Running)
        {
            self.start(
                run,
                session,
                parent.cloned(),
                id(&call["rawInput"]["description"]).unwrap_or("Subagent"),
            );
        }
        let task = self.children.get_mut(session)?;
        if task.parent.as_ref() != parent || task.item.is_some() {
            return None;
        }
        task.item = Some(item.clone());
        out.push(Event::SubagentInfo {
            id: item.clone(),
            agent: AgentInfo {
                background: true,
                agent_id: Some(session.to_owned()),
                launch_ack: Some(preview(&chasm_acp::update_output(call)).0.to_owned()),
                ..AgentInfo::default()
            },
        });
        out.push(Event::TaskUpdated { task: task.clone() });
        Some(task.id.clone())
    }

    fn child(&mut self, run: &RunTracker, p: &Value, out: &mut Vec<Event>) -> Option<Route> {
        let root = run.session()?;
        let session = id(&p["childSessionId"])?;
        let parent = id(&p["parentSessionId"])?;
        if !self.children_enabled
            || p["rootSessionId"] != root
            || session == root
            || parent == session
        {
            return None;
        }
        let parent = if parent == root {
            None
        } else {
            Some(self.children.get(parent)?.id.clone())
        };
        let existing = self.children.get(session);
        if existing.is_some_and(|t| t.parent != parent) {
            return None;
        }
        if p["type"] == "update" {
            let task = existing?;
            let update = &p["update"];
            // OpenCode prefixes projected tool IDs, including permission
            // requests, with the originating session.
            if task.status != TaskStatus::Running
                || update["toolCallId"]
                    .as_str()
                    .is_some_and(|s| s.split_once(':').map(|(prefix, _)| prefix) != Some(session))
                || id(&update["_meta"][CHILD]["id"]).is_some_and(|s| s != session)
            {
                return None;
            }
            return Some(Route::Child(task.id.clone()));
        }
        if p["type"] != "status" {
            return None;
        }
        let status = match p["status"].as_str()? {
            "created" | "running" => TaskStatus::Running,
            "completed" => TaskStatus::Completed,
            "failed" => TaskStatus::Failed,
            "interrupted" => TaskStatus::Stopped,
            _ => return None,
        };
        if status == TaskStatus::Running {
            if existing.is_none_or(|t| t.status != TaskStatus::Running) {
                let task = self.start(
                    run.seq,
                    session,
                    parent,
                    id(&p["title"]).unwrap_or("Subagent"),
                );
                out.push(Event::TaskUpdated { task: task.clone() });
            }
            return None;
        }
        let task = self.children.get_mut(session)?;
        if task.status != TaskStatus::Running {
            return None;
        }
        task.status = status;
        if let Some(message) = id(&p["error"]["message"]) {
            out.push(Event::SubagentReported {
                task: task.id.clone(),
                text: Some(message.to_owned()),
                stats: Default::default(),
            });
        }
        Some(Route::Finish(Box::new(task.clone())))
    }
}
