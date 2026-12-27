use super::*;

/// Subagents: the threads Codex starts for the run's agent, each one card
/// with the thread's own items under it.
impl CodexMapper {
    /// Notification `msg` of subagent thread `thread`.
    pub(super) fn agent_notification(
        &mut self,
        thread: &str,
        msg: &Value,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let params = &msg["params"];
        let method = msg["method"].as_str().unwrap_or_default();
        if self.agents.get(thread).is_some_and(|agent| !agent.ended)
            && self.tool_progress(method, params, false, at, out)
        {
            return;
        }
        match method {
            "item/started" => self.agent_thread_item(thread, &params["item"], false, at, out),
            "item/completed" => self.agent_thread_item(thread, &params["item"], true, at, out),
            "error" if params["willRetry"] != true => {
                if let (Some(agent), Some(message)) = (
                    self.agents.get_mut(thread),
                    params["error"]["message"].as_str(),
                ) {
                    agent.error = Some(message.to_owned());
                }
            }
            "turn/completed" => {
                let turn = &params["turn"];
                let Some(agent) = self.agents.get_mut(thread) else {
                    return;
                };
                if let Some(message) = turn["error"]["message"].as_str() {
                    agent.error = Some(message.to_owned());
                }
                let status = match turn["status"].as_str() {
                    Some("failed") => TaskStatus::Failed,
                    Some("interrupted") => TaskStatus::Stopped,
                    _ if agent.error.is_some() => TaskStatus::Failed,
                    _ => TaskStatus::Completed,
                };
                self.finish(thread, status, out);
            }
            _ => {}
        }
    }

    /// An item of subagent thread `thread`, under its card. Its messages
    /// show once complete; the last answer is its report.
    pub(super) fn agent_thread_item(
        &mut self,
        thread: &str,
        item: &Value,
        completed: bool,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let (Some(native), Some(agent)) = (item["id"].as_str(), self.agents.get_mut(thread)) else {
            return;
        };
        let started = *agent.started.entry(native.to_owned()).or_insert(at.at_ms());
        let origin = Origin {
            scope: ScopeId::Agent {
                task: TaskId(thread.to_owned()),
            },
            parent: Some(agent.card.id.clone()),
            ended_turn: None,
        };
        let kind = item["type"].as_str().unwrap_or_default();
        let body = match kind {
            "subAgentActivity" | "collabAgentToolCall" => {
                return self.agent_item(item, completed, &origin, at, out);
            }
            _ if !completed => {
                if let Some(call) = tools::call(item) {
                    self.tool_start(native, call, &origin, at, out);
                }
                return;
            }
            "agentMessage" => {
                let text = item["text"].as_str().unwrap_or_default().to_owned();
                if matches!(item["phase"].as_str(), None | Some("final_answer")) {
                    agent.report = Some(text.clone());
                }
                ItemBody::AssistantText {
                    text,
                    resume_at: None,
                }
            }
            "reasoning" => ItemBody::Reasoning {
                text: reasoning_text(item),
            },
            "plan" => ItemBody::Plan {
                markdown: item["text"].as_str().unwrap_or_default().to_owned(),
            },
            "userMessage" => ItemBody::UserMessage {
                text: (item["content"].as_array().into_iter().flatten())
                    .filter_map(|c| c["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                action: None,
                attachments: Vec::new(),
                source: None,
                steers: None,
            },
            _ => {
                if let Some(call) = tools::call(item) {
                    self.tool_end(native, call, item, &origin, at, out);
                }
                return;
            }
        };
        let blank = match &body {
            ItemBody::AssistantText { text, .. }
            | ItemBody::Reasoning { text }
            | ItemBody::Plan { markdown: text }
            | ItemBody::UserMessage { text, .. } => text.trim().is_empty(),
            _ => false,
        };
        if blank {
            return;
        }
        out.push(CanonicalEvent::ItemCompleted {
            item: Item {
                id: ItemId::message_block(self.run.seq, native, 0),
                scope: origin.scope,
                parent: origin.parent,
                turn: self.turn,
                status: ItemStatus::Complete,
                at_ms: started,
                body,
            },
        });
    }

    /// A `subAgentActivity` or `collabAgentToolCall` item of the thread
    /// whose items show at `origin`.
    pub(super) fn agent_item(
        &mut self,
        item: &Value,
        completed: bool,
        origin: &Origin,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if item["type"] == "collabAgentToolCall" {
            return self.collab(item, completed, origin, at, out);
        }
        let Some(thread) = item["agentThreadId"].as_str() else {
            return;
        };
        match item["kind"].as_str() {
            Some("started") => {
                let name = item["agentPath"]
                    .as_str()
                    .and_then(|p| p.rsplit('/').find(|s| !s.is_empty()))
                    .map(str::to_owned);
                self.spawn(
                    thread,
                    name,
                    None,
                    agent_info(item),
                    origin,
                    at.at_ms(),
                    out,
                );
            }
            Some("completed") if completed => self.finish(thread, TaskStatus::Completed, out),
            Some("interrupted") if completed => self.finish(thread, TaskStatus::Stopped, out),
            _ => {}
        }
    }

    /// A call of Codex's collaboration tools. A spawn makes its agent's
    /// card; a wait, send or close is a call naming the agents it is for,
    /// and what it learned of them goes to their cards.
    pub(super) fn collab(
        &mut self,
        item: &Value,
        completed: bool,
        origin: &Origin,
        at: &StdoutLine<'_>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(native) = item["id"].as_str() else {
            return;
        };
        let receivers: Vec<String> = (item["receiverThreadIds"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let action = match item["tool"].as_str().unwrap_or_default() {
            "spawnAgent" => {
                let prompt = item["prompt"].as_str();
                for thread in &receivers {
                    self.spawn(
                        thread,
                        None,
                        prompt,
                        agent_info(item),
                        origin,
                        at.at_ms(),
                        out,
                    );
                }
                if completed && receivers.is_empty() {
                    // Codex couldn't start it: its card says so.
                    self.spawn(
                        native,
                        None,
                        prompt,
                        agent_info(item),
                        origin,
                        at.at_ms(),
                        out,
                    );
                    if let Some(agent) = self.agents.get_mut(native) {
                        agent.error = Some("Codex couldn't start the agent".to_owned());
                    }
                    self.finish(native, TaskStatus::Failed, out);
                }
                return;
            }
            "listAgents" => return,
            "wait" => "wait",
            "sendInput" | "sendMessage" | "followupTask" => "send",
            "closeAgent" => "close",
            "resumeAgent" => "resume",
            "interruptAgent" => "interrupt",
            other => other,
        };
        // The agents it is for, as named when it started: a wait for any
        // agent is for those running then.
        let agents: Vec<String> = match self.tools.get(native) {
            Some(tool) => (tool.call.input["agents"].as_array().into_iter().flatten())
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            None if receivers.is_empty() && action == "wait" => {
                let mut running: Vec<&Agent> = (self.agents.values())
                    .filter(|a| !a.ended && a.card.scope == origin.scope)
                    .collect();
                running.sort_by(|a, b| (a.card.at_ms, &a.card.id).cmp(&(b.card.at_ms, &b.card.id)));
                running.iter().map(|a| thread_of(&a.card)).collect()
            }
            None => receivers.clone(),
        };
        let names: Vec<String> = agents
            .iter()
            .map(|id| match self.agents.get(id) {
                Some(agent) => agent_name(&agent.card).to_owned(),
                None => id.clone(),
            })
            .collect();
        let mut input = item.clone();
        if let Some(obj) = input.as_object_mut() {
            for key in ["id", "type", "status", "startedAtMs", "completedAtMs"] {
                obj.remove(key);
            }
            obj.insert("action".to_owned(), action.into());
            obj.insert("agents".to_owned(), agents.into());
            obj.insert("names".to_owned(), names.into());
        }
        let call = ToolCall {
            kind: ToolKind::Agents,
            name: action.to_owned(),
            input,
        };
        if !completed {
            return self.tool_start(native, call, origin, at, out);
        }
        for (thread, state) in item["agentsStates"].as_object().into_iter().flatten() {
            let message = state["message"].as_str().map(str::to_owned);
            let Some(agent) = self.agents.get_mut(thread) else {
                continue;
            };
            let status = match state["status"].as_str() {
                Some("completed") => {
                    agent.report = agent.report.take().or(message);
                    TaskStatus::Completed
                }
                Some("errored" | "notFound") => {
                    agent.error = message.or(agent.error.take());
                    TaskStatus::Failed
                }
                Some("shutdown") => {
                    self.close(thread, out);
                    TaskStatus::Stopped
                }
                Some("interrupted") => TaskStatus::Stopped,
                _ => continue,
            };
            self.finish(thread, status, out);
        }
        if action == "close" && item["status"] == "completed" {
            for thread in &receivers {
                self.close(thread, out);
                self.finish(thread, TaskStatus::Stopped, out);
            }
        }
        self.tool_end(native, call, item, origin, at, out);
    }

    /// The card of subagent thread `thread`, made if it has none, else
    /// filled in with what it lacked.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn(
        &mut self,
        thread: &str,
        name: Option<String>,
        prompt: Option<&str>,
        info: AgentInfo,
        origin: &Origin,
        at_ms: i64,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if let Some(agent) = self.agents.get_mut(thread) {
            let mut card = agent.card.clone();
            let ItemBody::Subagent {
                description,
                prompt: had,
                agent: known,
                ..
            } = &mut card.body
            else {
                return;
            };
            if agent.unnamed
                && let Some(name) = name
            {
                *description = name;
                agent.unnamed = false;
            }
            if had.is_empty()
                && let Some(prompt) = prompt
            {
                *had = prompt.to_owned();
            }
            known.model = known.model.take().or(info.model);
            known.effort = known.effort.take().or(info.effort);
            if card != agent.card && !agent.ended {
                agent.card = card.clone();
                out.push(CanonicalEvent::ItemCompleted { item: card });
            }
            return;
        }
        if origin.is_main() && origin.ended_turn.is_none() {
            self.settle_reply(None, out);
            self.ensure_turn(out);
        }
        let name = name.or_else(|| self.nicknames.get(thread).cloned());
        let unnamed = name.is_none();
        let id = ItemId::tool(self.run.seq, thread);
        let card = Item {
            id: id.clone(),
            scope: origin.scope.clone(),
            parent: origin.parent.clone(),
            turn: origin.ended_turn.or(self.turn),
            status: ItemStatus::Complete,
            at_ms,
            body: ItemBody::Subagent {
                task: Some(TaskId(thread.to_owned())),
                description: name.unwrap_or_else(|| "subagent".to_owned()),
                prompt: prompt.unwrap_or_default().to_owned(),
                result: None,
                ended_ms: None,
                agent: info,
            },
        };
        if origin.ended_turn.is_none() {
            out.push(CanonicalEvent::ItemStarted {
                id,
                kind: ItemKind::Subagent {},
                scope: card.scope.clone(),
                parent: card.parent.clone(),
            });
        }
        out.push(CanonicalEvent::ItemCompleted { item: card.clone() });
        out.push(CanonicalEvent::TaskUpdated {
            task: task_state(&card, TaskStatus::Running),
        });
        self.agents.insert(
            thread.to_owned(),
            Agent {
                card,
                unnamed,
                report: None,
                error: None,
                ended: false,
                started: HashMap::new(),
            },
        );
    }

    /// Codex named thread `thread` as it started it.
    pub(super) fn named(&mut self, thread: &str, nickname: &str, out: &mut Vec<CanonicalEvent>) {
        self.nicknames
            .insert(thread.to_owned(), nickname.to_owned());
        if let Some(agent) = self.agents.get(thread) {
            let origin = Origin {
                scope: agent.card.scope.clone(),
                parent: agent.card.parent.clone(),
                ended_turn: None,
            };
            let at_ms = agent.card.at_ms;
            let name = Some(nickname.to_owned());
            self.spawn(
                thread,
                name,
                None,
                AgentInfo::default(),
                &origin,
                at_ms,
                out,
            );
        }
    }

    /// Marks running subagent `thread` closed by its agent.
    pub(super) fn close(&mut self, thread: &str, out: &mut Vec<CanonicalEvent>) {
        let Some(agent) = self.agents.get_mut(thread).filter(|a| !a.ended) else {
            return;
        };
        if let ItemBody::Subagent { agent: info, .. } = &mut agent.card.body
            && !info.closed
        {
            info.closed = true;
            out.push(CanonicalEvent::ItemCompleted {
                item: agent.card.clone(),
            });
        }
    }

    /// Subagent `thread` ended as `status`: its card takes its report, or
    /// what it failed with.
    pub(super) fn finish(
        &mut self,
        thread: &str,
        status: TaskStatus,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(agent) = self.agents.get_mut(thread).filter(|a| !a.ended) else {
            return;
        };
        agent.ended = true;
        let report = agent.report.clone().unwrap_or_default();
        let (outcome, text) = match status {
            TaskStatus::Running | TaskStatus::Completed => (ToolOutcome::Success, report),
            TaskStatus::Failed => (ToolOutcome::Error, agent.error.clone().unwrap_or(report)),
            TaskStatus::Stopped => (ToolOutcome::Interrupted, report),
        };
        out.push(CanonicalEvent::ItemResult {
            id: agent.card.id.clone(),
            result: ToolResult {
                outcome,
                preview: preview(&text).0.to_owned(),
                full: None,
                exit_code: None,
                patch: Vec::new(),
                images: Vec::new(),
            },
        });
        out.push(CanonicalEvent::TaskUpdated {
            task: task_state(&agent.card, status),
        });
    }
}

/// The model and effort a Codex item gives a subagent.
fn agent_info(item: &Value) -> AgentInfo {
    let text = |key: &str| item[key].as_str().map(str::to_owned);
    AgentInfo {
        model: text("model"),
        effort: text("reasoningEffort"),
        ..AgentInfo::default()
    }
}

/// The thread a subagent card is of.
fn thread_of(card: &Item) -> String {
    match &card.body {
        ItemBody::Subagent { task: Some(t), .. } => t.0.clone(),
        _ => String::new(),
    }
}

fn agent_name(card: &Item) -> &str {
    match &card.body {
        ItemBody::Subagent { description, .. } => description,
        _ => "",
    }
}

/// The task a subagent card runs as.
fn task_state(card: &Item, status: TaskStatus) -> TaskState {
    TaskState {
        id: TaskId(thread_of(card)),
        kind: TaskKind::Subagent,
        description: agent_name(card).to_owned(),
        status,
        item: Some(card.id.clone()),
        started_ms: None,
        backgrounded: true,
        parent: None,
        model: None,
        agent_type: None,
        progress: Default::default(),
        tape: Default::default(),
    }
}
