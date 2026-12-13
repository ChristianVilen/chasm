//! `### respond`: answers prompts until stdin closes, so a running agent
//! can be made to raise any Focus cause again and again.
//!
//! The first word of each prompt picks the turn; any other prompt
//! completes like `done`:
//!
//! - `approval`: asks to run a Bash command and waits for the answer.
//! - `plan`: asks to leave plan mode with a plan (`ExitPlanMode`) and
//!   waits for the answer; approving it leaves plan mode.
//! - `question`: asks an `AskUserQuestion` question and waits for the
//!   answer.
//! - `form`: asks three `AskUserQuestion` questions at once, the second
//!   taking any number of answers, and waits for the answers.
//! - `rate-limit`: is rejected by the rate limit and fails.
//! - `fail`: fails with an API error.
//! - `done`: completes with a short reply.
//! - `interrupt`: ends interrupted, as when the user stops it elsewhere.
//! - `long`: completes after a long, tool-heavy transcript.
//! - `work`: runs a tool until interrupted.
//! - `stream N MS`: streams a reply of a numbered list of `N` items (at
//!   most 10000), with nested bullets and code blocks, in small text
//!   deltas `MS` ms apart (at most 1000), then completes. It reads no
//!   input until then, so an interrupt waits for the reply's end.
//! - `tasks N [run|wait]`: records a list of ten tasks, the first `N`
//!   done and the next in progress, then completes; with `run` it keeps
//!   working until interrupted, and a `tasks N` steer records the list
//!   again; with `wait` it asks to run a command and waits for the answer.
//!   A `tasks N wait` steer to a working turn asks likewise, and allowing
//!   it keeps the turn working.
//! - `context P`: completes with a reply whose call filled `P` percent of
//!   the context window.
//! - `run COMMAND`: runs COMMAND in a shell as a Bash call that needs no
//!   approval, shows its output, then completes. As claude's Bash calls
//!   do, the shell runs in a session of its own.
//! - `background COMMAND`: starts COMMAND likewise as a Bash call run in
//!   the background, a `local_bash` task, and completes at once. A
//!   `stop_task` control request for the task ends its session with
//!   SIGTERM and reports the task stopped.
//! - `think`: works through four Bash calls with thinking between them,
//!   as claude does with thinking on: two calls, a thought that streams
//!   no text (only a signature, as claude's usually do), a call that
//!   fails, a thought that streams text, a last call, then a streamed
//!   reply. It takes about 20 seconds and reads no input until then.
//! - `worklog`: a long turn of short model calls, each thinking first:
//!   thinking before a call, two thoughts in a row, two calls at once,
//!   a sentence of narration before a call, a failed call, and a reply
//!   after two last thoughts. It takes about 12 seconds and reads no
//!   input until then.
//! - `mcp`: calls MCP tools: one alone with a script of several lines as
//!   its only argument, then two at once, one with a nested object and a
//!   list among its arguments, the other failing, then replies.
//! - `subagent S`: runs a subagent for `S` seconds (10 if not given, at
//!   most 600), then completes. It reads no input until then.
//! - `/clear` (or `/reset`, `/new`): drops the conversation as claude
//!   does: `conversation_reset` under the old session id, then the rest
//!   under a new one, whose transcript starts with the command. As
//!   claude's, this and `/compact` are framed by `command_lifecycle`.
//! - `/compact`: compacts the context over [`COMPACT_PAUSE`], reporting
//!   it as claude does, the context then a sixth of what it was; in a
//!   conversation with no turn yet it fails, with claude's message.
//!
//! Each turn starts with `system/init` and the prompt's replay, as claude's
//! do. As claude does, a process started with `--resume <id>` continues
//! that session id, and each prompt is appended to the session's
//! transcript, `projects/<dir>/<id>.jsonl` under `CLAUDE_CONFIG_DIR`
//! (nothing is written without it, or for an id that isn't a plain file
//! name), so chasmd can resume the session. Ids of messages and tool calls
//! are unique across the processes of a directory, so a resumed session's
//! are new. Each assistant message reports its call's usage, the context
//! growing with every message, and each result the model's context
//! window. The transcript chains prompts and assistant messages by
//! `parentUuid`; a process started with `--fork-session` continues a new
//! session id, whose transcript starts as a copy of the resumed one's
//! through the `--resume-session-at` entry (all of it without one). Each
//! prompt read is appended, as received, to `received-<n>` in
//! `FAKE_CLAUDE_DIR`, so a test can count what reached the agent. Open turns wait for what ends them: a request for its
//! `control_response`, a `work` turn for an `interrupt`. An `interrupt`
//! control request ends any open turn as interrupted; a
//! `get_context_usage` one is answered with a breakdown of the context;
//! a `set_model` one switches the model later turns report, `opus` to
//! `claude-opus-5-5` (`fable` to `claude-fable-5-2`), and answers with
//! it; an `initialize` one lists a few commands, skills and agents; a
//! `get_settings` one answers with the model and the effort it applies:
//! one `apply_flag_settings` gave, else the model's `effortLevel` in
//! the settings' `modelSettings`, else `medium`; as claude does, it
//! starts on the `model` of the settings in `CLAUDE_CONFIG_DIR`, else on
//! Haiku;
//! other control requests are acknowledged. A prompt during an open turn,
//! a steer, is replayed into it.

use std::io::{BufRead, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// The turn in progress.
enum Open {
    /// A `can_use_tool` request, by its id, for tool call `tool` of the
    /// tool `name`.
    Request {
        id: String,
        tool: String,
        name: String,
        /// The `work` turn's tool call it goes back to once allowed.
        then: Option<String>,
    },
    /// A `work` turn's tool call.
    Work { tool: String },
}

struct Agent<'a, W: Write> {
    out: &'a mut W,
    sid: String,
    cwd: String,
    /// The session's transcript, if `CLAUDE_CONFIG_DIR` is set.
    transcript: Option<std::path::PathBuf>,
    /// The uuid of the transcript's last entry.
    last: Option<String>,
    /// Where prompts read are logged.
    received: Option<std::path::PathBuf>,
    /// Numbers ids, so each turn's are new.
    n: u64,
    open: Option<Open>,
    /// The `uuid` of the prompt that started the last turn.
    prompt: Option<Value>,
    /// Whether the last rate limit status was `rejected`.
    rejected: bool,
    mcp_fixture: bool,
    authenticated: bool,
    /// Input tokens of the next model call.
    context: u64,
    /// The model turns report.
    model: String,
    /// The permission mode `set_permission_mode` gave it.
    mode: String,
    /// The effort `apply_flag_settings` gave it.
    effort: Option<String>,
    fast: bool,
    /// The background tasks' ids and shells, each leading a session.
    background: Vec<(String, std::process::Child)>,
    /// The conversation has had a turn, so a compaction has something to
    /// summarize.
    talked: bool,
}

/// How long `/compact` takes.
const COMPACT_PAUSE: std::time::Duration = std::time::Duration::from_millis(2_500);

/// The fake model's context window.
const WINDOW: u64 = 200_000;

/// The model a process starts on: as claude does, the `model` of the
/// settings in `CLAUDE_CONFIG_DIR`, if set; else Haiku. Nothing else of
/// its environment is read, so a test can't take the user's.
pub fn start_model() -> String {
    settings()
        .and_then(|s| s["model"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "claude-haiku-5-5".to_owned())
}

/// The model ID alias `alias`, such as `opus`, stands for.
pub fn resolve(alias: &str) -> String {
    let version = if alias == "fable" { "5-2" } else { "5-5" };
    format!("claude-{alias}-{version}")
}

/// A `get_settings` answer for a process on `model` that
/// `apply_flag_settings` gave `effort`, if it did: the effort it applies is
/// that, else the model's `effortLevel` in the settings' `modelSettings`,
/// else `medium`.
pub fn settings_answer(model: &str, effort: Option<&str>) -> Value {
    let set = || {
        let settings = settings()?;
        Some(
            settings["modelSettings"][model]["effortLevel"]
                .as_str()?
                .to_owned(),
        )
    };
    let effort = (effort.map(str::to_owned).or_else(set)).unwrap_or_else(|| "medium".to_owned());
    json!({"effective": {}, "sources": [], "applied": {"model": model, "effort": effort}})
}

/// The settings in `CLAUDE_CONFIG_DIR`, if set.
fn settings() -> Option<Value> {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty())?;
    let text = std::fs::read_to_string(std::path::Path::new(&dir).join("settings.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Runs the loop for process `n` of its directory.
pub fn run(n: usize, stdin: &mut impl BufRead, stdout: &mut impl Write) -> ! {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    };
    let fresh = format!("fa4e0000-0000-4000-8000-{:012x}", n);
    let resumed = arg("--resume");
    let fork = args.iter().any(|a| a == "--fork-session");
    let sid = match &resumed {
        Some(id) if !fork => id.clone(),
        _ => fresh,
    };
    let cwd = std::env::current_dir()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let plain =
        |id: &str| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let file_of = |id: &str| {
        std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|dir| plain(id) && !dir.is_empty())
            .map(|dir| {
                std::path::Path::new(&dir)
                    .join("projects")
                    .join(cwd.replace(['/', '.'], "-"))
                    .join(format!("{id}.jsonl"))
            })
    };
    // As claude does, a process started with `--no-session-persistence`
    // writes no transcript.
    let transcript =
        file_of(&sid).filter(|_| !args.iter().any(|a| a == "--no-session-persistence"));
    // The entries the session continues from: its own, or for a fork the
    // resumed session's through the entry named. A fork of a transcript
    // it can't read, or at an entry the transcript lacks, fails as
    // Claude Code does.
    let mut kept = Vec::new();
    if let Some(from) = resumed.as_deref().and_then(file_of) {
        let at = arg("--resume-session-at");
        let text = match std::fs::read_to_string(&from) {
            Ok(text) => text,
            Err(e) if fork => fail(&format!("cannot fork {}: {e}", from.display())),
            Err(_) => String::new(),
        };
        let mut found = false;
        for line in text.lines() {
            kept.push(line.to_owned());
            let entry: Value = serde_json::from_str(line).unwrap_or_default();
            if fork && at.is_some() && entry["uuid"].as_str() == at.as_deref() {
                found = true;
                break;
            }
        }
        if fork
            && let Some(at) = &at
            && !found
        {
            fail(&format!("no message {at} in {}", from.display()));
        }
        if fork && let Some(path) = &transcript {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let body: String = kept.iter().map(|l| format!("{l}\n")).collect();
            std::fs::write(path, body).unwrap();
        }
    }
    let last = kept.iter().rev().find_map(|line| {
        let entry: Value = serde_json::from_str(line).ok()?;
        entry["uuid"].as_str().map(str::to_owned)
    });
    let received = std::env::var_os("FAKE_CLAUDE_DIR")
        .map(|dir| std::path::Path::new(&dir).join(format!("received-{n}")));
    let mut agent = Agent {
        out: stdout,
        sid,
        cwd,
        transcript,
        last,
        received,
        n: n as u64 * 1_000_000,
        open: None,
        prompt: None,
        rejected: false,
        mcp_fixture: false,
        authenticated: false,
        model: start_model(),
        mode: "default".to_owned(),
        effort: None,
        fast: false,
        context: 18_000,
        background: Vec::new(),
        talked: false,
    };
    let mut line = String::new();
    loop {
        line.clear();
        if stdin.read_line(&mut line).unwrap() == 0 {
            std::process::exit(0);
        }
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match frame["type"].as_str() {
            Some("user") => {
                agent.log(&line);
                agent.prompt(&frame);
            }
            Some("control_request") => agent.control_request(&frame),
            Some("control_response") => agent.control_response(&frame),
            _ => {}
        }
    }
}

impl<W: Write> Agent<'_, W> {
    fn emit(&mut self, value: Value) {
        writeln!(self.out, "{value}").unwrap();
        self.out.flush().unwrap();
    }

    fn next(&mut self) -> u64 {
        self.n += 1;
        self.n
    }

    /// Appends a prompt as read to `received-<n>`.
    fn log(&self, line: &str) {
        let Some(path) = &self.received else {
            return;
        };
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{}", line.trim_end()).unwrap();
    }

    /// Appends `frame` to the session's transcript, after its last entry.
    fn record(&mut self, frame: &Value) {
        let mut frame = frame.clone();
        frame["parentUuid"] = self.last.clone().map_or(Value::Null, Value::String);
        if let Some(uuid) = frame["uuid"].as_str() {
            self.last = Some(uuid.to_owned());
        }
        let Some(path) = &self.transcript else {
            return;
        };
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{frame}").unwrap();
    }

    fn prompt(&mut self, frame: &Value) {
        let content = &frame["message"]["content"];
        let text = match content {
            Value::String(text) => text.clone(),
            // An attachment's line naming its file isn't what was typed.
            Value::Array(parts) => parts
                .iter()
                .filter_map(|part| part["text"].as_str())
                .filter(|t| !(t.starts_with('[') && t.contains(": source: ")))
                .collect::<Vec<_>>()
                .join(" "),
            _ => String::new(),
        };
        if self.open.is_none() {
            match text.trim() {
                "/clear" | "/reset" | "/new" => return self.clear(frame, text.trim()),
                "/compact" => return self.compact(frame),
                _ => {}
            }
        }
        self.mcp_fixture |= text == "MCP fixture";
        self.record(frame);
        // A typed skill echoes as claude records it.
        let typed =
            (text.strip_prefix("/grill")).filter(|rest| rest.is_empty() || rest.starts_with(' '));
        let echoed = match typed {
            Some(args) => Value::String(format!(
                "<command-message>grill</command-message>\n<command-name>/grill</command-name>\n<command-args>{}</command-args>",
                args.trim()
            )),
            None => content.clone(),
        };
        let mut replay = json!({
            "type": "user",
            "message": {"role": "user", "content": echoed},
            "session_id": self.sid,
            "parent_tool_use_id": null,
            "isReplay": true,
        });
        if let Some(uuid) = frame.get("uuid") {
            replay["uuid"] = uuid.clone();
        }
        // A steer joins the open turn.
        if let Some(open) = &self.open {
            let working = matches!(open, Open::Work { .. });
            self.emit(replay);
            if working && text.split_whitespace().next() == Some("tasks") {
                self.todos(&text);
                if text.split_whitespace().nth(2) == Some("wait")
                    && let Some(Open::Work { tool: work }) = self.open.take()
                {
                    let input = json!({"command": "cargo test --workspace"});
                    let tool = self.tool_use("Bash", input.clone());
                    self.request(tool, "Bash", input);
                    if let Some(Open::Request { then, .. }) = &mut self.open {
                        *then = Some(work);
                    }
                }
            }
            return;
        }
        self.init();
        self.emit(replay);
        self.talked = true;
        self.prompt = frame.get("uuid").cloned();
        let word = text.split_whitespace().next().unwrap_or_default();
        // The limit lifted: claude reports the status again.
        if self.rejected && word != "rate-limit" {
            self.rejected = false;
            self.emit(json!({
                "type": "rate_limit_event",
                "rate_limit_info": {"status": "allowed", "rateLimitType": "five_hour"},
                "session_id": self.sid,
            }));
        }
        match word {
            "approval" => {
                let tool = self.tool_use("Bash", json!({"command": "cargo test --workspace"}));
                self.request(tool, "Bash", json!({"command": "cargo test --workspace"}));
            }
            "plan" => {
                let input = json!({"plan": "1. Read the code\n2. Change it"});
                let tool = self.tool_use("ExitPlanMode", input.clone());
                self.request(tool, "ExitPlanMode", input);
            }
            "mcp-form" | "mcp-url" => {
                let tool=self.tool_use("mcp__docs__publish",json!({}));
                let id=format!("req-{}",self.next());
                let request=if word=="mcp-url"{
                    json!({"subtype":"elicitation","mcp_server_name":"docs","mode":"url","elicitation_id":"fixture","message":"Sign in to docs","url":"https://login.example.invalid/authorize?state=demo-private-state"})
                }else{
                    json!({"subtype":"elicitation","mcp_server_name":"docs","mode":"form","message":"Where should the guide be published?",
                        "requested_schema":{"type":"object","properties":{
                            "audience":{"title":"Audience","type":"string","oneOf":[{"const":"team","title":"Team members"},{"const":"public","title":"Everyone"}]},
                            "note":{"title":"Publication note","type":"string","maxLength":80}
                        },"required":["audience"]}})
                };
                self.emit(json!({"type":"control_request","request_id":id,"request":request}));
                self.open=Some(Open::Request{id,tool,name:word.into(),then:None});
            }
            "question" => {
                let input = json!({"questions": [{
                    "question": "Which database should the cache use?",
                    "header": "Database",
                    "options": [
                        {"label": "SQLite", "description": "A file next to the app"},
                        {"label": "Postgres", "description": "The shared server"},
                    ],
                    "multiSelect": false,
                }]});
                let tool = self.tool_use("AskUserQuestion", input.clone());
                self.request(tool, "AskUserQuestion", input);
            }
            "form" => {
                let input = json!({"questions": [
                    {
                        "question": "Which runner should the workflow use?",
                        "header": "Runner",
                        "options": [
                            {"label": "ubuntu-latest", "description": "GitHub hosted"},
                            {"label": "self-hosted", "description": "The build box"},
                        ],
                        "multiSelect": false,
                    },
                    {
                        "question": "Which targets should it build?",
                        "header": "Targets",
                        "options": [
                            {"label": "Linux", "description": "x86_64 and arm64"},
                            {"label": "macOS", "description": "Universal binary"},
                            {"label": "Windows", "description": "MSVC"},
                        ],
                        "multiSelect": true,
                    },
                    {
                        "question": "Where should releases go?",
                        "header": "Publish",
                        "options": [
                            {"label": "GitHub Releases", "description": "Attached to the tag"},
                            {"label": "crates.io", "description": "The library only"},
                        ],
                        "multiSelect": false,
                    },
                ]});
                let tool = self.tool_use("AskUserQuestion", input.clone());
                self.request(tool, "AskUserQuestion", input);
            }
            "rate-limit" => {
                let resets = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + 3600;
                self.emit(json!({
                    "type": "rate_limit_event",
                    "rate_limit_info": {"status": "rejected", "resetsAt": resets,
                        "rateLimitType": "five_hour"},
                    "session_id": self.sid,
                }));
                self.rejected = true;
                self.text("You've hit your limit.");
                self.result(json!({"is_error": true, "result": "You've hit your limit.",
                    "terminal_reason": "completed"}));
            }
            "fail" => self.result(json!({
                "is_error": true,
                "result": "API Error: 500 {\"type\":\"error\",\"error\":{\"type\":\"api_error\",\"message\":\"Internal server error\"}}",
                "terminal_reason": "completed",
            })),
            "interrupt" => {
                self.text("Starting on that now, first reading");
                self.result(json!({"subtype": "error_during_execution",
                    "is_error": true, "terminal_reason": "aborted_streaming"}));
            }
            "long" => self.long(),
            // The rest of the prompt as the reply, Markdown and all.
            "say" => {
                let reply = text.trim_start().strip_prefix("say").unwrap_or_default();
                self.text(reply.trim());
                self.success();
            }
            // The model loads a skill, then works by it.
            "skill" => {
                let args = "how the sidebar groups projects, UX and all";
                self.skill(args);
                let grep = self.tool_use("Grep", json!({"pattern": "fn project_rows"}));
                self.tool_result(&grep, "src/sidebar/model.rs:212", false);
                self.text("Phase 1, the branches: what a project is when two worktrees share a repo, and where an archived session goes.");
                self.success();
            }
            // The model tries a skill only the user may start, and one
            // that doesn't exist.
            "skill-fail" => {
                let tool = self.tool_use("Skill", json!({"skill": SKILL, "args": "sidebar project grouping"}));
                self.tool_result(&tool, &format!("<tool_use_error>Skill {SKILL} cannot be used with Skill tool due to disable-model-invocation. Ask the user to run /{SKILL} themselves.</tool_use_error>"), true);
                let tool = self.tool_use("Skill", json!({"skill": "deploy-preview"}));
                self.tool_result(&tool, "<tool_use_error>Unknown skill: deploy-preview</tool_use_error>", true);
                let just = self.tool_use("Bash", json!({"command": "just --list"}));
                self.tool_result(&just, "check\ndemo-app\nrelease", false);
                self.text(&format!("`{SKILL}` can only be started by you; run `/{SKILL} sidebar project grouping` and I'll follow it."));
                self.success();
            }
            // A typed skill: claude's stdout carries no instructions for
            // it, and the model goes straight to work.
            _ if typed.is_some() => {
                let input = json!({"query": "select:AskUserQuestion", "max_results": 1});
                let search = self.tool_use("ToolSearch", input);
                self.tool_result(&search, "No matching deferred tools found", false);
                let ls = self.tool_use("Bash", json!({"command": "ls src && grep -rn session src | head -30"}));
                self.tool_result(&ls, "main.rs\nsessions.rs\nsrc/sessions.rs:12: pub fn purge()", false);
                self.text("Phase 1, the branches: which backends keep sessions, and what purging one removes.");
                self.success();
            }
            "context" => {
                let percent: u64 = text
                    .split_whitespace()
                    .nth(1)
                    .and_then(|p| p.parse().ok())
                    .unwrap_or(50);
                self.context = WINDOW * percent.min(100) / 100;
                self.text("Done. Everything is in place.");
                self.success();
            }
            "tasks" => {
                self.todos(&text);
                match text.split_whitespace().nth(2) {
                    Some("run") => {
                        let tool = self.tool_use("Bash", json!({"command": "cargo test"}));
                        self.open = Some(Open::Work { tool });
                    }
                    Some("wait") => {
                        let input = json!({"command": "cargo test --workspace"});
                        let tool = self.tool_use("Bash", input.clone());
                        self.request(tool, "Bash", input);
                    }
                    _ => self.success(),
                }
            }
            "run" => {
                let command = text.trim_start().strip_prefix("run").unwrap_or_default().trim();
                let tool = self.tool_use("Bash", json!({"command": command}));
                let mut sh = std::process::Command::new("sh");
                sh.args(["-c", command]).current_dir(&self.cwd);
                // SAFETY: setsid is async-signal-safe.
                unsafe {
                    std::os::unix::process::CommandExt::pre_exec(&mut sh, || {
                        libc::setsid();
                        Ok(())
                    });
                }
                let out = sh.output();
                let (text, error) = match out {
                    Ok(o) => (
                        String::from_utf8_lossy(&[o.stdout, o.stderr].concat())
                            .trim_end()
                            .to_owned(),
                        !o.status.success(),
                    ),
                    Err(e) => (e.to_string(), true),
                };
                self.tool_result(&tool, &text, error);
                self.text("Done.");
                self.success();
            }
            "background" => {
                let command = (text.trim_start().strip_prefix("background"))
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let input = json!({"command": command, "run_in_background": true});
                let tool = self.tool_use("Bash", input);
                let mut sh = std::process::Command::new("sh");
                sh.args(["-c", &command])
                    .current_dir(&self.cwd)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                // SAFETY: setsid is async-signal-safe.
                unsafe {
                    std::os::unix::process::CommandExt::pre_exec(&mut sh, || {
                        libc::setsid();
                        Ok(())
                    });
                }
                let task = format!("b{}", self.next());
                match sh.spawn() {
                    Ok(child) => {
                        self.background.push((task.clone(), child));
                        self.emit(json!({"type": "system", "subtype": "task_started",
                            "task_id": task, "tool_use_id": tool, "description": command,
                            "task_type": "local_bash", "is_backgrounded": true,
                            "session_id": self.sid}));
                        let note = format!("Command running in background with ID: {task}.");
                        self.tool_result(&tool, &note, false);
                    }
                    Err(e) => self.tool_result(&tool, &e.to_string(), true),
                }
                self.text("Started.");
                self.success();
            }
            "work" => {
                let tool = self.tool_use("Bash", json!({"command": "cargo build --release"}));
                self.open = Some(Open::Work { tool });
            }
            "think" => self.think(),
            "worklog" => self.worklog(),
            "mcp" => self.mcp(),
            "subagent" => {
                let secs: u64 = text
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(10)
                    .min(600);
                let input = json!({"description": "Survey the callers",
                    "prompt": "List the callers of parse.", "subagent_type": "Explore"});
                let tool = self.tool_use("Task", input);
                let task = format!("agent-{}", self.next());
                self.emit(json!({"type": "system", "subtype": "task_started",
                    "task_id": task, "tool_use_id": tool, "description": "Survey the callers",
                    "task_type": "local_agent", "session_id": self.sid}));
                std::thread::sleep(std::time::Duration::from_secs(secs));
                self.emit(json!({"type": "system", "subtype": "task_notification",
                    "task_id": task, "tool_use_id": tool, "status": "completed",
                    "session_id": self.sid}));
                self.tool_result(&tool, "Three callers: main, repl and tests.", false);
                self.text("The parser has three callers.");
                self.success();
            }
            "stream" => {
                let mut args = text.split_whitespace().skip(1).map(|a| a.parse::<u64>().ok());
                let items = args.next().flatten().unwrap_or(100).min(10_000);
                let pause = args.next().flatten().unwrap_or(20).min(1_000);
                self.stream(&list_reply(items), std::time::Duration::from_millis(pause));
                self.success();
            }
            "replay" => {
                // A reply recorded from claude: `{"deltas": [{"t": ms,
                // "text": ...}]}`, its deltas sent at their times, the
                // times stretched by an optional factor.
                let mut args = text.split_whitespace().skip(1);
                let path = args.next().unwrap_or_default();
                let slow = args.next().and_then(|a| a.parse::<f64>().ok()).unwrap_or(1.);
                let recorded: Value = std::fs::read_to_string(path)
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_else(|| fail(&format!("no recording at {path}")));
                let deltas = recorded["deltas"].as_array().cloned().unwrap_or_default();
                let start = std::time::Instant::now();
                let deltas = deltas.iter().map(|d| {
                    let at = d["t"].as_f64().unwrap_or(0.) * slow;
                    let due = start + std::time::Duration::from_secs_f64(at / 1000.);
                    (due, d["text"].as_str().unwrap_or_default().to_owned())
                });
                self.stream_deltas(deltas);
                self.success();
            }
            _ => {
                self.text("Done. Everything is in place.");
                self.success();
            }
        }
    }

    /// The `system/init` that starts each turn.
    fn init(&mut self) {
        self.emit(json!({
            "type": "system", "subtype": "init", "cwd": self.cwd, "session_id": self.sid,
            "tools": ["Bash", "Read", "Edit", "Grep", "AskUserQuestion", "Skill", "ToolSearch"],
            "model": self.model, "permissionMode": self.mode,
            "slash_commands": slash_commands(), "skills": [SKILL],
        }));
    }

    /// Replays the slash command `name` (with its `/`) of prompt `frame`
    /// as claude does, in its tags, and records it.
    fn command_echo(&mut self, frame: &Value, name: &str) {
        let bare = name.trim_start_matches('/');
        let text = format!(
            "<command-name>{name}</command-name>\n            \
             <command-message>{bare}</command-message>\n            <command-args></command-args>"
        );
        let echo = json!({"type": "user", "message": {"role": "user", "content": text},
            "session_id": self.sid, "parent_tool_use_id": null, "uuid": frame["uuid"],
            "isReplay": true});
        self.record(&echo);
        self.emit(echo);
    }

    /// A local command's output, replayed as claude does.
    fn command_output(&mut self, stream: &str, text: &str) {
        let n = self.next();
        self.emit(json!({"type": "user", "message": {"role": "user",
            "content": format!("<local-command-{stream}>{text}</local-command-{stream}>")},
            "session_id": self.sid, "parent_tool_use_id": null, "uuid": format!("o{n}"),
            "isReplay": true}));
    }

    /// Ends a local command's turn, which made no model call.
    fn command_result(&mut self, name: &str) {
        self.result(
            json!({"is_error": false, "result": "", "terminal_reason": "completed",
            "num_turns": 0, "local_command": name.trim_start_matches('/'),
            "usage": {"input_tokens": 0, "output_tokens": 0}}),
        );
    }

    /// A `command_lifecycle` frame for prompt `frame` in `state`, which
    /// claude sends around each command; a `started` one starts its turn.
    fn lifecycle(&mut self, frame: &Value, state: &str) {
        let n = self.next();
        self.emit(
            json!({"type": "command_lifecycle", "command_uuid": frame["uuid"],
            "state": state, "uuid": format!("l{n}"), "session_id": self.sid}),
        );
    }

    /// `/clear`: a new session takes over from the next frame on.
    fn clear(&mut self, frame: &Value, name: &str) {
        self.lifecycle(frame, "started");
        let n = self.next();
        let (session, conversation) = (
            format!("c1ea0000-0000-4000-8000-{n:012x}"),
            format!("c0e00000-0000-4000-8000-{n:012x}"),
        );
        self.emit(
            json!({"type": "conversation_reset", "new_conversation_id": conversation,
            "uuid": conversation, "trigger": "clear", "user_message_uuid": frame["uuid"],
            "session_id": self.sid}),
        );
        self.transcript =
            (self.transcript.take()).map(|path| path.with_file_name(format!("{session}.jsonl")));
        self.sid = session;
        self.last = None;
        self.talked = false;
        self.context = 18_000;
        self.init();
        self.command_echo(frame, name);
        self.command_result(name);
        self.lifecycle(frame, "completed");
    }

    /// `/compact`: summarizes the conversation, or fails with none.
    fn compact(&mut self, frame: &Value) {
        self.lifecycle(frame, "started");
        self.init();
        let status = |fields: Value| {
            let mut status = json!({"type": "system", "subtype": "status"});
            for (key, value) in fields.as_object().unwrap() {
                status[key] = value.clone();
            }
            status
        };
        let mut compacting = status(json!({"status": "compacting"}));
        compacting["session_id"] = json!(self.sid);
        self.emit(compacting);
        std::thread::sleep(COMPACT_PAUSE);
        if !self.talked {
            const ERROR: &str = "Not enough messages to compact.";
            self.emit(status(json!({"status": null, "compact_result": "failed",
                "compact_error": ERROR, "session_id": self.sid})));
            self.command_output("stderr", &format!("Error: {ERROR}"));
        } else {
            self.emit(status(json!({"status": null, "compact_result": "success",
                "session_id": self.sid})));
            let pre = self.context;
            let post = pre / 6;
            self.context = post;
            let n = self.next();
            self.emit(json!({"type": "system", "subtype": "compact_boundary",
                "session_id": self.sid, "uuid": format!("b{n}"),
                "compact_metadata": {"trigger": "manual", "pre_tokens": pre,
                    "post_tokens": post}}));
            self.record(&json!({"type": "system", "subtype": "compact_boundary",
                "content": "Conversation compacted", "uuid": format!("b{n}"),
                "compactMetadata": {"trigger": "manual", "preTokens": pre,
                    "postTokens": post}}));
            self.command_output("stdout", "Compacted ");
        }
        self.command_echo(frame, "/compact");
        self.command_result("/compact");
        self.lifecycle(frame, "completed");
    }

    fn control_request(&mut self, frame: &Value) {
        let id = frame["request_id"].clone();
        let request = &frame["request"];
        if request["subtype"] == "stop_task"
            && let Some(at) = (self.background.iter())
                .position(|(task, _)| request["task_id"].as_str() == Some(task))
        {
            let (task, mut child) = self.background.remove(at);
            // SAFETY: the child leads a session, so its group is its own.
            unsafe { libc::killpg(child.id() as i32, libc::SIGTERM) };
            let _ = child.wait();
            self.emit(json!({"type": "system", "subtype": "task_notification",
                "task_id": task, "status": "stopped", "session_id": self.sid}));
        }
        let answer = if request["subtype"] == "get_context_usage" {
            self.context_usage()
        } else if request["subtype"] == "mcp_status" && !self.mcp_fixture {
            json!({"mcpServers":[]})
        } else if request["subtype"] == "mcp_status" {
            json!({"mcpServers":[
                {"name":"calendar","status":if self.authenticated {"connected"} else {"needs-auth"},"config":{"type":"http","headers":{"Authorization":"private-fixture"}}},
                {"name":"notes","status":"pending"},
                {"name":"search","status":"failed","error":"private-fixture"}
            ]})
        } else if request["subtype"] == "mcp_authenticate" && request["serverName"] == "calendar" {
            if self.authenticated {
                json!({"requiresUserAction":false})
            } else {
                self.authenticated = true;
                json!({"authUrl":"https://login.example.invalid/oauth?state=private-fixture","requiresUserAction":true})
            }
        } else if request["subtype"] == "mcp_oauth_callback_url" {
            assert_eq!(request["serverName"], "calendar");
            assert!(
                request["callbackUrl"]
                    .as_str()
                    .is_some_and(|s| s.contains("code="))
            );
            self.authenticated = false;
            json!({})
        } else if request["subtype"] == "mcp_reconnect" && request["serverName"] == "calendar" {
            self.authenticated = true;
            json!({})
        } else if request["subtype"] == "initialize" {
            let mut answer = commands();
            if self.fast {
                answer["fast_mode_state"] = json!("on");
                answer
                    .as_object_mut()
                    .unwrap()
                    .remove("fast_mode_disabled_reason");
            }
            answer
        } else if let Some(alias) = request["model"].as_str()
            && request["subtype"] == "set_model"
        {
            self.model = resolve(alias);
            json!({"model": self.model})
        } else if let Some(mode) = request["mode"].as_str()
            && request["subtype"] == "set_permission_mode"
        {
            if mode == "auto"
                && settings().is_some_and(|s| s["permissions"]["disableAutoMode"] == "disable")
            {
                self.emit(json!({"type": "control_response", "response": {
                    "subtype": "error", "request_id": id, "error_code": "auto_mode_settings",
                    "error": "Cannot set permission mode to auto: auto mode disabled by settings"
                }}));
                return;
            }
            self.mode = mode.to_owned();
            json!({"mode": mode})
        } else if request["subtype"] == "get_settings" {
            settings_answer(&self.model, self.effort.as_deref())
        } else if request["subtype"] == "apply_flag_settings" {
            if let Some(fast) = request["settings"]["fastMode"].as_bool() {
                self.fast = fast;
            }
            if let Some(effort) = request["settings"]["effortLevel"].as_str() {
                self.effort = Some(effort.to_owned());
            }
            json!({})
        } else {
            json!({})
        };
        self.emit(json!({"type": "control_response",
            "response": {"subtype": "success", "request_id": id, "response": answer}}));
        if request["subtype"] != "interrupt" {
            return;
        }
        // One aimed at other prompts' turns is stale.
        if let Some(uuids) = request["for_user_message_uuids"].as_array()
            && !self
                .prompt
                .as_ref()
                .is_some_and(|uuid| uuids.contains(uuid))
        {
            return;
        }
        let tool = match self.open.take() {
            None => return,
            Some(Open::Request { id, tool, .. }) => {
                self.emit(json!({"type": "control_cancel_request", "request_id": id}));
                tool
            }
            Some(Open::Work { tool }) => tool,
        };
        let n = self.next();
        self.emit(
            json!({"type": "user", "message": {"role": "user", "content": [{
            "tool_use_id": tool, "type": "tool_result", "is_error": true,
            "content": "The user doesn't want to proceed with this tool use.",
        }]}, "tool_result_meta": [{"id": tool, "non_execution_kind": "user-rejected"}],
            "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("r{n}")}),
        );
        self.result(
            json!({"subtype": "error_during_execution", "is_error": true,
            "terminal_reason": "aborted_tools"}),
        );
    }

    /// A `get_context_usage` answer, in claude's shape: a fixed system
    /// part and the rest of the context as messages.
    fn context_usage(&self) -> Value {
        const SYSTEM: u64 = 12_400;
        let total = self.context.max(SYSTEM);
        let used = |id: &str, name: &str, tokens: u64| json!({"id": id, "name": name, "tokens": tokens, "kind": "used"});
        json!({
            "categories": [
                used("system_prompt", "System prompt", 3_400),
                used("system_tools", "System tools", SYSTEM - 3_400),
                used("messages", "Messages", total - SYSTEM),
                {"id": "free_space", "name": "Free space", "tokens": WINDOW - total,
                 "kind": "free"},
            ],
            "totalTokens": total,
            "maxTokens": WINDOW,
            "autoCompactThreshold": WINDOW - 33_000,
            "isAutoCompactEnabled": true,
        })
    }

    fn control_response(&mut self, frame: &Value) {
        let response = &frame["response"];
        let Some(Open::Request {
            tool, name, then, ..
        }) = self.open.take_if(
            |open| matches!(open, Open::Request { id, .. } if response["request_id"] == *id),
        )
        else {
            return;
        };
        // As claude does, which tells the reader how it was answered.
        self.emit(frame.clone());
        let answer = &response["response"];
        if matches!(name.as_str(), "mcp-form" | "mcp-url") {
            let accepted = answer["action"] == "accept";
            self.tool_result(
                &tool,
                if accepted { "Accepted" } else { "Skipped" },
                !accepted,
            );
            self.text(if accepted {
                "Request accepted."
            } else {
                "Request skipped."
            });
            self.success();
            return;
        }
        if answer["behavior"] == "allow" && name == "ExitPlanMode" {
            self.mode = "default".to_owned();
            self.emit(
                json!({"type": "system", "subtype": "status", "status": null,
                "permissionMode": self.mode, "session_id": self.sid}),
            );
        }
        if answer["behavior"] == "allow" {
            let output = match &answer["updatedInput"]["answers"] {
                Value::Null => "test result: ok. 42 passed; 0 failed".to_owned(),
                answers => format!("The user answered: {answers}"),
            };
            self.tool_result(&tool, &output, false);
            if let Some(work) = then {
                self.open = Some(Open::Work { tool: work });
                return;
            }
            self.text("That worked. All set.");
        } else {
            let message = answer["message"].as_str().unwrap_or("Denied");
            self.tool_result(&tool, message, true);
            // The work it was asked within ends with the turn.
            if let Some(work) = then {
                self.tool_result(&work, message, true);
            }
            self.text("Understood, I won't do that.");
        }
        self.success();
    }

    /// An assistant message with one tool call; returns its id.
    fn tool_use(&mut self, name: &str, input: Value) -> String {
        let id = format!("toolu_{}", self.next());
        let content = json!([{"type": "tool_use", "id": id, "name": name, "input": input}]);
        self.assistant(content);
        id
    }

    fn request(&mut self, tool: String, name: &str, input: Value) {
        let id = format!("req-{}", self.next());
        // A command's request offers a rule for that command, as claude's do.
        let suggestions = match input["command"].as_str() {
            Some(command) => json!([{"type": "addRules", "rules": [
                {"toolName": name, "ruleContent": command},
            ], "behavior": "allow", "destination": "localSettings"}]),
            None => json!([]),
        };
        self.emit(
            json!({"type": "control_request", "request_id": id, "request": {
                "subtype": "can_use_tool", "tool_name": name, "input": input, "tool_use_id": tool,
                "permission_suggestions": suggestions,
            }}),
        );
        self.open = Some(Open::Request {
            id,
            tool,
            name: name.to_owned(),
            then: None,
        });
    }

    /// A `Skill` call loading [`SKILL`] with `args`, its result, and the
    /// instructions claude gives the model with it.
    fn skill(&mut self, args: &str) {
        let tool = self.tool_use("Skill", json!({"skill": SKILL, "args": args}));
        let n = self.next();
        self.emit(json!({"type": "user", "message": {"role": "user", "content": [
            {"tool_use_id": tool, "type": "tool_result", "content": format!("Launching skill: {SKILL}")},
        ]}, "tool_use_result": {"success": true, "commandName": SKILL},
            "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("r{n}")}));
        let n = self.next();
        let text = format!(
            "Base directory for this skill: {}/.claude/skills/{SKILL}\n\n{}",
            self.cwd,
            SKILL_BODY.replace("$ARGUMENTS", args)
        );
        self.emit(
            json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "text", "text": text},
        ]}, "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("s{n}"),
            "isSynthetic": true}),
        );
    }

    fn tool_result(&mut self, tool: &str, output: &str, error: bool) {
        let n = self.next();
        self.emit(
            json!({"type": "user", "message": {"role": "user", "content": [
            {"tool_use_id": tool, "type": "tool_result", "content": output, "is_error": error},
        ]}, "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("r{n}")}),
        );
    }

    fn text(&mut self, text: &str) {
        self.assistant(json!([{"type": "text", "text": text}]));
    }

    /// `text` as claude streams a reply: a message whose one text block
    /// arrives in deltas of a few words, `pause` apart, then the whole
    /// message.
    fn stream(&mut self, text: &str, pause: std::time::Duration) {
        let mut deltas = Vec::new();
        let mut rest = text;
        let mut due = std::time::Instant::now();
        while !rest.is_empty() {
            // About a token's worth of text, cut at a character boundary.
            let mut cut = rest.len().min(24);
            while !rest.is_char_boundary(cut) {
                cut += 1;
            }
            let (delta, after) = rest.split_at(cut);
            rest = after;
            deltas.push((due, delta.to_owned()));
            due += pause;
        }
        self.stream_deltas(deltas);
    }

    /// A message whose one text block arrives as `deltas`, each sent when
    /// it is due, then the whole message.
    fn stream_deltas(&mut self, deltas: impl IntoIterator<Item = (std::time::Instant, String)>) {
        let n = self.next();
        let id = format!("msg_{n}");
        let sid = self.sid.clone();
        let event = |event: Value| {
            json!({"type": "stream_event", "event": event, "parent_tool_use_id": null,
                "session_id": sid, "uuid": format!("{id}-e")})
        };
        self.emit(event(
            json!({"type": "message_start", "message": {"id": id}}),
        ));
        self.emit(event(json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "text", "text": ""}})));
        let mut text = String::new();
        for (due, delta) in deltas {
            std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
            self.emit(event(json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "text_delta", "text": delta}})));
            text.push_str(&delta);
        }
        self.emit(event(json!({"type": "content_block_stop", "index": 0})));
        let usage = self.usage();
        let message = json!({"type": "assistant", "message": {
            "model": self.model, "id": id, "type": "message",
            "role": "assistant", "content": [{"type": "text", "text": text}], "usage": usage,
        }, "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("{id}-u")});
        self.record(&message);
        self.emit(message);
        self.emit(event(json!({"type": "message_stop"})));
    }

    fn assistant(&mut self, content: Value) {
        let n = self.next();
        let usage = self.usage();
        let message = json!({"type": "assistant", "message": {
            "model": self.model, "id": format!("msg_{n}"), "type": "message",
            "role": "assistant", "content": content, "usage": usage,
        }, "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("msg_{n}-u")});
        self.record(&message);
        self.emit(message);
    }

    /// The `think` turn.
    fn think(&mut self) {
        let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        let call = |this: &mut Self, command: &str, ms, output: &str, error| {
            pause(600);
            let tool = this.tool_use("Bash", json!({"command": command}));
            pause(ms);
            this.tool_result(&tool, output, error);
        };
        call(
            self,
            "systemctl status sddm --no-pager",
            1400,
            "● sddm.service - Simple Desktop Display Manager\n     Loaded: loaded (/usr/lib/systemd/system/sddm.service; enabled)\n     Active: active (running) since Tue 09:12:44 EET; 2h 11min ago",
            false,
        );
        call(
            self,
            "journalctl -b -u sddm -n 40 --no-pager",
            2600,
            "sddm[812]: Display server started.\nsddm[812]: Greeter session started successfully\nsddm[812]: Authenticated successfully\nsddm[812]: Session started true",
            false,
        );
        pause(600);
        self.thinking("", 1600);
        call(
            self,
            "cat /var/log/Xorg.0.log",
            900,
            "cat: /var/log/Xorg.0.log: No such file or directory",
            true,
        );
        pause(600);
        self.thinking("No Xorg log, so the session runs on Wayland. sddm logs a successful login, so the greeter handed over and the compositor must have died right after. kwin_wayland's own journal should say why.", 3800);
        call(
            self,
            "journalctl -b _COMM=kwin_wayland -n 30 --no-pager",
            2900,
            "kwin_wayland[1419]: Failed to open drm device at /dev/dri/card1\nkwin_wayland[1419]: DRM master not available: Permission denied\nkwin_wayland[1419]: No suitable DRM devices have been found",
            false,
        );
        pause(700);
        self.stream("sddm is fine: it starts, you log in, and it hands over. Then `kwin_wayland` exits at once because it cannot open `/dev/dri/card1`: the NVIDIA driver loaded without kernel modesetting. Add `nvidia-drm.modeset=1` to the kernel command line and reboot, or pick the X11 session in sddm until then.", std::time::Duration::from_millis(60));
        self.success();
    }

    /// The `mcp` turn.
    fn mcp(&mut self) {
        let commands = "goto https://example.com/admin/status\nwait 2000\nget url\nget title";
        let browse = self.tool_use("mcp__browsermcp__browser", json!({"commands": commands}));
        self.tool_result(
            &browse,
            "✓ goto https://example.com/admin/status\n✓ wait 2000\n✓ get url\nhttps://example.com/admin/status\n✓ get title\nExample Admin - Status",
            false,
        );
        self.text("The status page loads. Filing the issue and checking the deploy:");
        let file = self.tool_use(
            "mcp__github__create_issue",
            json!({"owner": "example", "repo": "site",
                "title": "Status page title is generic",
                "body": "The admin status page's title is \"Example Admin - Status\".\n\nIt should name the environment.",
                "labels": ["bug", "ui"], "options": {"notify": false, "assignees": []}}),
        );
        let deploy = self.tool_use(
            "mcp__deploy__get_status",
            json!({"service": "site", "region": "eu"}),
        );
        self.tool_result(
            &file,
            "Created issue #42: https://example.com/example/site/issues/42",
            false,
        );
        self.tool_result(
            &deploy,
            "MCP error -32001: request timed out after 30000ms",
            true,
        );
        self.text("Filed the issue; the deploy server timed out.");
        self.success();
    }

    /// The `worklog` turn.
    fn worklog(&mut self) {
        let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        let ran = |this: &mut Self, calls: &[(&str, &str, bool)]| {
            let ids: Vec<String> = (calls.iter())
                .map(|(command, ..)| this.tool_use("Bash", json!({"command": command})))
                .collect();
            pause(500);
            for (id, (_, output, error)) in ids.iter().zip(calls) {
                this.tool_result(id, output, *error);
            }
        };
        self.thinking(
            "The test is flaky only under load, so start from the last failing run's log.",
            500,
        );
        ran(
            self,
            &[(
                "cargo nextest run -p ledger --no-fail-fast 2>&1 | tail -5",
                "FAIL ledger::sync::flush_waits_for_ack\n1 test failed, 211 passed",
                false,
            )],
        );
        self.thinking(
            "It's the flush test again. Look at the test and at how flush waits.",
            400,
        );
        ran(
            self,
            &[
                (
                    "rg -n 'fn flush_waits_for_ack' -A 30 crates/ledger/src",
                    "sync.rs:212: fn flush_waits_for_ack() {",
                    false,
                ),
                (
                    "rg -n 'async fn flush' crates/ledger/src/sync.rs",
                    "88: pub async fn flush(&self) -> Result<()> {",
                    false,
                ),
            ],
        );
        self.text(
            "The test sleeps 50ms for the ack instead of awaiting it. Checking how often it fails:",
        );
        ran(
            self,
            &[(
                "for i in $(seq 20); do cargo nextest run -p ledger flush_waits >/dev/null || echo fail; done | wc -l",
                "6",
                false,
            )],
        );
        self.thinking(
            "Six in twenty. The ack channel is unbounded, so awaiting it is safe.",
            400,
        );
        self.thinking(
            "Before editing, confirm nothing else depends on the sleep.",
            400,
        );
        ran(
            self,
            &[(
                "rg -n 'ACK_GRACE' crates",
                "crates/ledger/src/sync.rs:14: const ACK_GRACE: Duration",
                false,
            )],
        );
        ran(
            self,
            &[(
                "sed -n 205,240p crates/ledger/src/sync.rs",
                "    sleep(ACK_GRACE).await;\n    assert!(acked.load(SeqCst));",
                false,
            )],
        );
        self.thinking(
            "Only the test uses it. Swap the sleep for awaiting the ack and run it again.",
            400,
        );
        ran(
            self,
            &[(
                "cargo nextest run -p ledger flush_waits",
                "error[E0425]: cannot find value `ack_rx` in this scope",
                true,
            )],
        );
        self.thinking("The receiver is named rx in that test.", 300);
        self.thinking("Rename and rerun the loop to make sure it holds.", 300);
        self.text("Fixed the name. Running it twenty times again:");
        ran(
            self,
            &[
                (
                    "cargo nextest run -p ledger flush_waits",
                    "PASS ledger::sync::flush_waits_for_ack",
                    false,
                ),
                (
                    "for i in $(seq 20); do cargo nextest run -p ledger flush_waits >/dev/null || echo fail; done | wc -l",
                    "0",
                    false,
                ),
            ],
        );
        self.thinking("Zero failures in twenty runs.", 300);
        self.thinking("Done: summarise for the user.", 300);
        self.stream("The flush test slept 50ms for an ack instead of awaiting it, so it failed about one run in three under load. It now awaits the ack on its channel, and twenty runs in a row pass.", std::time::Duration::from_millis(40));
        self.success();
    }

    /// A thinking block as claude streams one over about `ms`: `text` in
    /// deltas of a few words, then a signature, then the whole message.
    /// With no text, only the signature streams.
    fn thinking(&mut self, text: &str, ms: u64) {
        let n = self.next();
        let id = format!("msg_{n}");
        let sid = self.sid.clone();
        let event = |event: Value| {
            json!({"type": "stream_event", "event": event, "parent_tool_use_id": null,
                "session_id": sid, "uuid": format!("{id}-e")})
        };
        self.emit(event(
            json!({"type": "message_start", "message": {"id": id}}),
        ));
        self.emit(event(json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "thinking", "thinking": "", "signature": ""}})));
        let words: Vec<&str> = text.split_inclusive(' ').collect();
        let chunks: Vec<String> = words.chunks(3).map(|c| c.concat()).collect();
        let pause = std::time::Duration::from_millis(ms / (chunks.len() as u64 + 1));
        for chunk in &chunks {
            std::thread::sleep(pause);
            self.emit(event(json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "thinking_delta", "thinking": chunk}})));
        }
        std::thread::sleep(pause);
        self.emit(event(json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "signature_delta", "signature": "c2lnbmF0dXJl"}})));
        self.emit(event(json!({"type": "content_block_stop", "index": 0})));
        let usage = self.usage();
        let message = json!({"type": "assistant", "message": {
            "model": self.model, "id": id, "type": "message", "role": "assistant",
            "content": [{"type": "thinking", "thinking": text, "signature": "c2lnbmF0dXJl"}],
            "usage": usage,
        }, "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("{id}-u")});
        self.record(&message);
        self.emit(message);
        self.emit(event(json!({"type": "message_stop"})));
    }

    /// A model call's usage, mostly read from the cache; the next call's
    /// context holds this one's output too.
    fn usage(&mut self) -> Value {
        let context = self.context;
        self.context = (context + 900).min(WINDOW);
        json!({"input_tokens": 3, "cache_creation_input_tokens": 900,
            "cache_read_input_tokens": context.saturating_sub(903), "output_tokens": 60})
    }

    fn success(&mut self) {
        self.result(json!({"is_error": false, "result": "", "terminal_reason": "completed"}));
    }

    /// Ends the turn with a `result` carrying `fields`.
    fn result(&mut self, fields: Value) {
        self.open = None;
        let mut result = json!({"type": "result", "subtype": "success", "stop_reason": "end_turn",
            "num_turns": 1, "session_id": self.sid,
            "modelUsage": {self.model.clone(): {"contextWindow": WINDOW}}});
        for (key, value) in fields.as_object().unwrap() {
            result[key] = value.clone();
        }
        self.emit(result);
    }

    /// A `TodoWrite` call of ten tasks, as many done as the second word of
    /// `prompt` says and the next in progress.
    fn todos(&mut self, prompt: &str) {
        const TASKS: [&str; 10] = [
            "Read the existing worktree listing code",
            "Add the PR lookup to the list command",
            "Cache PR results per branch",
            "Show checks in the JSON output",
            "Handle repositories without a remote",
            "Write tests for the PR column, covering forks, drafts, closed PRs and branches whose upstream was deleted since the last fetch",
            "Update the README's list section",
            "Run the whole test suite",
            "Fix clippy warnings",
            "Write the changelog entry",
        ];
        let done: usize = prompt
            .split_whitespace()
            .nth(1)
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let todos: Vec<Value> = TASKS
            .iter()
            .enumerate()
            .map(|(i, task)| {
                let status = match i.cmp(&done) {
                    std::cmp::Ordering::Less => "completed",
                    std::cmp::Ordering::Equal => "in_progress",
                    std::cmp::Ordering::Greater => "pending",
                };
                json!({"content": task, "status": status, "activeForm": task})
            })
            .collect();
        let tool = self.tool_use("TodoWrite", json!({"todos": todos}));
        self.tool_result(&tool, "Todos have been modified successfully.", false);
    }

    /// Thirty tool calls across a dozen files, with notes between them.
    fn long(&mut self) {
        self.text("I'll go through the modules one by one, testing as I go.");
        for i in 1..=10 {
            let file = format!("src/module_{i}.rs");
            let read = self.tool_use("Read", json!({"file_path": file}));
            self.tool_result(&read, "pub fn run() {\n    todo!()\n}", false);
            let edit = self.tool_use(
                "Edit",
                json!({"file_path": file, "old_string": "    todo!()",
                    "new_string": format!("    println!(\"module {i}\");")}),
            );
            self.tool_result(&edit, "The file was updated.", false);
            let test = self.tool_use("Bash", json!({"command": format!("cargo test module_{i}")}));
            if i % 4 == 0 {
                self.tool_result(&test, "test result: FAILED. 2 passed; 1 failed", true);
                self.text(&format!(
                    "Module {i} has a failing test; fixing the assertion."
                ));
            } else if i == 10 {
                // The last run lists every test: output taller than its
                // well, which scrolls.
                let mut out = String::from("running 24 tests\n");
                for t in 1..=24 {
                    out.push_str(&format!("test module_{i}::case_{t} ... ok\n"));
                }
                out.push_str("\ntest result: ok. 24 passed; 0 failed");
                self.tool_result(&test, &out, false);
            } else {
                self.tool_result(&test, "test result: ok. 3 passed; 0 failed", false);
            }
        }
        self.text("## Summary\n\nTidied **ten modules**: each `todo!()` now prints its name, and the tests pass.");
        self.success();
    }
}

/// A reply of a numbered list of `items` items, as agents write long
/// plans: bold titles, inline code, links, nested bullets and, every few
/// items, a code block inside the item.
fn list_reply(items: u64) -> String {
    let mut text = String::from(
        "Here is the plan, step by step. Each `cfg[key]: value` pair stays as it is.\n\n",
    );
    for i in 1..=items {
        text.push_str(&format!(
            "{i}. **Update `module_{i}`**: read its [docs](https://example.com/{i}), move the \
             parsing into `parse_{i}()` and keep the old entry point working.\n"
        ));
        // Nested blocks line up with the item's text.
        let pad = " ".repeat(format!("{i}. ").len());
        if i % 3 == 0 {
            text.push_str(&format!(
                "{pad}- check the callers of `run_{i}`\n{pad}- rerun the tests for step {i}\n"
            ));
        }
        if i % 5 == 0 {
            text.push_str(&format!(
                "\n{pad}```rust\n{pad}pub fn parse_{i}(input: &str) -> Result<Value> {{\n{pad}    \
                 let value = input.trim().parse()?;\n{pad}    Ok(value)\n{pad}}}\n{pad}```\n"
            ));
        }
        text.push('\n');
    }
    text.push_str("That covers every module.");
    text
}

/// The skill the fake has, which only the user may start.
const SKILL: &str = "grill";

/// [`SKILL`]'s SKILL.md, as claude gives it to the model: `$ARGUMENTS` is
/// what the skill was given.
const SKILL_BODY: &str =
    "Turn an idea into a concrete design by deciding the chosen approach branch by branch.

User idea: $ARGUMENTS

## Phase 1 — Map the branches

List every decision the idea forces. One line each, no answers yet.
Group them by the part of the product they touch.

## Phase 2 — Decide

Take the branches in order. For each, propose one answer and the
reason for it, then ask the user to confirm or change it.

- Prefer the answer that removes a concept over one that adds one.
- Name what each answer rules out.
- Stop at the first branch the user wants to discuss.

## Phase 3 — Write it down

Write the decisions as a short design: what changes, what stays,
and what is left open. Keep it under a page.

## Rules

- Never decide two branches at once.
- Never skip a branch because it looks obvious.
- Quote the user's words when they settle a branch.";

/// What `system/init` lists as the commands in force: [`commands`]'.
fn slash_commands() -> Vec<Value> {
    let commands = commands();
    let names = commands["commands"].as_array().into_iter().flatten();
    names.map(|c| c["name"].clone()).collect()
}

/// An `initialize` answer, in claude's shape, cut to its commands and
/// agents: built-ins say so, the user's and the project's end in `(user)`
/// or `(project)`, and a plugin's are named and marked with it.
pub(super) fn commands() -> Value {
    let command = |name: &str, description: &str, hint: &str| json!({"name": name, "description": description, "argumentHint": hint});
    let builtin = |name: &str, description: &str, hint: &str| json!({"name": name, "description": description, "argumentHint": hint, "builtin": true});
    json!({
        "models": [
            {"value":"opus","resolvedModel":resolve("opus"),"supportsFastMode":true},
            {"value":"fable","resolvedModel":resolve("fable"),"supportsFastMode":true},
            {"value":"haiku","resolvedModel":resolve("haiku")},
            {"value":"sonnet","resolvedModel":resolve("sonnet")}
        ],
        "fast_mode_state":"off",
        "fast_mode_disabled_reason":"sdk_opt_in_required",
        "commands": [
            command("release", "Bump the version, write the changelog and tag (project)", "<version>"),
            command("fix-ci", "Read the failing checks and fix what they point at (project)", "[pr]"),
            command("commit", "Stage and commit the current changes (user)", ""),
            command("explain", "Explain a function and everything that calls it (user)", "<symbol>"),
            command("docs:writing", "(docs) Write or rewrite reader-facing docs", ""),
            command(SKILL, "Turn an idea into a concrete design by deciding the chosen approach branch by branch. (user)", "<idea>"),
            builtin("compact", "Clear conversation history but keep a summary in context", "<optional custom summarization instructions>"),
            builtin("review", "Review a pull request", "[pr]"),
            builtin("simplify", "Review changed code for reuse, quality and efficiency", ""),
            builtin("context", "Visualize current context usage as a colored grid", ""),
            builtin("model", "Set the AI model for Claude Code", "[model]"),
            builtin("init", "Initialize a new CLAUDE.md file with codebase documentation", ""),
        ],
        "agents": [
            {"name": "Explore", "description": "Fast read-only search agent for locating code", "model": "inherit"},
            {"name": "general-purpose", "description": "General-purpose agent for multi-step tasks"},
        ],
    })
}

/// Exits as a Claude Code that can't start does.
fn fail(message: &str) -> ! {
    eprintln!("fake-claude: {message}");
    std::process::exit(1)
}
