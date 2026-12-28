//! `### respond`: answers prompts until stdin closes, so a running agent
//! can be made to raise any Focus cause again and again.
//!
//! The first word of each prompt, after a note of chasm's and the header it
//! puts on another agent's message, picks the turn; any other prompt
//! completes like `done`:
//!
//! - `approval`: asks to run a Bash command and waits for the answer.
//! - `flagged [N]`: asks to run a delete claude's safety check flags as
//!   possibly dangerous (`decision_reason_type` `safetyCheck`), whatever
//!   the mode, as claude does. Each denial has it write the delete
//!   another way: `N` in all (1 if not given) that the check flags too,
//!   then one it passes, which runs, and the turn completes.
//! - `plan [N]`: asks to leave plan mode with a plan (`ExitPlanMode`),
//!   of two steps or a long one of `N` (at most 200), and waits for the
//!   answer. Approving it leaves plan mode for `default`, or for the mode
//!   a `setMode` permission update in the answer names, as claude does.
//!   Denied with feedback (any message but the generic denial chasm sends
//!   without one), it revises the plan by it and asks again.
//! - `plan: TEXT`: asks the same with `TEXT` as the plan.
//! - `question`: asks an `AskUserQuestion` question and waits for the
//!   answer.
//! - `form`: asks three `AskUserQuestion` questions at once, the second
//!   taking any number of answers, and waits for the answers.
//! - `rate-limit [MINUTES]`: is rejected by the rate limit, which resets in
//!   that many minutes (60), and fails.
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
//!   do, the shell runs in a session of its own. Once it has run for
//!   [`FOREGROUND_TASK`], or a file `task` is in `FAKE_CLAUDE_DIR`, which
//!   it deletes, the call is a `local_bash` task in the foreground until
//!   it ends, as claude's is.
//! - `background COMMAND`: starts COMMAND likewise as a Bash call run in
//!   the background, a `local_bash` task, and completes at once. A
//!   `stop_task` control request for the task ends its session with
//!   SIGTERM and reports the task stopped, as does closing stdin. Once COMMAND ends by itself
//!   and no turn is open, a turn starts without a prompt, as claude's
//!   does, to say so.
//! - `land COMMAND`: writes a report and starts COMMAND as `background`
//!   does, both in one message, and once a file `went` is in `FAKE_CLAUDE_DIR`, which it deletes, or
//!   COMMAND ended, says that it runs and completes. If COMMAND fails, the
//!   turn that starts for its end runs it again likewise, without a report.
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
//! - `subagent S [W]`: runs a subagent for `S` seconds (10 if not given, at
//!   most 600), then completes. With `W`, the `Task` call's input first
//!   streams for `W` seconds (at most 600), as claude writes a long brief.
//!   It reads no input until then.
//! - `agents [MS] [TYPE[:MODEL[:END]]]...`: starts a background subagent
//!   per `TYPE` (one `general-purpose:sonnet` if none is given), each an
//!   `Agent` call run in the background, a `local_agent` task, and
//!   completes at once. `MODEL` is the alias the call asks for; without
//!   one the call names no model and the subagent runs on the lead's.
//!   Each subagent then takes a step every `MS` ms (1000 if not given,
//!   at most 60000) whatever the lead does, in claude's frames: its own
//!   messages, marked with the call and its agent id, a `task_progress`
//!   after each tool call, and at its end `task_updated`,
//!   `task_notification` (its summary the report its last message gave)
//!   and `background_tasks_changed`. `END` is how it ends: `done` (the
//!   default) reads a file, runs a second tool and reports; `ask` asks
//!   to use the second tool first, the request naming the subagent, and
//!   waits for the answer, and denied, reports that instead; `flag` asks
//!   likewise as claude's safety check flags the tool, and denied, runs
//!   it written another way; `fail`
//!   fails at its first model call, before the turn that launched it
//!   ends; `hold` stays in its second tool call until stopped. A
//!   `stop_task` control request for a subagent's task stops it. Once a
//!   subagent has ended and no turn is open, a turn starts without a
//!   prompt, as claude's does, to relay the outcome; its result's
//!   `origin` names the task's run. When stdin closes, the process stays
//!   until no subagent has a step left to take. Subagents take no step
//!   while a turn reads no input. Two rules are the fake's own, for
//!   what no capture of claude shows: stopping a subagent withdraws a
//!   request it has open, and `/clear` ends the subagents at work
//!   without a frame beyond withdrawing theirs.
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
//! transcript, `projects/<dir>/<id>.jsonl` under `CLAUDE_CONFIG_DIR`,
//! `<dir>` naming the directory the session began in
//! (nothing is written without it, or for an id that isn't a plain file
//! name), so chasmd can resume the session. Ids of messages and tool calls
//! are unique across the processes of a directory, so a resumed session's
//! are new. Each assistant message reports its call's usage, the context
//! growing with every message, and each result the model's context
//! window. The transcript chains prompts and assistant messages by
//! `parentUuid`; a process started with `--fork-session` continues a new
//! session id, whose transcript starts as a copy of the resumed one's
//! through the `--resume-session-at` entry (all of it without one), which
//! as in claude has to come after the transcript's last compaction. Each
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
//! an `apply_flag_settings` one is answered after the milliseconds
//! `settings-delay` in `FAKE_CLAUDE_DIR` names, if it does, as claude
//! takes a while to;
//! other control requests are acknowledged. A prompt during an open turn,
//! a steer, is replayed into it.

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// Why the safety check flags a `flagged` turn's delete, in claude's words.
const FLAGGED: &str = "Dangerous rm operation on possibly-empty variable path: $S/*.png in \
     `rm -f $S/*.png` (rewrite it as \"${S:?}\"/*.png or use a literal path)";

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

/// How a background subagent ends.
#[derive(Clone, Copy, PartialEq)]
enum End {
    Done,
    Fail,
    Ask,
    Flag,
    Hold,
}

/// What a background subagent does next.
enum Next {
    /// A step, then.
    Due(Instant),
    /// Nothing until the `can_use_tool` request of this id is answered.
    Asked(String),
    /// Nothing until it is stopped.
    Held,
}

/// A background subagent: an `Agent` call that outlives its turn.
struct Subagent {
    /// Its task's id, which is also its agent id.
    task: String,
    run: String,
    /// The lead's `Agent` call.
    tool: String,
    /// Its `subagent_type`.
    kind: String,
    /// The model its messages report.
    model: String,
    /// Which [`work`] it does.
    work: usize,
    description: &'static str,
    /// The `output_file` its frames name; nothing is written there.
    output: String,
    end: End,
    /// The time between its steps.
    pause: Duration,
    started: Instant,
    /// The steps it has taken.
    step: usize,
    /// Its tool calls so far, the last the one in progress.
    calls: Vec<String>,
    /// Its request was denied.
    denied: bool,
    next: Next,
}

/// What a subagent reports when its request was denied.
const DENIED: &str =
    "I wasn't allowed to take the second step, so I stopped there. Nothing was run or changed.";

/// `frame` with each field of the object `fields` set.
fn with(mut frame: Value, fields: Value) -> Value {
    for (key, value) in fields.as_object().unwrap() {
        frame[key] = value.clone();
    }
    frame
}

impl Subagent {
    /// A frame of its own conversation, marked as claude marks them.
    fn frame(&self, sid: &str, kind: &str, message: Value, uuid: String) -> Value {
        json!({"type": kind, "message": message, "parent_tool_use_id": self.tool,
            "agent_id": self.task, "session_id": sid, "uuid": uuid,
            "subagent_type": self.kind, "task_description": self.description})
    }

    /// A `system` frame about its task, with `fields`.
    fn system(&self, sid: &str, subtype: &str, fields: Value) -> Value {
        let frame = json!({"type": "system", "subtype": subtype, "task_id": self.task,
            "run_id": self.run, "session_id": sid});
        with(frame, fields)
    }

    /// What it has used so far, as its progress and its end report it.
    fn usage(&self) -> Value {
        json!({"total_tokens": 9_800 + 600 * self.step as u64, "tool_uses": self.calls.len(),
            "duration_ms": self.started.elapsed().as_millis() as u64})
    }
}

/// What a background subagent is asked to do.
struct Work {
    description: &'static str,
    prompt: &'static str,
    /// Its two tool calls: the tool, its input, what `task_progress` says
    /// of the call, and its output.
    calls: [(&'static str, Value, &'static str, &'static str); 2],
    report: &'static str,
}

/// The work of the `n`th background subagent of a process in `cwd`.
fn work(n: usize, cwd: &str) -> Work {
    let read = |file: &str| json!({"file_path": format!("{cwd}/{file}")});
    match n % 3 {
        0 => Work {
            description: "Survey the parser's callers",
            prompt: "List every caller of parse and say which of them pass user input.",
            calls: [
                (
                    "Read",
                    read("parser.rs"),
                    "Reading parser.rs",
                    "1\tpub fn parse(input: &str) -> Result<Ast> {\n2\t    Parser::new(input).run()\n3\t}",
                ),
                (
                    "Bash",
                    json!({"command": "rg -n 'parse\\(' .",
                    "description": "List the callers of parse"}),
                    "Running List the callers of parse",
                    "main.rs:41:    let ast = parse(&source)?;\nrepl.rs:17:        match parse(line) {\ntests.rs:9:    parse(\"1 + 2\").unwrap();",
                ),
            ],
            report: "`parse` has three callers:\n\n- `main.rs:41` parses the file named on the command line.\n- `repl.rs:17` parses each line as it is typed.\n- `tests.rs:9` parses a fixed expression.\n\nOnly the REPL passes user input straight in.",
        },
        1 => Work {
            description: "Run the lexer tests",
            prompt: "Run the lexer's tests and report which of them fail, if any.",
            calls: [
                (
                    "Read",
                    read("lexer.rs"),
                    "Reading lexer.rs",
                    "1\tpub fn lex(input: &str) -> Vec<Token> {\n2\t    Lexer::new(input).collect()\n3\t}",
                ),
                (
                    "Bash",
                    json!({"command": "cargo test lexer",
                    "description": "Run the lexer tests"}),
                    "Running Run the lexer tests",
                    "running 12 tests\n\ntest result: ok. 12 passed; 0 failed",
                ),
            ],
            report: "All 12 lexer tests pass. None of them covers an unterminated string, which `lex` returns as one long token.",
        },
        _ => Work {
            description: "Tidy the error messages",
            prompt: "Make the parser's error messages start in lower case, and report what changed.",
            calls: [
                (
                    "Read",
                    read("error.rs"),
                    "Reading error.rs",
                    "1\tpub const UNEXPECTED: &str = \"Unexpected token\";",
                ),
                (
                    "Edit",
                    json!({"file_path": format!("{cwd}/error.rs"),
                    "old_string": "\"Unexpected token\"", "new_string": "\"unexpected token\"",
                    "replace_all": false}),
                    "Editing error.rs",
                    "The file error.rs has been updated successfully.",
                ),
            ],
            report: "Changed one message in `error.rs`: `Unexpected token` now starts in lower case. The others already did.",
        },
    }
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
    /// Which process of its directory this is.
    process: usize,
    /// Numbers ids, so each turn's are new.
    n: u64,
    open: Option<Open>,
    /// Prompts read while a request is open.
    steers: Vec<Value>,
    /// The `uuid` of the prompt that started the last turn.
    prompt: Option<Value>,
    /// Whether the last rate limit status was `rejected`.
    rejected: bool,
    mcp_fixture: bool,
    authenticated: bool,
    /// Input tokens of the next model call.
    context: u64,
    /// The usage of the turn's model calls and of all the process's: input,
    /// written to the cache, read from it, and output.
    turn_used: [u64; 4],
    used: [u64; 4],
    /// The model turns report.
    model: String,
    /// The permission mode `set_permission_mode` gave it.
    mode: String,
    /// The deletes a `flagged` turn has yet to write so that the safety
    /// check flags them.
    flagged: u32,
    /// Whether the safety check flags the next request.
    check: bool,
    /// The effort `apply_flag_settings` gave it.
    effort: Option<String>,
    fast: bool,
    /// The background tasks' ids and shells, each leading a session.
    background: Vec<(String, std::process::Child)>,
    /// The command a `land` turn started, by its task's id.
    landing: Option<(String, String)>,
    /// The conversation has had a turn, so a compaction has something to
    /// summarize.
    talked: bool,
    /// The background subagents at work, in launch order.
    subagents: Vec<Subagent>,
    /// How many background subagents it has launched.
    launched: usize,
    /// The turns owed for subagents that ended: each task's run and what
    /// the turn says of it.
    relays: VecDeque<(String, String)>,
    /// The background commands that ended whose turn is owed: each one's
    /// task and whether it succeeded.
    ended: VecDeque<(String, bool)>,
}

/// How long a foreground Bash call runs before it is a task: claude 2.1's
/// took 3.04 to 3.6 s.
const FOREGROUND_TASK: Duration = Duration::from_secs(3);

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

/// Waits the milliseconds `settings-delay` in `FAKE_CLAUDE_DIR` names, if
/// it does, before an `apply_flag_settings` is answered.
fn settings_delay() {
    let ms = std::env::var_os("FAKE_CLAUDE_DIR")
        .and_then(|dir| {
            std::fs::read_to_string(std::path::Path::new(&dir).join("settings-delay")).ok()
        })
        .and_then(|ms| ms.trim().parse().ok());
    if let Some(ms) = ms {
        std::thread::sleep(Duration::from_millis(ms));
    }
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

/// The file in fake-claude's directory whose presence signs it out.
pub const SIGNED_OUT: &str = "signed-out";

/// `lost-login-<n>` in the fake's directory has the n-th process answer
/// every prompt as signed out, whatever `claude auth status` says.
const LOST_LOGIN: &str = "lost-login";

/// Runs the loop for process `n` of its directory.
pub fn run(n: usize, stdin: impl BufRead + Send + 'static, stdout: &mut impl Write) -> ! {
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
                let projects = std::path::Path::new(&dir).join("projects");
                let name = format!("{id}.jsonl");
                // One begun in another directory goes on where it is.
                (std::fs::read_dir(&projects).into_iter().flatten().flatten())
                    .map(|project| project.path().join(&name))
                    .find(|path| path.is_file())
                    .unwrap_or_else(|| {
                        projects
                            .join(chasm_fake::claude::project_name(&cwd))
                            .join(&name)
                    })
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
        // As Claude Code loads a compacted transcript from its newest
        // boundary on, an entry before one is out of its reach.
        let compacted = text.lines().skip(kept.len()).any(|line| {
            let entry: Value = serde_json::from_str(line).unwrap_or_default();
            entry["type"] == "system" && entry["subtype"] == "compact_boundary"
        });
        if fork
            && let Some(at) = &at
            && (!found || compacted)
        {
            fail(&format!("No message found with message.uuid of: {at}"));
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
        process: n,
        n: n as u64 * 1_000_000,
        open: None,
        steers: Vec::new(),
        prompt: None,
        rejected: false,
        mcp_fixture: false,
        authenticated: false,
        model: start_model(),
        mode: "default".to_owned(),
        flagged: 0,
        check: false,
        effort: None,
        fast: false,
        context: 18_000,
        turn_used: [0; 4],
        used: [0; 4],
        background: Vec::new(),
        landing: None,
        talked: false,
        subagents: Vec::new(),
        launched: 0,
        relays: VecDeque::new(),
        ended: VecDeque::new(),
    };
    // Lines arrive from a thread, so a subagent's step needn't wait for one.
    // The thread is detached: one blocked in a read can't keep the process.
    let (lines, read) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut stdin = stdin;
        loop {
            let mut line = String::new();
            let sent = match stdin.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => lines.send(Ok(line)),
                Err(e) => lines.send(Err(e)),
            };
            if sent.is_err() {
                break;
            }
        }
    });
    loop {
        // The next line, or none once a subagent's step is due.
        let line = match agent.due() {
            None => match read.recv() {
                Ok(line) => Some(line),
                Err(_) => agent.quit(),
            },
            Some(due) => {
                let left = due.saturating_duration_since(Instant::now());
                match read.recv_timeout(left) {
                    Ok(line) => Some(line),
                    Err(RecvTimeoutError::Timeout) => None,
                    // Stdin closed: as claude does, it stays for the
                    // subagents at work.
                    Err(RecvTimeoutError::Disconnected) => {
                        if agent.subagents.is_empty() {
                            agent.quit();
                        }
                        std::thread::sleep(left);
                        None
                    }
                }
            }
        };
        let line = line.map(|line: std::io::Result<String>| line.unwrap());
        if let Some(line) = line
            && let Ok(frame) = serde_json::from_str::<Value>(&line)
        {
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
        agent.advance();
    }
}

/// Ends the background command `child` and what it started.
fn stop(child: &mut std::process::Child) {
    #[cfg(windows)]
    let _ = child.kill();
    // SAFETY: the child leads a session, so its group is its own.
    #[cfg(unix)]
    unsafe {
        libc::killpg(child.id() as i32, libc::SIGTERM)
    };
    let _ = child.wait();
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
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        frame["timestamp"] = chasm_core::crash::iso_time(now.as_secs(), now.subsec_millis()).into();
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

    /// The echo of prompt `frame`, with `content` as claude records it.
    fn replay(&self, frame: &Value, content: Value) -> Value {
        let mut replay = json!({
            "type": "user",
            "message": {"role": "user", "content": content},
            "session_id": self.sid,
            "parent_tool_use_id": null,
            "isReplay": true,
        });
        if let Some(uuid) = frame.get("uuid") {
            replay["uuid"] = uuid.clone();
        }
        replay
    }

    /// Takes the steers that waited on a request into its turn.
    fn take_steers(&mut self) {
        for frame in std::mem::take(&mut self.steers) {
            self.record(&frame);
            let replay = self.replay(&frame, frame["message"]["content"].clone());
            self.emit(replay);
        }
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
        // What chasm puts ahead of a prompt, its own notes and the header of
        // another agent's message, isn't the turn's first word.
        let text = match text.strip_prefix("<chasm-note>\n") {
            Some(noted) => match noted.split_once("\n</chasm-note>\n\n") {
                Some((_, rest)) => rest.to_owned(),
                None => text,
            },
            None => text,
        };
        let text = match text.split_once("\n\n") {
            Some((head, rest))
                if head.starts_with("[Message from agent ") && head.ends_with(']') =>
            {
                rest.to_owned()
            }
            _ => text,
        };
        // An automation's run is told of itself around its own prompt.
        let text = match (text.strip_prefix("<chasm-automation-run>\n"))
            .and_then(|t| t.split_once("\n</chasm-automation-run>\n\n"))
            .and_then(|(_, t)| t.rsplit_once("\n\n<chasm-automation-report>\n"))
        {
            Some((prompt, _)) => prompt.to_owned(),
            // A slash command goes before that.
            None => match text.split_once("\n\n<chasm-automation-run>\n") {
                Some((command, _)) => command.to_owned(),
                None => text,
            },
        };
        if self.open.is_none() {
            match text.trim() {
                "/clear" | "/reset" | "/new" => return self.clear(frame, text.trim()),
                "/compact" => return self.compact(frame),
                _ => {}
            }
        }
        // Claude takes up a steer once the tool call it waits on is over.
        if matches!(self.open, Some(Open::Request { .. })) {
            self.steers.push(frame.clone());
            return;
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
        let replay = self.replay(frame, echoed);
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
        if self.signed_out() {
            return self.not_logged_in();
        }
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
            // Asks to run the rest of the prompt.
            "approval:" => {
                let command = text.trim_start().strip_prefix("approval:").unwrap_or_default();
                let input = json!({"command": command.trim()});
                let tool = self.tool_use("Bash", input.clone());
                self.request(tool, "Bash", input);
            }
            "flagged" => {
                let n = text.split_whitespace().nth(1).and_then(|n| n.parse().ok());
                self.flagged = n.unwrap_or(1);
                self.delete();
            }
            "plan" => {
                let plan = match text.split_whitespace().nth(1).and_then(|n| n.parse().ok()) {
                    Some(n) => list_reply(u64::min(n, 200)),
                    None => "1. Read the code\n2. Change it".to_owned(),
                };
                self.propose(plan);
            }
            // Proposes the rest of the prompt.
            "plan:" => {
                let plan = text.trim_start().strip_prefix("plan:").unwrap_or_default();
                self.propose(plan.trim_start().to_owned());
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
            "long-question" => {
                let input = json!({"questions": [
                    {
                        "question": "With the default search root removed, existing users who relied on it stop seeing repositories there that they haven't opened yet. Repositories they've already opened stay listed. How should we handle that?\n\nThe picker is the only place that explains discovery today, and the setting can otherwise only be edited in YAML. Whatever we pick here decides what the changelog says and whether the daemon writes to the user's config on upgrade.",
                        "header": "Old default",
                        "options": [
                            {"label": "Changelog and suggestion (Recommended)", "description": "No migration. The changelog says to add the root back. The empty picker offers it as a one-click suggested root when it holds repositories."},
                            {"label": "One-time write", "description": "On upgrade, if the setting is unset and the old root has repositories, the daemon writes it once. Existing users notice nothing, but this adds a migration path to maintain."},
                            {"label": "Just changelog", "description": "Note it under breaking changes and nothing else."},
                        ],
                        "multiSelect": false,
                    },
                    {
                        "question": "Step 1 of 9 (the diagnosis) is settled: the colleague saw only Home because discovery was invisible, opening by path wasn't discoverable, and roots could only be edited in YAML. Continue the walkthrough?",
                        "header": "Walkthrough",
                        "options": [
                            {"label": "Continue to step 2", "description": "The picker becomes the place that explains discovery, and why not a main-area setup screen or wizard."},
                            {"label": "Skip to design copy", "description": "Jump to the picker states and their exact copy (step 4)."},
                        ],
                        "multiSelect": false,
                    },
                ]});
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
                let minutes = (text.split_whitespace().nth(1))
                    .and_then(|n| n.parse::<u64>().ok())
                    .unwrap_or(60);
                let resets = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    + minutes * 60;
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
                "result": "API Error: 529 {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"},\"request_id\":\"req_011CVfake\"}",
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
                chasm_core::os::detach(&mut sh);
                let out = self.foreground(sh, command, &tool);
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
                let tool = self.background_call(&command);
                self.background(&tool, &command);
                self.text("Started.");
                self.success();
            }
            "land" => {
                let command = (text.trim_start().strip_prefix("land"))
                    .unwrap_or_default()
                    .trim()
                    .to_owned();
                let input = json!({"command": command, "run_in_background": true});
                let report = "## Report\n\nFixed it; its test passes.";
                let tool = self.text_and_tool_use(report, "Bash", input);
                self.land(tool, command, "It runs in the background; nothing landed yet.");
            }
            "agents" => {
                let mut specs: Vec<&str> = text.split_whitespace().skip(1).collect();
                let pause = match specs.first().and_then(|ms| ms.parse::<u64>().ok()) {
                    Some(ms) => {
                        specs.remove(0);
                        ms.min(60_000)
                    }
                    None => 1_000,
                };
                if specs.is_empty() {
                    specs.push("general-purpose:sonnet");
                }
                for spec in specs {
                    self.launch(spec, Duration::from_millis(pause));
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
                let mut args = text.split_whitespace().skip(1).map(|a| a.parse::<u64>().ok());
                let secs = args.next().flatten().unwrap_or(10).min(600);
                let writing = args.next().flatten().map(|w| w.min(600));
                let input = json!({"description": "Survey the callers",
                    "prompt": "List the callers of parse.", "subagent_type": "Explore"});
                let tool = match writing {
                    Some(w) => self.streamed_tool_use("Agent", input, std::time::Duration::from_secs(w)),
                    None => self.tool_use("Agent", input),
                };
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
        for sub in std::mem::take(&mut self.subagents) {
            if let Next::Asked(id) = sub.next {
                self.cancel_request(&id);
            }
        }
        self.relays.clear();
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
        let status = |fields: Value| with(json!({"type": "system", "subtype": "status"}), fields);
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

    /// Tells the host that its permission request `id` is no longer open.
    fn cancel_request(&mut self, id: &str) {
        self.emit(json!({"type": "control_cancel_request", "request_id": id}));
    }

    fn control_request(&mut self, frame: &Value) {
        let id = frame["request_id"].clone();
        let request = &frame["request"];
        let subtype = request["subtype"].as_str();
        let mut stopped = None;
        if subtype == Some("stop_task") {
            if let Some(at) = (self.background.iter())
                .position(|(task, _)| request["task_id"].as_str() == Some(task))
            {
                let (task, mut child) = self.background.remove(at);
                stop(&mut child);
                self.emit(json!({"type": "system", "subtype": "task_notification",
                    "task_id": task, "status": "stopped", "session_id": self.sid}));
            }
            if let Some(at) = (self.subagents.iter())
                .position(|sub| request["task_id"].as_str() == Some(&sub.task))
            {
                if let Next::Asked(id) = &self.subagents[at].next {
                    self.cancel_request(&id.clone());
                }
                let summary = self.subagents[at].description;
                stopped = Some(self.end(at, "stopped", summary));
            }
        }
        let answer = match subtype {
            Some("get_context_usage") => self.context_usage(),
            Some("mcp_status") if !self.mcp_fixture => json!({"mcpServers":[]}),
            Some("mcp_status") => json!({"mcpServers":[
                {"name":"calendar","status":if self.authenticated {"connected"} else {"needs-auth"},"config":{"type":"http","headers":{"Authorization":"private-fixture"}}},
                {"name":"claude.ai Gmail","status":"needs-auth","transport":"claudeai-proxy","scope":"claudeai","source":"claudeai"},
                {"name":"notes","status":"pending"},
                {"name":"search","status":"failed","error":"private-fixture"}
            ]}),
            Some("mcp_authenticate") if request["serverName"] == "calendar" => {
                if self.authenticated {
                    json!({"requiresUserAction":false})
                } else {
                    self.authenticated = true;
                    json!({"authUrl":"https://login.example.invalid/oauth?state=private-fixture","requiresUserAction":true})
                }
            }
            Some("mcp_oauth_callback_url") => {
                assert_eq!(request["serverName"], "calendar");
                assert!(
                    request["callbackUrl"]
                        .as_str()
                        .is_some_and(|s| s.contains("code="))
                );
                self.authenticated = false;
                json!({})
            }
            Some("mcp_reconnect") if request["serverName"] == "calendar" => {
                self.authenticated = true;
                json!({})
            }
            Some("initialize") => {
                let mut answer = commands();
                if self.fast {
                    answer["fast_mode_state"] = json!("on");
                    answer
                        .as_object_mut()
                        .unwrap()
                        .remove("fast_mode_disabled_reason");
                }
                answer
            }
            Some("set_model") if request["model"].is_string() => {
                self.model = resolve(request["model"].as_str().unwrap());
                json!({"model": self.model})
            }
            Some("set_permission_mode") if request["mode"].is_string() => {
                let mode = request["mode"].as_str().unwrap();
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
            }
            Some("get_settings") => settings_answer(&self.model, self.effort.as_deref()),
            Some("apply_flag_settings") => {
                settings_delay();
                if let Some(fast) = request["settings"]["fastMode"].as_bool() {
                    self.fast = fast;
                }
                if let Some(effort) = request["settings"]["effortLevel"].as_str() {
                    self.effort = Some(effort.to_owned());
                }
                json!({})
            }
            _ => json!({}),
        };
        self.emit(json!({"type": "control_response",
            "response": {"subtype": "success", "request_id": id, "response": answer}}));
        if let Some(sub) = stopped {
            let n = self.next();
            let message = json!({"role": "user", "content": [
                {"type": "text", "text": "[Request interrupted by user]"},
            ]});
            self.emit(sub.frame(&self.sid, "user", message, format!("r{n}")));
        }
        if subtype != Some("interrupt") {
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
                self.cancel_request(&id);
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
        // Those that waited on the request start turns of their own.
        for frame in std::mem::take(&mut self.steers) {
            self.prompt(&frame);
        }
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
        if let Some(at) = (self.subagents.iter())
            .position(|sub| matches!(&sub.next, Next::Asked(id) if response["request_id"] == **id))
        {
            self.emit(frame.clone());
            let answer = &response["response"];
            if answer["behavior"] == "allow" {
                let work = work(self.subagents[at].work, &self.cwd);
                self.nested_result(at, work.calls[1].3, false);
            } else {
                let message = answer["message"].as_str().unwrap_or("Denied");
                self.nested_result(at, message, true);
                if self.subagents[at].end == End::Flag {
                    let work = work(self.subagents[at].work, &self.cwd);
                    self.call(at, &work.calls[1]);
                    self.nested_result(at, work.calls[1].3, false);
                } else {
                    self.subagents[at].denied = true;
                }
            }
            let sub = &mut self.subagents[at];
            sub.step = 3;
            sub.next = Next::Due(Instant::now() + sub.pause);
            return;
        }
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
            // As claude does: a mode the answer sets applies as the plan
            // is approved, and otherwise the plan is carried out asking.
            let set = (answer["updatedPermissions"]
                .as_array()
                .into_iter()
                .flatten())
            .filter(|update| update["type"] == "setMode")
            .find_map(|update| update["mode"].as_str());
            self.mode = set.unwrap_or("default").to_owned();
            self.emit(
                json!({"type": "system", "subtype": "status", "status": null,
                "permissionMode": self.mode, "session_id": self.sid}),
            );
        }
        if answer["behavior"] == "deny" && self.flagged > 0 {
            self.flagged -= 1;
            let message = answer["message"].as_str().unwrap_or("Denied");
            self.tool_result(&tool, message, true);
            self.delete();
            return;
        }
        if answer["behavior"] == "allow" {
            let output = match &answer["updatedInput"]["answers"] {
                Value::Null => "test result: ok. 42 passed; 0 failed".to_owned(),
                answers => format!("The user answered: {answers}"),
            };
            self.tool_result(&tool, &output, false);
            self.take_steers();
            if let Some(work) = then {
                self.open = Some(Open::Work { tool: work });
                return;
            }
            self.text("That worked. All set.");
        } else {
            let message = answer["message"].as_str().unwrap_or("Denied");
            self.tool_result(&tool, message, true);
            self.take_steers();
            // Feedback on a plan: claude stays in plan mode, revises the
            // plan by it and asks again, in the same turn.
            if name == "ExitPlanMode" && message != chasm_model::DENIED_WITHOUT_MESSAGE {
                self.text("I'll revise the plan.");
                self.propose(format!(
                    "1. Read the code\n2. Change it\n3. Then, as asked: {message}"
                ));
                return;
            }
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

    /// One message with `text` and a tool call, a frame for each block as
    /// claude sends them; returns the call's id.
    fn text_and_tool_use(&mut self, text: &str, name: &str, input: Value) -> String {
        let message = format!("msg_{}", self.next());
        let tool = format!("toolu_{}", self.next());
        let blocks = [
            json!({"type": "text", "text": text}),
            json!({"type": "tool_use", "id": tool, "name": name, "input": input}),
        ];
        for block in blocks {
            self.assistant_frame(&message, json!([block]));
        }
        tool
    }

    /// An assistant message with one tool call whose input streams in
    /// over `over`, in claude's frames, then the whole message; returns
    /// the call's id.
    fn streamed_tool_use(&mut self, name: &str, input: Value, over: std::time::Duration) -> String {
        let n = self.next();
        let id = format!("msg_{n}");
        let tool = format!("toolu_{}", self.next());
        let sid = self.sid.clone();
        let event = |event: Value| {
            json!({"type": "stream_event", "event": event, "parent_tool_use_id": null,
                "session_id": sid, "uuid": format!("{id}-e")})
        };
        self.emit(event(
            json!({"type": "message_start", "message": {"id": id}}),
        ));
        self.emit(event(json!({"type": "content_block_start", "index": 0,
            "content_block": {"type": "tool_use", "id": tool, "name": name, "input": {}}})));
        let json = input.to_string();
        let chunks: Vec<String> = (json.chars().collect::<Vec<_>>())
            .chunks(json.len().div_ceil(8).max(1))
            .map(|c| c.iter().collect())
            .collect();
        let pause = over / u32::try_from(chunks.len().max(1)).unwrap_or(1);
        for chunk in chunks {
            std::thread::sleep(pause);
            self.emit(event(json!({"type": "content_block_delta", "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": chunk}})));
        }
        self.emit(event(json!({"type": "content_block_stop", "index": 0})));
        let usage = self.usage();
        let content = json!([{"type": "tool_use", "id": tool, "name": name, "input": input}]);
        let message = json!({"type": "assistant", "message": {
            "model": self.model, "id": id, "type": "message",
            "role": "assistant", "content": content, "usage": usage,
        }, "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("{id}-u")});
        self.record(&message);
        self.emit(message);
        self.emit(event(json!({"type": "message_stop"})));
        tool
    }

    /// Deletes screenshots, by a path the safety check flags while any such
    /// attempt is left ([`Self::flagged`]), else by one it passes.
    fn delete(&mut self) {
        if self.flagged > 0 {
            let input = json!({"command": "rm -f $S/*.png"});
            let tool = self.tool_use("Bash", input.clone());
            self.check = true;
            self.request(tool, "Bash", input);
        } else {
            let tool = self.tool_use("Bash", json!({"command": "rm -f /tmp/shots/*.png"}));
            self.tool_result(&tool, "", false);
            self.text("The screenshots are gone.");
            self.success();
        }
    }

    /// Asks to use tool call `tool` of the tool `name`, for the subagent
    /// `agent` if it is one's; returns the request's id.
    fn can_use_tool(
        &mut self,
        tool: &str,
        name: &str,
        input: Value,
        agent: Option<&str>,
    ) -> String {
        let id = format!("req-{}", self.next());
        // A command's request offers a rule for each of its parts, as
        // claude's do.
        let suggestions = match input["command"].as_str() {
            Some(command) => {
                let rules: Vec<Value> = (command.split(" && "))
                    .map(|part| json!({"toolName": name, "ruleContent": suggested_rule(part)}))
                    .collect();
                json!([{"type": "addRules", "rules": rules,
                    "behavior": "allow", "destination": "localSettings"}])
            }
            None => json!([]),
        };
        let mut request = json!({
            "subtype": "can_use_tool", "tool_name": name, "input": input, "tool_use_id": tool,
            "permission_suggestions": suggestions,
        });
        if std::mem::take(&mut self.check) {
            request["permission_suggestions"] = json!([]);
            request["decision_reason_type"] = json!("safetyCheck");
            request["decision_reason"] = json!(FLAGGED);
            request["classifier_approvable"] = json!(false);
            request["suppress_always_allow_rule"] = json!(true);
        }
        if let Some(agent) = agent {
            request["agent_id"] = json!(agent);
        }
        self.emit(json!({"type": "control_request", "request_id": id, "request": request}));
        id
    }

    /// Asks to leave plan mode with `plan` (`ExitPlanMode`).
    fn propose(&mut self, plan: String) {
        let input = json!({"plan": plan});
        let tool = self.tool_use("ExitPlanMode", input.clone());
        self.request(tool, "ExitPlanMode", input);
    }

    fn request(&mut self, tool: String, name: &str, input: Value) {
        let id = self.can_use_tool(&tool, name, input, None);
        self.open = Some(Open::Request {
            id,
            tool,
            name: name.to_owned(),
            then: None,
        });
    }

    /// Starts the background subagent `spec` names, `TYPE[:MODEL[:END]]`,
    /// whose steps are `pause` apart.
    fn launch(&mut self, spec: &str, pause: Duration) {
        let mut parts = spec.split(':');
        let kind = parts.next().unwrap_or_default();
        let alias = parts.next().filter(|alias| !alias.is_empty());
        let end = match parts.next() {
            None | Some("" | "done") => End::Done,
            Some("fail") => End::Fail,
            Some("ask") => End::Ask,
            Some("flag") => End::Flag,
            Some("hold") => End::Hold,
            Some(other) => fail(&format!("no subagent ending {other}")),
        };
        let work = work(self.launched, &self.cwd);
        let mut input = json!({"description": work.description, "prompt": work.prompt,
            "subagent_type": kind, "run_in_background": true});
        if let Some(alias) = alias {
            input["model"] = json!(alias);
        }
        let tool = self.tool_use("Agent", input);
        let n = self.next();
        let task = format!("a{n:016x}");
        let output = format!(
            "/tmp/claude-fake/{}/{}/tasks/{task}.output",
            chasm_fake::claude::project_name(&self.cwd),
            self.sid
        );
        self.subagents.push(Subagent {
            task: task.clone(),
            run: format!("run-{n}"),
            tool: tool.clone(),
            kind: kind.to_owned(),
            model: alias.map_or_else(|| self.model.clone(), resolve),
            work: self.launched,
            description: work.description,
            output: output.clone(),
            end,
            pause,
            started: Instant::now(),
            step: 0,
            calls: Vec::new(),
            denied: false,
            next: Next::Due(Instant::now() + pause),
        });
        self.launched += 1;
        self.tasks_changed();
        let sub = self.subagents.last().unwrap();
        let started = sub.system(
            &self.sid,
            "task_started",
            json!({"tool_use_id": tool, "description": work.description,
                "subagent_type": kind, "is_backgrounded": true, "spawn_depth": 1,
                "task_type": "local_agent", "prompt": work.prompt}),
        );
        // The call's only result: claude sends none when the subagent ends.
        let text = format!(
            "Async agent launched successfully. (This tool result is internal metadata \u{2014} never quote or paste any part of it, including the agentId below, into a user-facing reply.)\nagentId: {task} (internal ID - do not mention to user. Use SendMessage with to: '{task}', summary: '<5-10 word recap>' to continue this agent.)\nThe agent is working in the background. You will be notified automatically when it completes. You know nothing about its results until that notification arrives \u{2014} do not report, assume, or predict them; continue other work or respond to the user in the meantime.\nDo not duplicate this agent's work \u{2014} avoid working with the same files or topics it is using.\noutput_file: {output}\nDo NOT Read or tail this file via the shell tool \u{2014} it is the full subagent JSONL transcript and reading it will overflow your context. If the user asks for progress, say the agent is still running; you'll get a completion notification."
        );
        let launched = json!({"type": "user", "message": {"role": "user", "content": [
            {"tool_use_id": tool, "type": "tool_result",
                "content": [{"type": "text", "text": text}]},
        ]}, "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("r{n}"),
            "tool_use_result": {"isAsync": true, "status": "async_launched", "agentId": task,
                "description": work.description, "resolvedModel": sub.model,
                "prompt": work.prompt, "outputFile": output, "canReadOutputFile": true,
                "canContinueAgent": true}});
        self.task_frame(started);
        self.emit(launched);
        if end == End::Fail {
            self.api_failure(self.subagents.len() - 1);
        }
    }

    /// Runs `sh`, the Bash call `tool` of `command`, to its end, telling of
    /// it as a task once it is one.
    fn foreground(
        &mut self,
        mut sh: std::process::Command,
        command: &str,
        tool: &str,
    ) -> std::io::Result<std::process::Output> {
        let child = sh
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        let (tx, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(child.wait_with_output()));
        let now =
            std::env::var_os("FAKE_CLAUDE_DIR").map(|dir| std::path::Path::new(&dir).join("task"));
        let started = Instant::now();
        let mut task = None;
        let out = loop {
            match ended.recv_timeout(Duration::from_millis(10)) {
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                out => break out.expect("the command's thread answers"),
            }
            if task.is_none()
                && (started.elapsed() >= FOREGROUND_TASK
                    || (now.as_ref()).is_some_and(|now| std::fs::remove_file(now).is_ok()))
            {
                let id = format!("b{}", self.next());
                self.emit(json!({"type": "system", "subtype": "task_started",
                    "task_id": id, "tool_use_id": tool, "description": command,
                    "task_type": "local_bash", "is_backgrounded": false,
                    "session_id": self.sid}));
                task = Some(id);
            }
        };
        if let Some(task) = task {
            let ok = out.as_ref().is_ok_and(|out| out.status.success());
            self.emit(json!({"type": "system", "subtype": "task_notification",
                "task_id": task, "tool_use_id": tool,
                "status": if ok { "completed" } else { "failed" },
                "output_file": "", "summary": command, "session_id": self.sid}));
        }
        out
    }

    /// The call that runs `command` in the background; returns its id.
    fn background_call(&mut self, command: &str) -> String {
        let input = json!({"command": command, "run_in_background": true});
        self.tool_use("Bash", input)
    }

    /// Runs `command`, asked for by the call `tool`, in the background;
    /// returns its task.
    fn background(&mut self, tool: &str, command: &str) -> String {
        let mut sh = std::process::Command::new("sh");
        sh.args(["-c", command])
            .current_dir(&self.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        chasm_core::os::detach(&mut sh);
        let task = format!("b{}", self.next());
        match sh.spawn() {
            Ok(child) => {
                self.background.push((task.clone(), child));
                self.emit(json!({"type": "system", "subtype": "task_started",
                    "task_id": task, "tool_use_id": tool, "description": command,
                    "task_type": "local_bash", "is_backgrounded": true,
                    "session_id": self.sid}));
                let note = format!("Command running in background with ID: {task}.");
                self.tool_result(tool, &note, false);
            }
            Err(e) => self.tool_result(tool, &e.to_string(), true),
        }
        task
    }

    /// The part of a `land` turn that runs `command`, asked for by the call
    /// `tool`, and its end, `last` its last words.
    fn land(&mut self, tool: String, command: String, last: &str) {
        let task = self.background(&tool, &command);
        let went =
            std::env::var_os("FAKE_CLAUDE_DIR").map(|dir| std::path::Path::new(&dir).join("went"));
        while !(went.as_ref()).is_some_and(|went| std::fs::remove_file(went).is_ok())
            && let Some((_, child)) = self.background.iter_mut().find(|(t, _)| *t == task)
            && matches!(child.try_wait(), Ok(None))
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.landing = Some((task, command));
        self.text(last);
        self.success();
    }

    /// Exits once stdin closed: as claude does, it first stops its
    /// background commands and says so.
    fn quit(&mut self) -> ! {
        for (task, mut child) in std::mem::take(&mut self.background) {
            stop(&mut child);
            self.emit(json!({"type": "system", "subtype": "task_notification",
                "task_id": task, "status": "stopped", "session_id": self.sid}));
        }
        std::process::exit(0)
    }

    /// Reports the background commands that ended, and owes each a turn.
    fn reap(&mut self) {
        while let Some((at, ok)) = (self.background.iter_mut().enumerate())
            .find_map(|(at, (_, child))| Some((at, child.try_wait().ok()??.success())))
        {
            let (task, _) = self.background.remove(at);
            let status = if ok { "completed" } else { "failed" };
            self.emit(json!({"type": "system", "subtype": "task_notification",
                "task_id": task, "status": status, "session_id": self.sid}));
            self.ended.push_back((task, ok));
        }
    }

    /// Emits a `system` frame about tasks, with the uuid claude gives each.
    fn task_frame(&mut self, mut frame: Value) {
        frame["uuid"] = json!(format!("s{}", self.next()));
        self.emit(frame);
    }

    /// Reports the background subagents at work.
    fn tasks_changed(&mut self) {
        let tasks: Vec<Value> = (self.subagents.iter())
            .map(|sub| {
                json!({"task_id": sub.task, "run_id": sub.run, "task_type": "local_agent",
                    "subagent_type": sub.kind, "description": sub.description})
            })
            .collect();
        self.task_frame(
            json!({"type": "system", "subtype": "background_tasks_changed",
            "tasks": tasks, "session_id": self.sid}),
        );
    }

    /// When the next step of a subagent, or look at the background
    /// commands, is due, if one is.
    fn due(&self) -> Option<Instant> {
        let due = |sub: &Subagent| match sub.next {
            Next::Due(at) => Some(at),
            _ => None,
        };
        // A command's end is looked for now and then.
        let poll = Instant::now() + Duration::from_millis(50);
        (self.subagents.iter().filter_map(due))
            .chain((!self.background.is_empty()).then_some(poll))
            .min()
    }

    /// Takes one step of each subagent whose step is due, in launch
    /// order, then starts the turns owed for those that ended.
    fn advance(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = (self.subagents.iter())
            .filter(|sub| matches!(sub.next, Next::Due(at) if at <= now))
            .map(|sub| sub.task.clone())
            .collect();
        for task in due {
            if let Some(at) = self.subagents.iter().position(|sub| sub.task == task) {
                self.step(at);
            }
        }
        self.reap();
        while self.open.is_none()
            && let Some((task, ok)) = self.ended.pop_front()
        {
            self.init();
            if !ok && let Some((_, command)) = self.landing.take_if(|(t, _)| *t == task) {
                self.text("It failed, for no reason of mine.");
                let tool = self.background_call(&command);
                self.land(tool, command, "It runs again; nothing landed yet.");
                continue;
            }
            let text = "The background command ended.";
            self.text(text);
            self.result(json!({"is_error": false, "result": text,
                "terminal_reason": "completed",
                "origin": {"kind": "task-notification", "producer": "session-task",
                    "runId": task}}));
        }
        while self.open.is_none()
            && let Some((run, text)) = self.relays.pop_front()
        {
            self.init();
            self.text(&text);
            self.result(json!({"is_error": false, "result": text,
                "terminal_reason": "completed",
                "origin": {"kind": "task-notification", "producer": "session-task",
                    "runId": run}}));
        }
    }

    /// The next step of subagent `at`: a tool call, then its result and a
    /// second call, then that one's result, then its report. One that
    /// fails has no step: it failed as it was launched.
    fn step(&mut self, at: usize) {
        let sub = &mut self.subagents[at];
        let (step, end, denied) = (sub.step, sub.end, sub.denied);
        sub.step += 1;
        let work = work(sub.work, &self.cwd);
        match step {
            0 => self.call(at, &work.calls[0]),
            1 => {
                self.nested_result(at, work.calls[0].3, false);
                self.call(at, &work.calls[1]);
                if matches!(end, End::Ask | End::Flag) {
                    self.check = end == End::Flag;
                    let (name, input, ..) = &work.calls[1];
                    let sub = &self.subagents[at];
                    let (tool, task) = (sub.calls[1].clone(), sub.task.clone());
                    let id = self.can_use_tool(&tool, name, input.clone(), Some(&task));
                    self.subagents[at].next = Next::Asked(id);
                    return;
                }
            }
            2 if end == End::Hold => {
                self.subagents[at].next = Next::Held;
                return;
            }
            2 => self.nested_result(at, work.calls[1].3, false),
            _ => {
                let report = if denied { DENIED } else { work.report };
                self.nested_assistant(at, json!([{"type": "text", "text": report}]));
                self.end(at, "completed", report);
                return;
            }
        }
        let sub = &mut self.subagents[at];
        sub.next = Next::Due(Instant::now() + sub.pause);
    }

    /// An assistant message of subagent `at`, which claude doesn't stream.
    fn nested_assistant(&mut self, at: usize, content: Value) {
        let n = self.next();
        let sub = &self.subagents[at];
        let message = json!({"model": sub.model, "id": format!("msg_{n}"), "type": "message",
            "role": "assistant", "content": content,
            "usage": {"input_tokens": 3, "cache_creation_input_tokens": 600,
                "cache_read_input_tokens": 9_000, "output_tokens": 60}});
        let frame = sub.frame(&self.sid, "assistant", message, format!("msg_{n}-u"));
        self.emit(frame);
    }

    /// A tool call of subagent `at`, and the progress claude reports with
    /// it.
    fn call(&mut self, at: usize, call: &(&str, Value, &str, &str)) {
        let (name, input, doing, _) = call;
        let id = format!("toolu_{}", self.next());
        let content = json!([{"type": "tool_use", "id": id, "name": name, "input": input}]);
        self.nested_assistant(at, content);
        let sub = &mut self.subagents[at];
        sub.calls.push(id);
        let progress = sub.system(
            &self.sid,
            "task_progress",
            json!({"tool_use_id": sub.tool, "description": doing, "subagent_type": sub.kind,
                "usage": sub.usage(), "last_tool_name": name}),
        );
        self.task_frame(progress);
    }

    /// The result of the last tool call of subagent `at`.
    fn nested_result(&mut self, at: usize, output: &str, error: bool) {
        let n = self.next();
        let sub = &self.subagents[at];
        let message = json!({"role": "user", "content": [
            {"tool_use_id": sub.calls.last(), "type": "tool_result", "content": output,
                "is_error": error},
        ]});
        let frame = sub.frame(&self.sid, "user", message, format!("r{n}"));
        self.emit(frame);
    }

    /// Subagent `at` fails as claude's does when the API refuses its
    /// model: an error for a message, then the failure with its text.
    fn api_failure(&mut self, at: usize) {
        let n = self.next();
        let sub = &self.subagents[at];
        let text = format!(
            "There's an issue with the selected model ({}). It may not exist or you may not have access to it. Run --model to pick a different model.",
            sub.model
        );
        let error = format!(
            "Agent terminated early due to an API error: {text} (error type model_not_found, HTTP 404, request id req_{n}, model sent to the API: {})",
            sub.model
        );
        let message = json!({"model": "<synthetic>", "id": format!("msg_{n}"), "type": "message",
            "role": "assistant", "stop_reason": "stop_sequence", "stop_sequence": "",
            "content": [{"type": "text", "text": text}],
            "usage": {"input_tokens": 0, "output_tokens": 0}});
        let mut frame = sub.frame(&self.sid, "assistant", message, format!("msg_{n}-u"));
        frame["error"] = json!("model_not_found");
        frame["request_id"] = json!(format!("req_{n}"));
        frame["is_api_error_message"] = json!(true);
        frame["api_error_type"] = json!("not_found_error");
        self.emit(frame);
        self.end(at, "failed", &error);
    }

    /// Ends subagent `at` with the notification status `status` and
    /// `summary`, and owes the turn that relays it; returns the subagent.
    /// Only one that completed reports its usage.
    fn end(&mut self, at: usize, status: &str, summary: &str) -> Subagent {
        let sub = self.subagents.remove(at);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let mut patch = json!({"status": if status == "stopped" { "killed" } else { status },
            "end_time": now.as_millis() as u64});
        if status == "failed" {
            patch["error"] = json!(summary);
        }
        self.task_frame(sub.system(&self.sid, "task_updated", json!({"patch": patch})));
        let mut notification = sub.system(
            &self.sid,
            "task_notification",
            json!({"tool_use_id": sub.tool, "status": status, "output_file": sub.output,
                "summary": summary}),
        );
        if status == "completed" {
            notification["usage"] = sub.usage();
        }
        self.task_frame(notification);
        self.tasks_changed();
        let relay = match status {
            "completed" => format!("The background agent finished. Its report:\n\n{summary}"),
            "failed" => format!("The background agent failed: {summary}"),
            _ => "The background agent was stopped before it finished.".to_owned(),
        };
        self.relays.push_back((sub.run.clone(), relay));
        sub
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
        let id = format!("msg_{}", self.next());
        self.assistant_frame(&id, content);
    }

    /// A frame of the assistant message `id`.
    fn assistant_frame(&mut self, id: &str, content: Value) {
        let n = self.next();
        let usage = self.usage();
        let message = json!({"type": "assistant", "message": {
            "model": self.model, "id": id, "type": "message",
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
        let used = [3, 900, context.saturating_sub(903), 60];
        for (i, n) in used.into_iter().enumerate() {
            self.turn_used[i] += n;
            self.used[i] += n;
        }
        usage_json(used)
    }

    /// Whether the directory says claude is signed out, or that this
    /// process alone lost its login.
    fn signed_out(&self) -> bool {
        std::env::var_os("FAKE_CLAUDE_DIR").is_some_and(|dir| {
            let dir = std::path::Path::new(&dir);
            dir.join(SIGNED_OUT).exists()
                || dir.join(format!("{LOST_LOGIN}-{}", self.process)).exists()
        })
    }

    /// What claude 2.1.325 answers any prompt with no login: a synthetic
    /// message, then a failed result.
    fn not_logged_in(&mut self) {
        let n = self.next();
        let text = "Not logged in · Please run /login";
        let message = json!({"type": "assistant", "message": {
            "model": "<synthetic>", "id": format!("msg_{n}"), "type": "message",
            "role": "assistant", "content": [{"type": "text", "text": text}],
            "stop_reason": "stop_sequence",
            "usage": {"input_tokens": 0, "output_tokens": 0,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
        }, "parent_tool_use_id": null, "session_id": self.sid, "uuid": format!("msg_{n}-u"),
            "error": "authentication_failed", "is_api_error_message": true});
        self.record(&message);
        self.emit(message);
        self.open = None;
        self.emit(
            json!({"type": "result", "subtype": "success", "is_error": true,
            "result": text, "terminal_reason": "api_error", "num_turns": 1,
            "session_id": self.sid, "modelUsage": {}}),
        );
    }

    fn success(&mut self) {
        self.result(json!({"is_error": false, "result": "", "terminal_reason": "completed"}));
    }

    /// Ends the turn with a `result` carrying `fields`.
    fn result(&mut self, fields: Value) {
        self.open = None;
        let [input, written, read, output] = self.used;
        let cost =
            (5. * input as f64 + 6.25 * written as f64 + 0.5 * read as f64 + 25. * output as f64)
                / 1e6;
        let result = json!({"type": "result", "subtype": "success", "stop_reason": "end_turn",
            "num_turns": 1, "session_id": self.sid,
            "usage": usage_json(std::mem::take(&mut self.turn_used)),
            "total_cost_usd": cost,
            "modelUsage": {self.model.clone(): {"contextWindow": WINDOW,
                "inputTokens": input, "cacheCreationInputTokens": written,
                "cacheReadInputTokens": read, "outputTokens": output, "costUSD": cost}}});
        self.emit(with(result, fields));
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
    // As Claude Code lists a model: `default` stands for opus.
    let model = |value: &str, name: &str, description: &str, fast: bool| {
        let alias = if value == "default" { "opus" } else { value };
        json!({"value": value, "resolvedModel": resolve(alias), "displayName": name,
            "description": description, "supportsEffort": true,
            "supportedEffortLevels": ["low", "medium", "high", "xhigh", "max"],
            "supportsFastMode": fast})
    };
    let command = |name: &str, description: &str, hint: &str| json!({"name": name, "description": description, "argumentHint": hint});
    let builtin = |name: &str, description: &str, hint: &str| json!({"name": name, "description": description, "argumentHint": hint, "builtin": true});
    json!({
        "models": [
            model("default", "Default (recommended)", "Opus 5.5 · Best for everyday, complex tasks", true),
            model("opus", "Opus 5.5", "For complex work and everyday tasks", true),
            model("fable", "Fable 5.2", "For your toughest challenges", true),
            model("sonnet", "Sonnet 5.5", "Most efficient for simpler tasks", false),
            model("haiku", "Haiku 5.5", "Fastest for quick answers", false),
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

/// The `usage` of model calls that used `[input, written to the cache, read
/// from it, output]`.
fn usage_json([input, written, read, output]: [u64; 4]) -> Value {
    json!({"input_tokens": input, "cache_creation_input_tokens": written,
        "cache_read_input_tokens": read, "output_tokens": output})
}

/// The rule claude suggests for `command`: every command starting with its
/// first two words where the second is a plain word, else the command.
fn suggested_rule(command: &str) -> String {
    let mut words = command.split_whitespace();
    match (words.next(), words.next()) {
        (Some(program), Some(sub))
            if sub.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                && !sub.starts_with('-') =>
        {
            format!("{program} {sub} *")
        }
        _ => command.to_owned(),
    }
}
