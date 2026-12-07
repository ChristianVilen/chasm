//! Codex over its app server, `codex app-server`: JSON-RPC requests,
//! responses and notifications on stdin and stdout. Codex echoes nothing
//! chasm writes as chasm wrote it, so the mapper reads chasm's writes as
//! evidence too ([`chasm_codex::CodexMapper`]).
//!
//! A run is one app-server process with one thread. Once attached, the
//! scheduler initializes the connection, then sets chasm's skills root,
//! asks for the models and starts or resumes the thread
//! ([`HarnessDriver::handshake`]); the thread's answer readies the run.
//! Codex loads the user's own config, `AGENTS.md`, skills and MCP servers,
//! as its terminal UI does; chasm writes none of them, and sets the
//! session's approval policy and sandbox on the command line.
//!
//! Codex asks before running a command or applying a patch its sandbox
//! doesn't allow; those requests are chasm's approval cards. Its other
//! requests of a client are refused.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chasm_claude_rpc::protocol::Content;
use chasm_codex::wire;
use chasm_model::{
    ActionId, AlwaysOffer, Handshake, LiveState, Request, RunHandshake, RunMapper, RunSeq, TaskId,
    TurnCause,
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

use super::{Choice, HarnessDriver, Launch, Next, Observer, Reply, RunCtx, find_bin, rpc_id};
use crate::Shared;
use crate::resume::Check;
use crate::source::RunSource;

pub(crate) struct Codex;

/// Whether Codex takes `key` from chasmd's environment: its own settings
/// (`CODEX_HOME` and the like) and the API keys and endpoints of the
/// providers it can call. Codex signs in to a ChatGPT account through its
/// own auth file otherwise. What a Codex running chasmd tells the commands
/// it runs is the command's, not chasmd's.
pub(crate) fn inherits(key: &str) -> bool {
    const PER_COMMAND: &[&str] = &[
        "CODEX_THREAD_ID",
        "CODEX_TOOL_CALL_ID",
        "CODEX_SANDBOX",
        "CODEX_SANDBOX_NETWORK_DISABLED",
        "CODEX_NETWORK_PROXY_ACTIVE",
        "CODEX_CI",
    ];
    if PER_COMMAND.contains(&key) {
        return false;
    }
    key.starts_with("CODEX_")
        || key.starts_with("OPENAI_")
        || key.starts_with("AZURE_")
        || key.ends_with("_API_KEY")
        || matches!(
            key,
            "HTTP_PROXY"
                | "HTTPS_PROXY"
                | "NO_PROXY"
                | "http_proxy"
                | "https_proxy"
                | "no_proxy"
                | "SSL_CERT_FILE"
        )
}

/// The line that ends a turn.
const SYNC_MARKER: &str = r#""method":"turn/completed""#;

impl HarnessDriver for Codex {
    fn argv(
        &self,
        env: &BTreeMap<String, String>,
        _data_dir: &Path,
        launch: Launch<'_>,
    ) -> Result<Vec<String>, String> {
        if launch.fork_at.is_some() {
            return Err("Codex can't fork a session".to_owned());
        }
        if let Some(thread) = launch.resume
            && !self.valid_native_id(thread)
        {
            return Err(format!("{thread:?} is not a Codex thread ID"));
        }
        let mut argv = vec![bin(env)?];
        argv.extend(chasm_codex::launch::args(launch.ask_approvals));
        Ok(argv)
    }

    fn env(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    fn unavailable(&self, env: &BTreeMap<String, String>) -> Option<String> {
        bin(env)
            .err()
            .map(|e| format!("codex is not installed ({e})"))
    }

    fn inherits(&self, key: &str) -> bool {
        inherits(key)
    }

    fn sync_markers(&self) -> Vec<String> {
        vec![SYNC_MARKER.to_owned()]
    }

    fn mapper(&self, run: RunSeq) -> Box<dyn RunMapper> {
        Box::new(chasm_codex::mapper(run))
    }

    fn valid_native_id(&self, id: &str) -> bool {
        chasm_codex::launch::valid_thread_id(id)
    }

    fn handshake(&self, run: &RunCtx<'_>, live: &LiveState) -> Next {
        let stage = match &live.handshake {
            Some(RunHandshake { run: r, stage }) if *r == run.run => Some(stage),
            _ => None,
        };
        match stage {
            None => {
                let intent = format!("init:{}:{}", run.session, run.run);
                let payload = wire::initialize(&rpc_id(&intent));
                Next::Write { intent, payload }
            }
            Some(Handshake::Initialized {}) => {
                let intent = format!("open:{}:{}", run.session, run.run);
                let skills = crate::plugin::arg(&crate::plugin::CODEX, run.data_dir)
                    .map(|dir| format!("{dir}/skills"));
                // Codex keeps a thread only once it has a turn: one it
                // never kept starts afresh.
                let resume = run.resume.filter(|t| rollout(t).is_some());
                let payload = wire::open(
                    &rpc_id(&intent),
                    skills.as_deref(),
                    run.cwd,
                    resume,
                    run.ask_approvals,
                );
                Next::Write { intent, payload }
            }
            // A thread ID chasm can't write back fails the run, rather than
            // every resume of it.
            Some(Handshake::Ready { session }) if !self.valid_native_id(session) => Next::Failed,
            Some(Handshake::Ready { .. }) => Next::Ready,
            Some(Handshake::Failed {}) => Next::Failed,
        }
    }

    fn opens_sessions(&self) -> bool {
        true
    }

    fn refuses_unsupported(&self) -> bool {
        true
    }

    fn prompt(
        &self,
        intent: &str,
        action: ActionId,
        content: &[Content],
        session: Option<&str>,
    ) -> Option<Vec<u8>> {
        let thread = session?;
        let input = wire::input(&texts(content), &images(content));
        Some(wire::line(&wire::turn(
            &rpc_id(intent),
            thread,
            action,
            input,
        )))
    }

    /// Codex takes a prompt into the turn it names, which it must have
    /// named first.
    fn steer(
        &self,
        intent: &str,
        action: ActionId,
        content: &[Content],
        session: Option<&str>,
        turn: Option<&str>,
    ) -> Option<Vec<u8>> {
        let (thread, turn) = (session?, turn?);
        let input = wire::input(&texts(content), &images(content));
        let msg = wire::steer(&rpc_id(intent), thread, turn, action, input);
        Some(wire::line(&msg))
    }

    /// Codex stops the turn named, and answers once it has; before Codex
    /// names it, an interrupt stops the turn starting.
    fn interrupt(
        &self,
        intent: &str,
        _cause: &TurnCause,
        session: Option<&str>,
        turn: Option<&str>,
    ) -> Option<Vec<u8>> {
        let thread = session?;
        Some(wire::line(&wire::interrupt(
            &rpc_id(intent),
            thread,
            turn.unwrap_or_default(),
        )))
    }

    fn stop_task(&self, _intent: &str, _task: &TaskId) -> Option<Vec<u8>> {
        None
    }

    fn probe_context(&self, _intent: &str) -> Option<Vec<u8>> {
        None
    }

    /// Codex switches a thread's model and reasoning effort for its next
    /// turns; chasm's modes are Claude's.
    fn choose(&self, intent: &str, choice: Choice<'_>, session: Option<&str>) -> Option<Vec<u8>> {
        let thread = session?;
        let id = rpc_id(intent);
        let msg = match choice {
            Choice::Model(model) => wire::set_model(&id, thread, model),
            Choice::Effort(effort) => wire::set_effort(&id, thread, effort),
            Choice::Mode(_) => return None,
        };
        Some(wire::line(&msg))
    }

    /// An interrupted turn's approvals are answered first, so the turn
    /// isn't left waiting on one.
    fn interrupt_refuses_requests(&self) -> bool {
        true
    }

    /// Codex applies a settings change as it reads it; one at a time
    /// keeps its answers in order.
    fn answers_choices(&self) -> bool {
        true
    }

    /// An approval takes Codex's decision: `accept`, `acceptForSession`
    /// when the card offered it, `decline`, which lets the turn go on
    /// without the call, or `cancel`, which ends the turn. A question's
    /// answers go by Codex's question IDs, the labels picked then any
    /// text. Codex's other requests are refused as methods chasm doesn't
    /// serve.
    fn reply(&self, provider: &str, req: &Request, reply: Reply<'_>) -> Option<Vec<u8>> {
        let id = wire::request_id(provider)?;
        let msg = match (req, reply) {
            (Request::Approval { .. }, Reply::Approve { .. }) => wire::decide(&id, "accept"),
            (
                Request::Approval { .. },
                Reply::ApproveAlways {
                    offer: AlwaysOffer::Option { option_id, .. },
                    ..
                },
            ) if option_id == chasm_codex::ACCEPT_FOR_SESSION => {
                wire::decide(&id, chasm_codex::ACCEPT_FOR_SESSION)
            }
            (Request::Approval { .. }, Reply::Deny { .. }) => wire::decide(&id, "decline"),
            (Request::Approval { .. }, Reply::Refuse) => wire::decide(&id, "cancel"),
            (Request::Question { questions }, Reply::Answer { answers, .. }) => {
                let mut by_id = serde_json::Map::new();
                for question in questions {
                    let id = question.id.clone()?;
                    let picked = answers
                        .iter()
                        .find(|a| a.question == question.question)
                        .map(|a| {
                            let text = a.text.iter().filter(|t| !t.trim().is_empty());
                            a.labels.iter().chain(text).cloned().collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    by_id.insert(id, json!({"answers": picked}));
                }
                json!({"id": id, "result": {"answers": by_id}})
            }
            (_, Reply::Refuse) => {
                let method = match req {
                    Request::Unsupported { subtype, .. } => subtype.as_str(),
                    _ => "this request",
                };
                wire::error(
                    &id,
                    wire::METHOD_NOT_FOUND,
                    &format!("chasm doesn't serve {method}"),
                )
            }
            _ => return None,
        };
        Some(wire::line(&msg))
    }

    /// Codex keeps a thread in a rollout file under its sessions
    /// directory once the thread has a turn. A thread with none starts
    /// afresh; one whose rollout a run of `session` found and is gone
    /// can't be resumed.
    fn resume_check(
        &self,
        shared: &Shared,
        session: &str,
        native: &str,
    ) -> Result<(Check, String, Option<u64>), String> {
        if !self.valid_native_id(native) {
            return Err(format!("{native:?} is not a Codex thread ID"));
        }
        if let Some(path) = rollout(native) {
            return Ok((
                Check::Match,
                format!("Codex resumes {}", path.display()),
                None,
            ));
        }
        let linked: Option<String> = shared
            .db()
            .query_row(
                "SELECT source_path FROM run_jsonl \
                 WHERE session_id = ?1 AND provider_session_id = ?2 AND state = 'linked' \
                 ORDER BY recorded_at DESC LIMIT 1",
                rusqlite::params![session, native],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        Ok(match linked {
            Some(path) => (
                Check::Unavailable,
                format!("Codex's rollout of thread {native}, {path}, is gone"),
                None,
            ),
            None => (
                Check::Match,
                format!("Codex never kept thread {native}; the new run starts a thread"),
                None,
            ),
        })
    }

    /// Records where Codex keeps the thread `provider`, without copying
    /// it: Codex's own rollout is what a resume reads.
    fn capture(
        &self,
        db: &Connection,
        _source: &dyn RunSource,
        session: &str,
        run: RunSeq,
        provider: Option<&str>,
    ) -> Result<(), String> {
        let file = provider
            .filter(|p| self.valid_native_id(p))
            .and_then(rollout);
        let state = match (provider, &file) {
            (None, _) => "none",
            (Some(_), Some(_)) => "linked",
            (Some(_), None) => "missing",
        };
        db.execute(
            "INSERT OR IGNORE INTO run_jsonl \
             (session_id, run_id, provider_session_id, state, source_path, recorded_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                session,
                run.to_string(),
                provider,
                state,
                file.map(|f| f.to_string_lossy().into_owned()),
                crate::now_ms()
            ],
        )
        .map(drop)
        .map_err(|e| format!("cannot record the thread of run {run}: {e}"))
    }

    fn captured(&self, db: &Connection, session: &str, run: &str) -> rusqlite::Result<bool> {
        crate::claude_jsonl::is_recorded(db, session, run)
    }

    fn observer(&self) -> Option<Box<dyn Observer>> {
        Some(Box::new(Names::default()))
    }
}

/// A prompt's texts, in order.
fn texts(content: &[Content]) -> Vec<&str> {
    content
        .iter()
        .filter_map(|part| match part {
            Content::Text(t) => Some(t.as_str()),
            Content::Image { .. } => None,
        })
        .collect()
}

/// A prompt's images, as `(media type, base64 data)`.
fn images(content: &[Content]) -> Vec<(&str, &str)> {
    content
        .iter()
        .filter_map(|part| match part {
            Content::Image { media_type, data } => Some((media_type.as_str(), data.as_str())),
            Content::Text(_) => None,
        })
        .collect()
}

/// Codex's home: `CODEX_HOME`, else `~/.codex`.
fn codex_home() -> Option<PathBuf> {
    match std::env::var_os("CODEX_HOME").filter(|d| !d.is_empty()) {
        Some(dir) => Some(PathBuf::from(dir)),
        None => Some(chasm_history::home()?.join(".codex")),
    }
}

/// The rollout Codex keeps thread `id` in:
/// `sessions/<year>/<month>/<day>/rollout-<time>-<id>.jsonl` in its home,
/// the newest day first, else `archived_sessions/`. Codex compresses older
/// ones, adding `.zst`.
fn rollout(id: &str) -> Option<PathBuf> {
    let home = codex_home()?;
    rollout_in(&home.join("sessions"), id).or_else(|| file_in(&home.join("archived_sessions"), id))
}

fn rollout_in(sessions: &Path, id: &str) -> Option<PathBuf> {
    let dirs = |dir: &Path| -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        dirs.reverse();
        dirs
    };
    for year in dirs(sessions) {
        for month in dirs(&year) {
            for day in dirs(&month) {
                if let Some(found) = file_in(&day, id) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// Thread `id`'s rollout directly in `dir`.
fn file_in(dir: &Path, id: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                let n = n.strip_suffix(".zst").unwrap_or(n);
                n.starts_with("rollout-")
                    && n.strip_suffix(".jsonl").is_some_and(|stem| {
                        stem.strip_suffix(id)
                            .is_some_and(|rest| rest.ends_with('-') || rest.ends_with('_'))
                    })
            })
        })
}

/// The thread names Codex keeps in its home's `session_index.jsonl`,
/// where naming a thread appends a line and the last line for a thread
/// wins.
#[derive(Default)]
struct Names {
    provider: String,
    /// How much of the index was read: up to its last whole line.
    read: u64,
    title: Option<String>,
}

impl Observer for Names {
    fn refresh(&mut self, provider: &str) -> bool {
        if !Codex.valid_native_id(provider) {
            return false;
        }
        let mut changed = false;
        if self.provider != provider {
            changed = self.title.is_some();
            *self = Self {
                provider: provider.to_owned(),
                ..Self::default()
            };
        }
        let Some(index) = codex_home().map(|h| h.join("session_index.jsonl")) else {
            return changed;
        };
        if let Some((read, name)) = read_names(&index, self.read, provider) {
            self.read = read;
            if let Some(title) = name {
                changed |= self.title.as_ref() != Some(&title);
                self.title = Some(title);
            }
        }
        changed
    }

    fn apply(&self, live: &mut LiveState) {
        if self.title.is_some() {
            live.title.clone_from(&self.title);
        }
    }
}

/// Reads Codex's session index `file` on from byte `from`, or from its
/// start if it is shorter: how far its whole lines go, and the last name
/// they give thread `id`, if any does.
fn read_names(file: &Path, from: u64, id: &str) -> Option<(u64, Option<String>)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    if len == from {
        return None;
    }
    let from = if len < from { 0 } else { from };
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    f.take(len - from).read_to_end(&mut bytes).ok()?;
    let whole = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let text = String::from_utf8_lossy(&bytes[..whole]);
    let name = text
        .lines()
        .rev()
        .filter(|l| l.contains(id))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["id"] == id)
        .and_then(|v| {
            v["thread_name"]
                .as_str()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
        });
    Some((from + whole as u64, name))
}

/// `codex`: [`chasm_codex::launch::BIN_ENV`], else the first on `env`'s
/// `PATH`.
fn bin(env: &BTreeMap<String, String>) -> Result<String, String> {
    find_bin(
        chasm_codex::launch::DEFAULT_BIN,
        std::env::var_os(chasm_codex::launch::BIN_ENV).as_deref(),
        env,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::ForkAt;

    fn parse(line: &[u8]) -> Vec<Value> {
        assert!(line.ends_with(b"\n"));
        line.split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_slice(l).unwrap())
            .collect()
    }

    const THREAD: &str = "01a24def-bd19-7ba1-b239-cfdfe316bbf7";

    #[test]
    fn the_handshake_initializes_then_opens_the_thread_once_per_run() {
        let data = tempfile::tempdir().unwrap();
        let ctx = RunCtx {
            session: "S",
            run: RunSeq(2),
            cwd: "/w",
            resume: None,
            fork: false,
            data_dir: data.path(),
            ask_approvals: true,
        };
        let mut live = LiveState::default();
        let Next::Write { intent, payload } = Codex.handshake(&ctx, &live) else {
            panic!("initialize first");
        };
        assert_eq!(intent, "init:S:2");
        assert_eq!(parse(&payload)[0]["method"], "initialize");
        let stage = |stage| {
            Some(RunHandshake {
                run: RunSeq(2),
                stage,
            })
        };
        live.handshake = stage(Handshake::Initialized {});
        let Next::Write { intent, payload } = Codex.handshake(&ctx, &live) else {
            panic!("then open");
        };
        assert_eq!(intent, "open:S:2");
        let msgs = parse(&payload);
        let skills = data.path().join(crate::plugin::CODEX.dir).join("skills");
        assert_eq!(
            msgs[1]["params"]["extraRoots"],
            json!([skills.display().to_string()])
        );
        assert!(skills.join("chasm/SKILL.md").is_file());
        assert_eq!(msgs[3]["method"], "thread/start");
        assert_eq!(msgs[3]["params"]["approvalPolicy"], "on-request");
        assert_eq!(msgs[3]["params"]["sandbox"], "read-only");
        live.handshake = stage(Handshake::Ready {
            session: THREAD.into(),
        });
        assert_eq!(Codex.handshake(&ctx, &live), Next::Ready);
        live.handshake = stage(Handshake::Ready {
            session: "bad id".into(),
        });
        assert_eq!(Codex.handshake(&ctx, &live), Next::Failed);
    }

    #[test]
    fn a_launch_sets_the_approvals_and_refuses_forks() {
        let tmp = tempfile::tempdir().unwrap();
        let env = BTreeMap::from([("PATH".to_owned(), tmp.path().display().to_string())]);
        assert!(
            Codex
                .unavailable(&env)
                .is_some_and(|e| e.contains("no codex on PATH"))
        );
        let bin = tmp.path().join("codex");
        std::fs::write(&bin, "").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(Codex.unavailable(&env), None);
        let launch = |resume, fork_at, ask_approvals| {
            Codex.argv(
                &env,
                tmp.path(),
                Launch {
                    resume,
                    fork_at,
                    ask_approvals,
                },
            )
        };
        let argv = launch(None, None, true).unwrap();
        assert_eq!(argv[0], bin.display().to_string());
        assert_eq!(argv[1], "app-server");
        assert!(argv.contains(&r#"approval_policy="on-request""#.to_owned()));
        assert!(
            launch(Some(THREAD), None, false).unwrap()[1..]
                .contains(&r#"approval_policy="never""#.to_owned())
        );
        assert!(launch(Some("bad id"), None, false).is_err());
        assert!(launch(Some(THREAD), Some(ForkAt::Reply("x")), false).is_err());
        assert!(launch(Some(THREAD), Some(ForkAt::Whole), false).is_err());
    }

    #[test]
    fn approvals_take_codex_s_decisions_and_other_requests_are_refused() {
        let approval = Request::Approval {
            tool: "Bash".into(),
            input: json!({"command": "ls"}),
            item: None,
            always: None,
            options: None,
        };
        let reply = |provider, req: &Request, reply| {
            Codex
                .reply(provider, req, reply)
                .map(|l| parse(&l).remove(0))
        };
        let input = json!({});
        assert_eq!(
            reply("0", &approval, Reply::Approve { input: &input }),
            Some(json!({"id": 0, "result": {"decision": "accept"}}))
        );
        let offer = AlwaysOffer::Option {
            option_id: chasm_codex::ACCEPT_FOR_SESSION.into(),
            label: "Allow for this session".into(),
            warning: None,
        };
        assert_eq!(
            reply(
                "3",
                &approval,
                Reply::ApproveAlways {
                    input: &input,
                    offer: &offer
                }
            )
            .unwrap()["result"]["decision"],
            "acceptForSession"
        );
        assert_eq!(
            reply("0", &approval, Reply::Deny { message: None }).unwrap()["result"]["decision"],
            "decline"
        );
        assert_eq!(
            reply("0", &approval, Reply::Refuse).unwrap()["result"]["decision"],
            "cancel"
        );
        let unsupported = Request::Unsupported {
            subtype: "mcpServer/elicitation/request".into(),
            raw: chasm_model::RawJson(serde_json::value::to_raw_value(&json!({})).unwrap()),
        };
        let refused = reply("\"q\"", &unsupported, Reply::Refuse).unwrap();
        assert_eq!(refused["id"], "q");
        assert_eq!(refused["error"]["code"], wire::METHOD_NOT_FOUND);
        assert_eq!(reply("{}", &approval, Reply::Refuse), None);
    }

    #[test]
    fn a_prompt_and_choices_go_to_the_thread() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let content = [Content::Text("a".into()), Content::Text("b".into())];
        assert!(Codex.prompt("i", action, &content, None).is_none());
        let msg = parse(&Codex.prompt("i", action, &content, Some(THREAD)).unwrap()).remove(0);
        assert_eq!(msg["params"]["threadId"], THREAD);
        assert_eq!(msg["params"]["input"].as_array().unwrap().len(), 2);
        let model = parse(
            &Codex
                .choose("i", Choice::Model("gpt-6.2-sol"), Some(THREAD))
                .unwrap(),
        );
        assert_eq!(model[0]["params"]["model"], "gpt-6.2-sol");
        let effort = parse(
            &Codex
                .choose("i", Choice::Effort("low"), Some(THREAD))
                .unwrap(),
        );
        assert_eq!(effort[0]["params"]["effort"], "low");
        assert!(
            Codex
                .choose("i", Choice::Mode(chasm_model::AgentMode::Plan), Some(THREAD))
                .is_none()
        );
        let interrupt = |turn| {
            parse(
                &Codex
                    .interrupt("i", &TurnCause::Resume {}, Some(THREAD), turn)
                    .unwrap(),
            )
            .remove(0)
        };
        assert_eq!(interrupt(Some("t1"))["params"]["turnId"], "t1");
        assert_eq!(interrupt(None)["params"]["turnId"], "");
    }

    #[test]
    fn a_steer_joins_the_turn_codex_named() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let content = [Content::Text("also".into())];
        assert!(
            Codex
                .steer("i", action, &content, Some(THREAD), None)
                .is_none()
        );
        let msg = parse(
            &Codex
                .steer("i", action, &content, Some(THREAD), Some("t1"))
                .unwrap(),
        )
        .remove(0);
        assert_eq!(msg["method"], "turn/steer");
        assert_eq!(msg["params"]["expectedTurnId"], "t1");
        assert_eq!(msg["params"]["clientUserMessageId"], action.to_string());
        assert_eq!(msg["params"]["input"][0]["text"], "also");
    }

    #[test]
    fn answers_go_by_codex_s_question_ids() {
        let question = |id: &str, q: &str| chasm_model::Question {
            id: Some(id.into()),
            question: q.into(),
            header: None,
            options: vec![],
            multi_select: false,
        };
        let questions = vec![question("colour", "Which colour?"), question("why", "Why?")];
        let req = Request::Question {
            questions: questions.clone(),
        };
        let answers = vec![
            chasm_protocol::QuestionAnswer {
                question: "Which colour?".into(),
                labels: vec!["Teal".into()],
                text: None,
            },
            chasm_protocol::QuestionAnswer {
                question: "Why?".into(),
                labels: vec![],
                text: Some("calm".into()),
            },
        ];
        let line = Codex
            .reply(
                "7",
                &req,
                Reply::Answer {
                    questions: &questions,
                    answers: &answers,
                },
            )
            .unwrap();
        let msg = parse(&line).remove(0);
        assert_eq!(msg["id"], 7);
        assert_eq!(
            msg["result"]["answers"],
            json!({"colour": {"answers": ["Teal"]}, "why": {"answers": ["calm"]}})
        );
    }

    #[test]
    fn a_thread_s_rollout_is_found_by_its_id_newest_day_first() {
        let dir = tempfile::tempdir().unwrap();
        let day = |d: &str| {
            let p = dir.path().join(d);
            std::fs::create_dir_all(&p).unwrap();
            p
        };
        let old = day("2026/11/30").join(format!("rollout-2026-11-30T01-00-00-{THREAD}.jsonl"));
        std::fs::write(&old, "").unwrap();
        assert_eq!(rollout_in(dir.path(), THREAD), Some(old));
        let new = day("2026/12/07").join(format!("rollout-2026-12-07T01-00-00-{THREAD}.jsonl"));
        std::fs::write(&new, "").unwrap();
        assert_eq!(rollout_in(dir.path(), THREAD), Some(new));
        assert_eq!(rollout_in(dir.path(), "01a24def-0000"), None);
        let zst = day("2026/12/08").join(format!("rollout-2026-12-08T01-00-00-{THREAD}.jsonl.zst"));
        std::fs::write(&zst, "").unwrap();
        assert_eq!(rollout_in(dir.path(), THREAD), Some(zst));
        let archived = day("archived").join(format!("rollout-2026-10-01T01-00-00_{THREAD}.jsonl"));
        std::fs::write(&archived, "").unwrap();
        assert_eq!(
            file_in(&dir.path().join("archived"), THREAD),
            Some(archived)
        );
    }

    #[test]
    fn a_thread_is_named_by_its_last_index_line() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session_index.jsonl");
        let line = |id: &str, name: &str| {
            format!(
                "{}\n",
                json!({"id": id, "thread_name": name, "updated_at": "2026-12-07T00:00:00Z"})
            )
        };
        let text = line(THREAD, "first") + &line("other", "x") + &line(THREAD, " Fix the build ");
        std::fs::write(&file, &text[..text.len() - 1]).unwrap();
        let (read, name) = read_names(&file, 0, THREAD).unwrap();
        assert_eq!(name.as_deref(), Some("first"));
        std::fs::write(&file, &text).unwrap();
        let (read, name) = read_names(&file, read, THREAD).unwrap();
        assert_eq!(name.as_deref(), Some("Fix the build"));
        assert_eq!(read, text.len() as u64);
        assert!(read_names(&file, read, THREAD).is_none());
    }

    #[test]
    fn the_environment_keeps_codex_and_provider_settings_only() {
        for key in [
            "CODEX_HOME",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "AZURE_OPENAI_API_KEY",
            "HTTPS_PROXY",
        ] {
            assert!(inherits(key), "{key}");
        }
        for key in ["CODEX_THREAD_ID", "CODEX_SANDBOX", "EDITOR", "CHASM_CHANNEL"] {
            assert!(!inherits(key), "{key}");
        }
    }
}
