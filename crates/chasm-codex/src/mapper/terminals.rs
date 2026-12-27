//! A command can outlive its turn. Codex may start it before approval,
//! without a process ID, so match the thread's inventory by item ID.

use super::*;

pub(super) enum Command {
    Started(i64),
    Pending {
        turn: u32,
        started_ms: i64,
    },
    Running {
        process: String,
        task: Box<TaskState>,
        request: Option<String>,
    },
    /// Keep a draining command's output until its late completion or the
    /// next turn boundary, without keeping the task running.
    Unlisted,
}

impl CodexMapper {
    pub(super) fn end_tools(&mut self, out: &mut Vec<CanonicalEvent>) {
        let mut interrupted = Vec::new();
        self.tools.retain(|native, tool| {
            if self.stopping.contains_key(native) {
                return true;
            }
            if tool.done || matches!(tool.command, Some(Command::Unlisted)) {
                return false;
            }
            if let Some(command) = &mut tool.command
                && self.run.session().is_some()
            {
                if let Command::Started(started_ms) = command {
                    *command = Command::Pending {
                        turn: self.turns,
                        started_ms: *started_ms,
                    };
                }
                return true;
            }
            interrupted.push((native.clone(), tool.live.take()));
            false
        });
        interrupted.sort_unstable();
        for (native, preview) in interrupted {
            out.push(interrupt(self.run.seq, &native, preview));
        }
    }

    pub(super) fn listing_terminals(&self, id: &Value) -> Call {
        if let Some((key, native)) = id
            .as_str()
            .and_then(|id| id.strip_prefix("check:"))
            .and_then(|id| id.split_once(':'))
        {
            return Call::CheckTerminal {
                key: key.to_owned(),
                native: native.to_owned(),
            };
        }
        // A response cannot settle commands from a subsequent turn.
        let mut items: Vec<_> = self
            .tools
            .iter()
            .filter_map(|(id, t)| {
                matches!(t.command, Some(Command::Pending { .. })).then_some(id.clone())
            })
            .collect();
        items.sort();
        Call::Terminals(items)
    }

    pub(super) fn terminals(
        &mut self,
        items: Vec<String>,
        result: &Value,
        error: Option<String>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let Some(thread) = self.run.session() else {
            return;
        };
        let data = result["data"]
            .as_array()
            .filter(|_| result["nextCursor"].is_null());
        for native in items {
            let Some(tool) = self.tools.get_mut(&native) else {
                continue;
            };
            let Some(Command::Pending { started_ms, .. }) = tool.command else {
                continue;
            };
            let process = data
                .into_iter()
                .flatten()
                .find(|row| row["itemId"] == native)
                .and_then(|row| row["processId"].as_str())
                .filter(|id| id.parse::<i32>().is_ok());
            if let Some(process) = process {
                let task = TaskState {
                    item: Some(ItemId::tool(self.run.seq, &native)),
                    started_ms: Some(started_ms),
                    backgrounded: true,
                    ..TaskState::started(
                        wire::terminal_task(thread, process, &native),
                        TaskKind::Bash,
                        tool.call.input["command"].as_str().unwrap_or_default(),
                    )
                };
                tool.command = Some(Command::Running {
                    process: process.to_owned(),
                    task: Box::new(task.clone()),
                    request: None,
                });
                out.push(CanonicalEvent::TaskUpdated { task });
            } else {
                out.push(interrupt(self.run.seq, &native, tool.live.take()));
                tool.command = Some(Command::Unlisted);
            }
        }
        if data.is_none() {
            let error = error.as_deref().unwrap_or("incomplete response");
            self.notice(
                format!("Codex couldn't list background terminals: {error}"),
                out,
            );
        }
    }

    pub(super) fn checked_terminal(
        &mut self,
        key: String,
        native: String,
        result: &Value,
        error: Option<String>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if self.stop_pending(&native) {
            return;
        }
        let Some(tool) = self.tools.get_mut(&native).filter(|t| !t.done) else {
            return;
        };
        let Some(Command::Running {
            process,
            task,
            request,
        }) = &mut tool.command
        else {
            return;
        };
        if request.as_deref() == Some(&key) {
            *request = None;
        }
        if task.status != TaskStatus::Running || request.is_some() {
            return;
        }
        let Some(data) = result["data"].as_array() else {
            let why = error.as_deref().unwrap_or("invalid terminal list");
            return self.notice(format!("Codex couldn't check the terminal: {why}"), out);
        };
        if data
            .iter()
            .any(|row| row["itemId"] == native && row["processId"] == *process)
        {
            if key.starts_with("confirm-") {
                self.notice("Codex couldn't stop the background terminal".into(), out);
            } else {
                *request = Some(format!("terminate-{key}"));
            }
        }
    }

    pub(super) fn terminal_control(&self) -> Option<(String, Vec<u8>)> {
        let (key, task) = self
            .tools
            .values()
            .filter_map(|tool| match &tool.command {
                Some(Command::Running {
                    request: Some(key),
                    task,
                    ..
                }) if !tool.done => Some((key, task)),
                _ => None,
            })
            .min_by_key(|(key, _)| *key)?;
        let msg = if key.starts_with("confirm-") {
            wire::check_terminal(key, &task.id)?
        } else {
            wire::terminate_terminal(key, &task.id)?
        };
        Some((key.clone(), wire::line(&msg)))
    }

    pub(super) fn stopping_terminal(&mut self, msg: &Value) -> Call {
        let Some((key, native)) = msg["id"].as_str().and_then(|s| s.split_once(':')) else {
            return Call::Other;
        };
        if let Some(Command::Running { request, .. }) =
            self.tools.get_mut(native).and_then(|t| t.command.as_mut())
        {
            *request = None;
        }
        Call::Terminate {
            key: key.to_owned(),
            native: native.to_owned(),
        }
    }

    pub(super) fn terminated(
        &mut self,
        key: String,
        native: String,
        result: &Value,
        error: Option<String>,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if result["terminated"] != true && self.stop_pending(&native) {
            return;
        }
        let Some(Command::Running { task, request, .. }) =
            self.tools.get_mut(&native).and_then(|t| t.command.as_mut())
        else {
            return;
        };
        let exit = self.stopping.remove(&native);
        if result["terminated"] == true {
            *request = None;
            task.status = TaskStatus::Stopped;
            out.push(CanonicalEvent::TaskUpdated {
                task: (**task).clone(),
            });
        } else if exit.is_none() && task.status == TaskStatus::Running {
            if let Some(why) = error {
                self.notice(
                    format!("Codex couldn't stop the background terminal: {why}"),
                    out,
                );
            } else {
                *request = Some(format!("confirm-{key}"));
            }
        }
        if let Some(result) = exit {
            self.finish_terminal(&native, result, out);
        }
    }

    fn stop_pending(&self, native: &str) -> bool {
        self.calls
            .values()
            .any(|call| matches!(call, Call::Terminate { native: id, .. } if id == native))
    }

    pub(super) fn complete_terminal(
        &mut self,
        native: &str,
        result: ToolResult,
        out: &mut Vec<CanonicalEvent>,
    ) {
        if self.stop_pending(native) {
            self.stopping.insert(native.to_owned(), result);
        } else {
            self.finish_terminal(native, result, out);
        }
    }

    pub(super) fn finish_terminal(
        &mut self,
        native: &str,
        mut result: ToolResult,
        out: &mut Vec<CanonicalEvent>,
    ) {
        let tool = self.tools.remove(native).expect("retained terminal");
        if let Some(Command::Running { mut task, .. }) = tool.command {
            if task.status == TaskStatus::Stopped && result.outcome != ToolOutcome::Success {
                result.outcome = ToolOutcome::Interrupted;
            } else {
                task.status = if result.outcome == ToolOutcome::Success {
                    TaskStatus::Completed
                } else {
                    TaskStatus::Failed
                };
                out.push(CanonicalEvent::TaskUpdated { task: *task });
            }
        }
        out.push(CanonicalEvent::ItemResult {
            id: ItemId::tool(self.run.seq, native),
            result,
        });
    }
}

fn interrupt(run: RunSeq, native: &str, preview: String) -> CanonicalEvent {
    CanonicalEvent::ItemResult {
        id: ItemId::tool(run, native),
        result: ToolResult {
            outcome: ToolOutcome::Interrupted,
            preview,
            full: None,
            patch: Vec::new(),
            exit_code: None,
            images: Vec::new(),
        },
    }
}
