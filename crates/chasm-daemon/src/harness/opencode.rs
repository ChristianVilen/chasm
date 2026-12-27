//! OpenCode 2.x speaks ACP on stdin and stdout. Session state is replayed
//! from the shim's evidence, including the client's writes.
use super::{Choice, ForkAt, HarnessDriver, Launch, Next, Reply, RunCtx, acp, find_bin, rpc_id};
use crate::{
    Shared,
    resume::Check,
    slash::{Listing, Probe, Read, Started},
    source::RunSource,
};
use chasm_acp::{
    Dialect,
    wire::{self, Id, Message},
};
use chasm_model::{
    ActionId, AgentMode, LiveState, PromptContent, Request, RunMapper, RunSeq, TaskId, TurnCause,
};
use chasm_opencode::valid_id;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

pub(crate) struct OpenCode;
/// How long OpenCode has to move a session, starting a server for it.
const RELOCATE_WAIT: Duration = Duration::from_secs(20);
pub(crate) const BIN_ENV: &str = "CHASM_OPENCODE_BIN";

fn bin(env: &BTreeMap<String, String>) -> Result<String, String> {
    if let Some(path) = std::env::var_os(BIN_ENV) {
        return find_bin("opencode", Some(&path), env);
    }
    // A versioned launcher can coexist with a 1.x opencode.
    find_bin("opencode2", None, env).or_else(|_| find_bin("opencode", None, env))
}

pub(crate) fn inherits(key: &str) -> bool {
    key.starts_with("OPENCODE_")
        || super::provider_env(key)
        || matches!(
            key,
            "XDG_DATA_HOME" | "XDG_CONFIG_HOME" | "XDG_STATE_HOME" | "XDG_CACHE_HOME"
        )
}

impl HarnessDriver for OpenCode {
    fn argv(
        &self,
        env: &BTreeMap<String, String>,
        _plugins: &crate::plugin::Plugins,
        _launch: Launch<'_>,
    ) -> Result<Vec<String>, String> {
        Ok(vec![bin(env)?, "acp".into()])
    }

    fn configure(
        &self,
        env: &mut BTreeMap<String, String>,
        plugins: &crate::plugin::Plugins,
    ) -> Result<(), String> {
        const CONFIG: &str = "OPENCODE_CONFIG_CONTENT";
        let Some(dir) = plugins.arg(&crate::plugin::OPENCODE) else {
            return Ok(());
        };
        let mut config = match env.get(CONFIG).filter(|s| !s.trim().is_empty()) {
            Some(s) => serde_json::from_str::<serde_json::Map<String, Value>>(s)
                .map_err(|_| format!("{CONFIG} must be a JSON object to add Chasm instructions"))?,
            None => serde_json::Map::new(),
        };
        let mut append = |key: &str, value: Value| -> Result<(), String> {
            config
                .entry(key)
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .ok_or_else(|| format!("{CONFIG}.{key} must be an array"))?
                .push(value);
            Ok(())
        };
        append("instructions", json!(Path::new(&dir).join("hint.md")))?;
        append("skills", json!(Path::new(&dir).join("skills")))?;
        env.insert(CONFIG.into(), Value::Object(config).to_string());
        Ok(())
    }

    fn unavailable(&self, env: &BTreeMap<String, String>) -> Option<String> {
        bin(env).err()
    }
    fn inherits(&self, key: &str) -> bool {
        inherits(key)
    }

    /// OpenCode resumes a session in the directory its store has for it.
    fn relocate(
        &self,
        env: &BTreeMap<String, String>,
        native: &str,
        cwd: &Path,
    ) -> Result<(), String> {
        let failed = |why: &str| {
            format!(
                "OpenCode can't move its session to {}: {why}",
                cwd.display()
            )
        };
        if !valid_id(native) {
            return Err(failed("it has no valid ID"));
        }
        let mut command = std::process::Command::new(bin(env)?);
        command
            .args(["api", "--standalone", "POST"])
            .arg(format!("/api/session/{native}/move"))
            .arg("-d")
            .arg(json!({ "directory": cwd }).to_string())
            .env_clear()
            .envs(env)
            .current_dir(cwd);
        chasm_core::spawn::reset_signal_mask(&mut command);
        let output = chasm_catalog::proc::output_by(&mut command, Instant::now() + RELOCATE_WAIT)
            .map_err(|e| failed(&e.to_string()))?
            .ok_or_else(|| failed("it gave no answer"))?;
        if output.status.success() {
            return Ok(());
        }
        let said = [&output.stdout, &output.stderr]
            .map(|out| String::from_utf8_lossy(out).trim().to_owned());
        let why = serde_json::from_str::<Value>(&said[0])
            .ok()
            .and_then(|e| Some(e["message"].as_str()?.to_owned()))
            .or_else(|| said[1].lines().next().map(str::to_owned))
            .unwrap_or_else(|| output.status.to_string());
        Err(failed(&why))
    }

    fn command_probe(
        &self,
        _env: &BTreeMap<String, String>,
        _plugins: &crate::plugin::Plugins,
        cwd: &Path,
    ) -> Option<Probe> {
        Some(probe(cwd.to_str()?.into()))
    }

    fn sync_markers(&self) -> Vec<String> {
        acp::sync_markers()
    }

    fn mapper(&self, run: RunSeq) -> Box<dyn RunMapper> {
        Box::new(chasm_acp::AcpMapper::new(
            run,
            chasm_opencode::OpenCode::default(),
        ))
    }

    fn tool_image(&self, line: &[u8], id: &str, index: usize) -> Option<Vec<u8>> {
        chasm_acp::tool_image(line, id, index)
    }

    fn tool_output(&self, line: &[u8], id: &str) -> Option<String> {
        chasm_acp::tool_output(line, id).or_else(|| {
            let msg: Value = serde_json::from_slice(line).ok()?;
            let update = &msg["params"]["update"];
            (msg["method"] == "opencode/session/child_update" && update["toolCallId"] == id)
                .then(|| chasm_acp::update_output(update))
        })
    }

    fn valid_native_id(&self, id: &str) -> bool {
        valid_id(id)
    }

    fn handshake(&self, run: &RunCtx<'_>, live: &LiveState) -> Next {
        acp::handshake(run, live, valid_id, |stage, params| {
            if stage.is_none() {
                chasm_opencode::capabilities(&mut params["clientCapabilities"]);
            } else {
                // OpenCode asks before it reads outside the session's
                // directory and these.
                params["additionalDirectories"] = json!([run.plugins.texts_dir()]);
            }
        })
    }

    fn refuses_unsupported(&self) -> bool {
        true
    }

    fn opens_sessions(&self) -> bool {
        true
    }

    /// OpenCode can only fork a whole session, so a rewind opens a new one.
    fn rewind_point(
        &self,
        _shared: &Shared,
        _session: &str,
        _native: &str,
        _prompt: &super::Prompt<'_>,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn rewinds_afresh(&self) -> bool {
        true
    }

    fn prompt(
        &self,
        intent: &str,
        action: ActionId,
        content: &[PromptContent],
        session: Option<&str>,
        _harness_env: &BTreeMap<String, String>,
        _mode: AgentMode,
    ) -> Option<Vec<u8>> {
        acp::prompt(intent, action, content, session)
    }

    fn steer(
        &self,
        intent: &str,
        action: ActionId,
        content: &[PromptContent],
        session: Option<&str>,
        _turn: Option<&str>,
        _env: &BTreeMap<String, String>,
    ) -> Option<Vec<u8>> {
        let mut msg = acp::prompt_message(intent, action, content, session?);
        if let Message::Request { method, .. } = &mut msg {
            *method = "_session/steering".into();
        }
        Some(msg.to_line())
    }

    fn interrupt(
        &self,
        _intent: &str,
        _cause: &TurnCause,
        session: Option<&str>,
        _turn: Option<&str>,
    ) -> Option<Vec<u8>> {
        acp::cancel(session)
    }

    fn stop_task(&self, _intent: &str, _task: &TaskId) -> Option<Vec<u8>> {
        None
    }

    fn answers_choices(&self) -> bool {
        true
    }

    fn choose(&self, intent: &str, choice: Choice<'_>, session: Option<&str>) -> Option<Vec<u8>> {
        let (key, value) = match choice {
            Choice::Mode(AgentMode::Default) => ("mode", "build"),
            Choice::Mode(AgentMode::Plan) => ("mode", "plan"),
            Choice::Model(model) => ("model", model),
            Choice::Effort(effort) => ("effort", effort),
            _ => return None,
        };
        Some(wire::set_config_option(Id::Str(rpc_id(intent)), session?, key, value).to_line())
    }

    fn probe_context(&self, _intent: &str) -> Option<Vec<u8>> {
        None
    }

    fn reply(&self, provider: &str, req: &Request, reply: Reply<'_>) -> Option<Vec<u8>> {
        acp::reply(provider, req, reply, |questions, answers| {
            let mut content = serde_json::Map::new();
            for q in questions {
                if let Some(a) = answers.iter().find(|a| a.question == q.question) {
                    chasm_opencode::answer(&mut content, q, &a.labels, a.text.as_deref())?;
                }
            }
            Some(content)
        })
    }

    fn fork_check(
        &self,
        _shared: &Shared,
        _profile: &crate::profile::Profile,
        _session: &str,
        _native: &str,
        at: ForkAt<'_>,
    ) -> Result<(), String> {
        match at {
            ForkAt::Reply(_) => Err("OpenCode can only fork a whole session".to_owned()),
            ForkAt::Whole => Ok(()),
        }
    }

    /// OpenCode keeps its sessions in its own store and says on
    /// `session/resume` whether it still has one.
    fn resume_check(
        &self,
        _shared: &Shared,
        _session: &str,
        native: &str,
    ) -> Result<(Check, String, Option<u64>), String> {
        Ok((
            Check::Match,
            format!("OpenCode checks session {native} when the run resumes it"),
            None,
        ))
    }

    fn capture(
        &self,
        db: &Connection,
        _source: &RunSource,
        _config: &chasm_config::Config,
        session: &str,
        run: RunSeq,
        provider: Option<&str>,
    ) -> Result<(), String> {
        crate::claude_jsonl::record_linked(db, session, run, provider, None)
    }
}

/// A session is the only source of model options. Never open a probe
/// session without delete support, and wait for deletion before admitting
/// the listing into the cache.
fn probe(cwd: String) -> Probe {
    let mut listing = Listing::default();
    let mut step = 1;
    let mut session = None;
    let mut commands_for = None;
    Probe {
        args: vec![],
        own_args: false,
        input: wire::initialize(Id::Num(1), "chasm", env!("CARGO_PKG_VERSION")).to_line(),
        read: Box::new(move |msg| {
            if msg["method"] == "session/update" {
                if let Some(id) = msg["params"]["sessionId"].as_str()
                    && session.as_deref().is_none_or(|s| s == id)
                    && let Some(commands) = chasm_acp::commands(&msg["params"]["update"])
                {
                    commands_for = Some(id.to_owned());
                    listing.commands = commands;
                }
                return Read::More;
            }
            if msg.get("method").is_some() || msg["id"] != step {
                return Read::More;
            }
            if let Some(e) = msg.get("error") {
                return Read::Failed(
                    e["message"]
                        .as_str()
                        .unwrap_or("OpenCode discovery failed")
                        .into(),
                );
            }
            let r = &msg["result"];
            match step {
                1 => {
                    if let Err(e) = chasm_opencode::OpenCode::default().check_initialize(r) {
                        return Read::Failed(e);
                    }
                    if !r["agentCapabilities"]["sessionCapabilities"]["delete"].is_object() {
                        return Read::Failed("OpenCode cannot delete a probe session".into());
                    }
                    step = 2;
                    Read::Write(wire::new_session(Id::Num(2), &cwd).to_line())
                }
                2 => {
                    let Some(id) = r["sessionId"].as_str().filter(|id| valid_id(id)) else {
                        return Read::Failed("OpenCode returned no valid session ID".into());
                    };
                    listing.models = chasm_opencode::models(&r["configOptions"]);
                    if let Some(m) = listing.models.iter().find(|m| m.default) {
                        listing.started.push(Started {
                            model: m.id.clone(),
                            effort: chasm_opencode::selected_effort(&r["configOptions"]),
                        });
                    }
                    step = 3;
                    session = Some(id.to_owned());
                    let delete = Message::Request {
                        id: Id::Num(3),
                        method: "session/delete".into(),
                        params: json!({"sessionId":id}),
                    }
                    .to_line();
                    if commands_for.as_deref() == Some(id) {
                        Read::Write(delete)
                    } else {
                        listing.commands.clear();
                        Read::WriteAfter(std::time::Duration::from_millis(150), delete)
                    }
                }
                _ => Read::Done(std::mem::take(&mut listing)),
            }
        }),
        fallback: Box::new(Vec::new),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::Plugins;

    #[test]
    fn discovery_deletes_only_its_session_and_waits_for_confirmation() {
        let frames: Vec<_> = include_str!("../../../chasm-opencode/fixtures/turns.jsonl")
            .lines()
            .take(6)
            .map(|line| serde_json::from_str::<Value>(line).unwrap()["msg"].take())
            .collect();
        let mut read = probe("/work".into()).read;
        assert!(matches!(read(&frames[1]), Read::Write(_)));
        let mut opened = frames[3].clone();
        opened["id"] = json!(2);
        let Read::WriteAfter(_, bytes) = read(&opened) else {
            panic!()
        };
        assert!(matches!(read(&frames[5]), Read::More));
        let delete: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(delete["method"], "session/delete");
        assert_eq!(delete["params"]["sessionId"], opened["result"]["sessionId"]);
        let Read::Done(list) = read(&json!({"id":3,"result":{}})) else {
            panic!()
        };
        assert_eq!(list.models.len(), 2);
        assert_eq!(list.started[0].model, "test/first");
        assert!(!list.commands.is_empty());
        let mut missing = frames[1].clone();
        missing["result"]["agentCapabilities"]["sessionCapabilities"]["delete"] = Value::Null;
        assert!(matches!(
            (probe("/work".into()).read)(&missing),
            Read::Failed(_)
        ));
    }

    /// OpenCode takes the directories it may read only as it opens a
    /// session, so every way of opening one names them.
    #[test]
    fn a_session_opens_with_the_texts_sent_by_file_readable() {
        let root = tempfile::tempdir().unwrap();
        let plugins = Plugins::new(root.path().into());
        let env = BTreeMap::new();
        let live = LiveState {
            handshake: Some(chasm_model::RunHandshake {
                run: chasm_model::RunSeq(1),
                stage: chasm_model::Handshake::Initialized {
                    appends_system_prompt: false,
                },
            }),
            ..Default::default()
        };
        for (resume, fork_at, method) in [
            (None, None, "session/new"),
            (Some("ses_abc"), None, "session/resume"),
            (Some("ses_abc"), Some(ForkAt::Whole), "session/fork"),
        ] {
            let run = RunCtx {
                session: "S",
                run: chasm_model::RunSeq(1),
                cwd: "/w",
                plugins: &plugins,
                ask_approvals: false,
                resume,
                fork_at,
                harness_env: &env,
            };
            let Next::Write { payload, .. } = OpenCode.handshake(&run, &live) else {
                panic!("{method}");
            };
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(msg["method"], method);
            assert_eq!(
                msg["params"]["additionalDirectories"],
                json!([root.path().join("pastes")])
            );
        }
    }

    #[test]
    fn guide_preserves_inline_settings_and_native_denials() {
        let root = tempfile::tempdir().unwrap();
        let plugins = Plugins::new(root.path().into());
        let key = "OPENCODE_CONFIG_CONTENT";
        let config = json!({"instructions":["old.md"],"permissions":[{"action":"shell","resource":"*","effect":"deny"}]});
        let mut env = BTreeMap::from([(key.into(), config.to_string())]);
        OpenCode.configure(&mut env, &plugins).unwrap();
        let merged: Value = serde_json::from_str(&env[key]).unwrap();
        assert_eq!(merged["permissions"], config["permissions"]);
        assert_eq!(merged["instructions"][0], "old.md");
        assert_eq!(
            std::fs::read_to_string(merged["instructions"][1].as_str().unwrap()).unwrap(),
            crate::skill::HINT
        );
        assert!(
            Path::new(merged["skills"][0].as_str().unwrap())
                .join("chasm/SKILL.md")
                .is_file()
        );
        assert!(crate::launch::is_secret(key));
    }

    #[cfg(unix)]
    #[test]
    fn a_session_is_moved_in_opencode_s_store() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let env = BTreeMap::from([("PATH".to_owned(), tmp.path().display().to_string())]);
        let opencode = |script: &str| {
            let bin = tmp.path().join("opencode2");
            std::fs::write(&bin, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let relocate = |native| OpenCode.relocate(&env, native, tmp.path());
        opencode(r#"printf '%s\n' "$@" > asked"#);
        relocate("ses_abc").unwrap();
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("asked")).unwrap(),
            format!(
                "api\n--standalone\nPOST\n/api/session/ses_abc/move\n-d\n{}\n",
                json!({ "directory": tmp.path() })
            )
        );
        assert!(relocate("../x").is_err());
        opencode(r#"echo '{"message":"Session not found: ses_abc"}'; echo HTTP 404 >&2; exit 1"#);
        let refused = relocate("ses_abc").unwrap_err();
        assert!(
            refused.ends_with(": Session not found: ses_abc"),
            "{refused}"
        );
        opencode("echo no such command >&2; exit 1");
        assert!(
            relocate("ses_abc")
                .unwrap_err()
                .ends_with(": no such command")
        );
    }

    #[test]
    fn choices_use_native_ids() {
        for (choice, id, value) in [
            (Choice::Mode(AgentMode::Default), "mode", "build"),
            (Choice::Mode(AgentMode::Plan), "mode", "plan"),
            (Choice::Effort("high"), "effort", "high"),
        ] {
            let msg: Value =
                serde_json::from_slice(&OpenCode.choose("test", choice, Some("ses_abc")).unwrap())
                    .unwrap();
            assert_eq!(
                msg["params"],
                json!({"sessionId":"ses_abc","configId":id,"value":value})
            );
        }
    }
}
