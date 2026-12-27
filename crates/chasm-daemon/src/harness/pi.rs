//! Pi over its RPC mode, `pi --mode rpc`: JSON commands on stdin, their
//! responses and Pi's events on stdout. Nothing chasm writes is echoed as
//! chasm wrote it, so the mapper reads chasm's writes as evidence too
//! ([`chasm_pi::PiMapper`]).
//!
//! Pi opens its session from its command line: a new run starts a new
//! session, and a resumed one names the session it continues: by its
//! file (`--session`) once Pi has written one, else by its ID
//! (`--session-id`). Pi loads the user's own settings, extensions and
//! skills, as its terminal UI does; chasm writes none of them. Once
//! attached, the scheduler asks Pi for its models, commands and state
//! ([`HarnessDriver::handshake`]); the state names the session and readies
//! the run.
//!
//! Pi has no tool approvals of its own. Its extensions' dialogs (`select`,
//! `confirm`, `input`, `editor`) are questions; one chasm doesn't know is
//! dismissed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::profile::Profile;
use chasm_model::PromptContent;
use chasm_model::{
    ActionId, AgentMode, Handshake, LiveState, ModelOption, Request, RunHandshake, RunMapper,
    RunSeq, TaskId, TurnCause,
};
use chasm_pi::launch::Resume;
use chasm_pi::wire;
use rusqlite::Connection;
use serde_json::Value;

use super::{
    Choice, ForkAt, HarnessDriver, Launch, Next, Observer, Reply, RunCtx, find_bin, rpc_id,
};
use crate::Shared;
use crate::resume::Check;
use crate::source::RunSource;

pub(crate) struct Pi;

/// Whether Pi takes `key` from chasmd's environment: its own settings and
/// the API keys and endpoints of the providers it can call, besides the
/// proxy and certificate variables every child takes. Pi signs in to
/// subscriptions through its own auth file otherwise. A session's own file
/// and ID are chasm's to give.
pub(crate) fn inherits(key: &str) -> bool {
    key.starts_with("PI_")
        && !matches!(key, "PI_SESSION_FILE" | "PI_SESSION_ID" | "PI_CODING_AGENT")
        || super::provider_env(key)
}

/// Lines that end a turn: Pi settling after an agent run, and a prompt
/// an extension's command took or Pi refused.
const SYNC_MARKERS: &[&str] = &[
    r#""type":"agent_settled""#,
    r#""disposition":"handled""#,
    r#""success":false"#,
];

impl HarnessDriver for Pi {
    fn argv(
        &self,
        env: &BTreeMap<String, String>,
        plugins: &crate::plugin::Plugins,
        launch: Launch<'_>,
    ) -> Result<Vec<String>, String> {
        if let Some(session) = launch.resume
            && !self.valid_native_id(session)
        {
            return Err(format!("{session:?} is not a Pi session ID"));
        }
        let mut argv = vec![bin(env)?];
        let guide = plugins.arg(&crate::plugin::PI);
        // A session Pi has a file of continues from that file wherever it
        // is; Pi looks an ID up only in the run directory's sessions.
        let file = launch.resume.and_then(|id| session_file(env, id));
        let file = file.as_deref().and_then(Path::to_str);
        // Pi works in the directory a session's file names, not in the one
        // it runs in, and has no way to open the file in another: a session
        // that has moved goes on in a fork of it, made in the new directory.
        let moved = file
            .zip(launch.moved_to)
            .is_some_and(|(file, cwd)| is_elsewhere(Path::new(file), cwd));
        let fork_at = match launch.fork_at {
            None if moved => Some(ForkAt::Whole),
            at => at,
        };
        let resume = resume(launch.resume, fork_at, file)?;
        argv.extend(chasm_pi::launch::args(resume, guide.as_slice()));
        // Pi reads the text from the file its argument names, if there is one.
        if let Some(hint) = plugins.hint() {
            argv.extend(["--append-system-prompt".to_owned(), hint]);
        }
        Ok(argv)
    }

    fn env(&self) -> &'static [(&'static str, &'static str)] {
        // chasm decides when Pi changes, not Pi mid-session.
        &[("PI_SKIP_VERSION_CHECK", "1")]
    }

    fn unavailable(&self, env: &BTreeMap<String, String>) -> Option<String> {
        bin(env).err().map(|e| format!("pi is not installed ({e})"))
    }

    fn inherits(&self, key: &str) -> bool {
        inherits(key)
    }

    /// Pi in RPC mode with no session kept, asked `get_commands` and
    /// `get_available_models`; it exits once its input ends.
    fn command_probe(
        &self,
        _env: &BTreeMap<String, String>,
        _plugins: &crate::plugin::Plugins,
        _cwd: &Path,
    ) -> Option<crate::slash::Probe> {
        use crate::slash::{Listing, Probe, Read};
        const COMMANDS: &str = "chasm-commands";
        const MODELS: &str = "chasm-models";
        // The models first: Pi answers in order, and the commands, which
        // every harness lists, end the probe.
        let mut input =
            wire::line(&serde_json::json!({"id": MODELS, "type": "get_available_models"}));
        input.extend(wire::line(
            &serde_json::json!({"id": COMMANDS, "type": "get_commands"}),
        ));
        let mut models = Vec::new();
        Some(Probe {
            args: vec!["--no-session".to_owned()],
            own_args: false,
            input,
            read: Box::new(move |msg| {
                if msg["type"] != "response" {
                    return Read::More;
                }
                match msg["id"].as_str() {
                    // Without its models the commands are still a list.
                    Some(MODELS) => {
                        if msg["success"] == true {
                            models = chasm_pi::model_list(&msg["data"]["models"]);
                        }
                        Read::More
                    }
                    Some(COMMANDS) => match chasm_pi::command_list(&msg["data"]["commands"]) {
                        Some(commands) if msg["success"] == true => Read::Done(Listing {
                            commands,
                            models: std::mem::take(&mut models),
                            started: Vec::new(),
                        }),
                        _ => Read::Failed(format!("get_commands answered {msg}")),
                    },
                    _ => Read::More,
                }
            }),
            fallback: Box::new(Vec::new),
        })
    }

    fn command_sources(&self, env: &BTreeMap<String, String>, cwd: &Path) -> Vec<PathBuf> {
        let agent = crate::slash::disk::pi_agent_dir(env);
        vec![
            agent.join("settings.json"),
            agent.join("models.json"),
            agent.join("auth.json"),
            agent.join("skills"),
            agent.join("prompts"),
            agent.join("extensions"),
            cwd.join(".pi"),
        ]
    }

    fn sync_markers(&self) -> Vec<String> {
        SYNC_MARKERS.iter().map(|m| (*m).to_owned()).collect()
    }

    fn mapper(&self, run: RunSeq) -> Box<dyn RunMapper> {
        Box::new(chasm_pi::mapper(run))
    }

    fn tool_image(&self, line: &[u8], id: &str, index: usize) -> Option<Vec<u8>> {
        chasm_pi::tool_image(line, id, index)
    }

    fn tool_output(&self, line: &[u8], id: &str) -> Option<String> {
        chasm_pi::tool_output(line, id)
    }

    fn valid_native_id(&self, id: &str) -> bool {
        chasm_pi::launch::valid_session_id(id)
    }

    fn handshake(&self, run: &RunCtx<'_>, live: &LiveState) -> Next {
        let stage = match &live.handshake {
            Some(RunHandshake { run: r, stage }) if *r == run.run => Some(stage),
            _ => None,
        };
        match stage {
            // A session ID chasm can't write back fails the run, rather than
            // every resume of it.
            Some(Handshake::Ready { session }) if !self.valid_native_id(session) => Next::Failed,
            Some(Handshake::Ready { .. }) => Next::Ready,
            Some(Handshake::Failed {}) => Next::Failed,
            Some(Handshake::Initialized { .. } | Handshake::Configured { .. }) | None => {
                let intent = format!("open:{}:{}", run.session, run.run);
                let payload = wire::handshake(&rpc_id(&intent));
                Next::Write { intent, payload }
            }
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
        content: &[PromptContent],
        session: Option<&str>,
        _harness_env: &BTreeMap<String, String>,
        _mode: AgentMode,
    ) -> Option<Vec<u8>> {
        session?;
        let mut text = Vec::new();
        let mut images = Vec::new();
        for part in content {
            match part {
                PromptContent::Text(t) => text.push(t.as_str()),
                PromptContent::Image { media_type, data } => {
                    images.push((media_type.as_str(), data.as_str()));
                }
            }
        }
        let msg = wire::prompt(&rpc_id(intent), action, &text.join("\n\n"), &images);
        Some(wire::line(&msg))
    }

    /// Pi's `abort` stops whatever run goes on when Pi reads it; the
    /// prompts waiting to steer it are dropped first.
    fn interrupt(
        &self,
        intent: &str,
        _cause: &TurnCause,
        session: Option<&str>,
        _turn: Option<&str>,
    ) -> Option<Vec<u8>> {
        session?;
        Some(wire::interrupt(&rpc_id(intent)))
    }

    fn stop_task(&self, _intent: &str, _task: &TaskId) -> Option<Vec<u8>> {
        None
    }

    fn probe_context(&self, _intent: &str) -> Option<Vec<u8>> {
        None
    }

    /// Pi switches models and thinking levels between turns; it has no
    /// modes.
    fn choose(&self, intent: &str, choice: Choice<'_>, session: Option<&str>) -> Option<Vec<u8>> {
        session?;
        let id = rpc_id(intent);
        let msg = match choice {
            Choice::Model(model) => wire::set_model(&id, model)?,
            Choice::Speed(_) => return None,
            Choice::Effort(level) => wire::set_thinking_level(&id, level),
            Choice::Mode(_) => return None,
        };
        Some(wire::line(&msg))
    }

    /// Pi's abort waits for the run, and the run for an extension's
    /// dialog it has open.
    fn interrupt_refuses_requests(&self) -> bool {
        true
    }

    /// Pi handles each command line as it reads it, so a model still
    /// switching could take a thinking level or a prompt meant for after.
    fn answers_choices(&self) -> bool {
        true
    }

    /// `provider` is the dialog's method and Pi's ID for it, as the mapper
    /// names its request. A selection or confirmation takes one of the
    /// options it offered; text goes only to a dialog asking for it.
    fn reply(&self, provider: &str, req: &Request, reply: Reply<'_>) -> Option<Vec<u8>> {
        let (method, id) = provider.split_once(':')?;
        let msg = match (req, reply) {
            (_, Reply::Refuse | Reply::Deny { .. }) => wire::ui_cancelled(id),
            (Request::Question { questions }, Reply::Answer { answers, .. }) => {
                let question = questions.first()?;
                let answer = answers.iter().find(|a| a.question == question.question)?;
                let offered = match answer.labels.as_slice() {
                    [label] => question
                        .options
                        .iter()
                        .any(|o| o.label == *label)
                        .then_some(label.as_str()),
                    _ => None,
                };
                match method {
                    "confirm" => wire::ui_confirmed(id, offered? == chasm_pi::CONFIRM_YES),
                    "select" => wire::ui_value(id, offered?),
                    "input" | "editor" => wire::ui_value(id, answer.text.as_deref()?),
                    _ => return None,
                }
            }
            _ => return None,
        };
        Some(wire::line(&msg))
    }

    /// Pi forks a whole session from its file (`--fork`), into a new
    /// session in the run's directory.
    fn fork_check(
        &self,
        _shared: &Shared,
        profile: &crate::profile::Profile,
        _session: &str,
        native: &str,
        at: ForkAt<'_>,
    ) -> Result<(), String> {
        match at {
            ForkAt::Reply(_) => Err("Pi can't continue from a reply".to_owned()),
            ForkAt::Whole => session_file(&profile.harness_env(), native)
                .map(drop)
                .ok_or_else(|| format!("Pi has no file of session {native}")),
        }
    }

    /// Pi's session file is a tree of entries, but none says which of
    /// chasm's prompts it holds (chasm's prompts steer, and an extension's
    /// command may take one or expand it), so there is no entry to fork
    /// at: a rewind opens a new session, and the next prompt carries the
    /// conversation kept.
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

    /// Pi keeps its sessions in its own session directory and writes a
    /// session's file once it has something to keep. A run resumed with
    /// an ID Pi has no file of starts a session afresh under that ID,
    /// which is resuming only if no run of `session` found that file.
    fn resume_check(
        &self,
        shared: &Shared,
        session: &str,
        native: &str,
    ) -> Result<(Check, String, Option<u64>), String> {
        if !self.valid_native_id(native) {
            return Err(format!("{native:?} is not a Pi session ID"));
        }
        if let Some(path) = session_file(&files_env(shared, session)?, native) {
            return Ok((
                Check::Match,
                format!("Pi continues {}", path.display()),
                None,
            ));
        }
        let linked = crate::claude_jsonl::last_linked_transcript(&shared.db(), session, native)
            .map_err(|e| e.to_string())?;
        Ok(match linked {
            Some(path) => (
                Check::Unavailable,
                format!("Pi's file of session {native}, {path}, is gone"),
                None,
            ),
            None => (
                Check::Match,
                format!("Pi has no file of session {native}; it starts one under that ID"),
                None,
            ),
        })
    }

    /// Records where Pi keeps the session `provider`, without copying it:
    /// Pi's own file is what a resume reads.
    fn capture(
        &self,
        db: &Connection,
        source: &RunSource,
        config: &chasm_config::Config,
        session: &str,
        run: RunSeq,
        provider: Option<&str>,
    ) -> Result<(), String> {
        let env = crate::profile::run_harness_env(db, source, config, session, run)?;
        let file = provider
            .filter(|p| self.valid_native_id(p))
            .and_then(|p| session_file(&env, p));
        crate::claude_jsonl::record_linked(db, session, run, provider, file.as_deref())
    }

    fn observer(
        &self,
        _source: &std::sync::Arc<RunSource>,
        _session: &str,
        profile: &Profile,
        _conversations: Vec<String>,
    ) -> Option<Box<dyn Observer>> {
        Some(Box::new(Files {
            env: profile.harness_env(),
            ..Files::default()
        }))
    }
}

/// Where Pi keeps the files of `session` (`""` for one chasm never ran):
/// its profile's [`Profile::harness_env`].
fn files_env(shared: &Shared, session: &str) -> Result<BTreeMap<String, String>, String> {
    Ok(crate::profile::of_session_now(shared, session)?.harness_env())
}

/// The file Pi run in `env` keeps session `id` in: `<time>_<id>.jsonl` in
/// `PI_CODING_AGENT_SESSION_DIR`, or in one of the per-directory folders
/// of the agent directory's `sessions`.
pub(crate) fn session_file(env: &BTreeMap<String, String>, id: &str) -> Option<PathBuf> {
    let session_dir = env
        .get("PI_CODING_AGENT_SESSION_DIR")
        .filter(|d| !d.is_empty())
        .map(Path::new);
    chasm_history::pi_session_file(&crate::slash::disk::pi_agent_dir(env), session_dir, id)
}

/// Whether the session file `file` is of another directory than `cwd`, by
/// its first line.
fn is_elsewhere(file: &Path, cwd: &Path) -> bool {
    use std::io::BufRead;
    let Ok(file) = std::fs::File::open(file) else {
        return false;
    };
    let mut header = String::new();
    if std::io::BufReader::new(file)
        .read_line(&mut header)
        .is_err()
    {
        return false;
    }
    let header: Value = serde_json::from_str(&header).unwrap_or_default();
    let real = |path: &Path| chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    header["cwd"]
        .as_str()
        .is_some_and(|dir| real(Path::new(dir)) != real(cwd))
}

/// How a run opens Pi's session `id`, forked `fork_at`, given the file Pi
/// keeps it in, if any.
fn resume<'a>(
    id: Option<&'a str>,
    fork_at: Option<ForkAt<'_>>,
    file: Option<&'a str>,
) -> Result<Option<Resume<'a>>, String> {
    Ok(match (id, fork_at) {
        (_, Some(ForkAt::Reply(_))) => return Err("Pi can't continue from a reply".to_owned()),
        (Some(id), Some(ForkAt::Whole)) => match file {
            Some(path) => Some(Resume::Fork(path)),
            None => return Err(format!("Pi has no file of session {id} to fork")),
        },
        (Some(id), None) => Some(match file {
            Some(path) => Resume::File(path),
            None => Resume::Id(id),
        }),
        (None, _) => None,
    })
}

/// The modified time of `path`, if it can be read.
fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// What Pi keeps beside a session's evidence: the session's name, in its
/// session file, and the models the user scoped Pi's model picker to
/// (`enabledModels` in Pi's settings), which the models a run lists are
/// narrowed to.
#[derive(Default)]
struct Files {
    /// Where the session's profile keeps Pi's files.
    env: BTreeMap<String, String>,
    provider: String,
    file: Option<PathBuf>,
    /// How much of the session file was read: up to its last whole line.
    file_read: u64,
    title: Option<String>,
    settings_read: Option<SystemTime>,
    scope: Vec<String>,
}

impl Observer for Files {
    fn refresh(&mut self, provider: &str) -> bool {
        if !Pi.valid_native_id(provider) {
            return false;
        }
        let mut changed = false;
        if self.provider != provider {
            changed = self.title.is_some();
            let scope = std::mem::take(&mut self.scope);
            let settings_read = self.settings_read.take();
            *self = Self {
                env: std::mem::take(&mut self.env),
                provider: provider.to_owned(),
                scope,
                settings_read,
                ..Self::default()
            };
        }
        if self.file.is_none() {
            self.file = session_file(&self.env, provider);
        }
        if let Some(file) = &self.file
            && let Some((read, name)) = read_names(file, self.file_read)
        {
            self.file_read = read;
            if let Some(title) = name {
                changed |= self.title != title;
                self.title = title;
            }
        }
        {
            let settings = crate::slash::disk::pi_agent_dir(&self.env).join("settings.json");
            let at = mtime(&settings);
            if at != self.settings_read {
                self.settings_read = at;
                let scope = std::fs::read_to_string(&settings)
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .map(|s| enabled_models(&s))
                    .unwrap_or_default();
                changed |= self.scope != scope;
                self.scope = scope;
            }
        }
        changed
    }

    fn apply(&self, live: &mut LiveState) {
        if self.title.is_some() {
            live.title.clone_from(&self.title);
        }
        narrow(&mut live.models, &self.scope, live.model.as_deref());
    }
}

/// Reads Pi's session `file` on from byte `from`, or from its start if it
/// is shorter: how far its whole lines go, and the name the last of them
/// to name the session (`/name`) gives it, if one does.
fn read_names(file: &Path, from: u64) -> Option<(u64, Option<Option<String>>)> {
    let (read, bytes) = super::read_complete_lines(file, from)?;
    let name = session_name(&String::from_utf8_lossy(&bytes));
    Some((read, name))
}

/// The name the last of `text`'s lines to name the session gives it:
/// `None` if none does, `Some(None)` if it clears it.
fn session_name(text: &str) -> Option<Option<String>> {
    text.lines()
        .rev()
        .filter(|l| l.contains(r#""session_info""#))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["type"] == "session_info")
        .map(|v| {
            v["name"]
                .as_str()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
        })
}

/// The patterns of Pi's `enabledModels` setting.
fn enabled_models(settings: &Value) -> Vec<String> {
    settings["enabledModels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// Narrows `models` to those `scope`'s patterns name, as Pi's model
/// picker does, keeping the session's `current` model if none of those
/// is it. A pattern is a
/// `provider/id` or an `id`, either with `*` and `?` wildcards, matched
/// without case, and may end in a `:<thinking level>`. Pi also takes a
/// partial name, which this doesn't; a scope that names none of the
/// models narrows nothing.
fn narrow(models: &mut Vec<ModelOption>, scope: &[String], current: Option<&str>) {
    if scope.is_empty() {
        return;
    }
    let patterns: Vec<String> = scope
        .iter()
        .map(|p| {
            let base = match p.rsplit_once(':') {
                Some((base, level)) if chasm_pi::is_thinking_level(level) => base,
                _ => p.as_str(),
            };
            base.to_lowercase()
        })
        .collect();
    let named = |m: &ModelOption| {
        let key = m.id.to_lowercase();
        let id = key.split_once('/').map_or(key.as_str(), |(_, id)| id);
        patterns.iter().any(|p| glob(p, &key) || glob(p, id))
    };
    if !models.iter().any(named) {
        return;
    }
    models.retain(|m| named(m) || current == Some(m.id.as_str()));
}

/// Whether `text` matches `pattern`, whose `*` stands for any run of
/// characters and `?` for one.
fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(&c) if c == '?' || c == t[ti] => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    pi = sp + 1;
                    ti = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// `pi`: [`chasm_pi::launch::BIN_ENV`], else the first on `env`'s `PATH`.
fn bin(env: &BTreeMap<String, String>) -> Result<String, String> {
    find_bin(
        chasm_pi::launch::DEFAULT_BIN,
        std::env::var_os(chasm_pi::launch::BIN_ENV).as_deref(),
        env,
    )
}

#[cfg(test)]
mod tests {
    use chasm_model::{Question, QuestionOption};
    use chasm_protocol::QuestionAnswer;
    use serde_json::json;

    use super::*;

    fn parse(line: &[u8]) -> Value {
        assert!(line.ends_with(b"\n"));
        serde_json::from_slice(line).unwrap()
    }

    fn question(options: &[&str]) -> (Request, Vec<Question>) {
        let questions = vec![Question {
            id: None,
            question: "Q".into(),
            header: None,
            options: options
                .iter()
                .map(|l| QuestionOption {
                    label: (*l).into(),
                    description: None,
                })
                .collect(),
            multi_select: false,
        }];
        (
            Request::Question {
                questions: questions.clone(),
            },
            questions,
        )
    }

    fn answer(labels: &[&str], text: Option<&str>) -> Vec<QuestionAnswer> {
        vec![QuestionAnswer {
            question: "Q".into(),
            labels: labels.iter().map(|l| (*l).into()).collect(),
            text: text.map(str::to_owned),
        }]
    }

    #[test]
    fn the_handshake_asks_once_per_run_and_readies_on_the_state() {
        let plugins = crate::plugin::Plugins::new("/d".into());
        let ctx = RunCtx {
            session: "S",
            run: RunSeq(2),
            cwd: "/w",
            plugins: &plugins,
            ask_approvals: false,
            resume: None,
            fork_at: None,
            harness_env: &BTreeMap::new(),
        };
        let mut live = LiveState::default();
        let Next::Write { intent, payload } = Pi.handshake(&ctx, &live) else {
            panic!()
        };
        assert_eq!(intent, "open:S:2");
        let types: Vec<Value> = payload
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_slice::<Value>(l).unwrap()["type"].clone())
            .collect();
        assert_eq!(types, ["get_available_models", "get_commands", "get_state"]);
        live.handshake = Some(RunHandshake {
            run: RunSeq(2),
            stage: Handshake::Ready {
                session: "01a2-b".into(),
            },
        });
        assert_eq!(Pi.handshake(&ctx, &live), Next::Ready);
        live.handshake = Some(RunHandshake {
            run: RunSeq(2),
            stage: Handshake::Ready {
                session: "bad id".into(),
            },
        });
        assert_eq!(Pi.handshake(&ctx, &live), Next::Failed);
    }

    /// A fork names the file it forks; a session Pi has no file of can't
    /// be forked, and none can be forked at a reply.
    #[test]
    fn a_whole_session_forks_from_its_file() {
        let file = Some("/s/1_S.jsonl");
        let args =
            |r: Result<Option<Resume<'_>>, String>| r.map(|r| chasm_pi::launch::args(r, &[]));
        assert_eq!(
            args(resume(Some("S"), Some(ForkAt::Whole), file)).unwrap(),
            ["--mode", "rpc", "--fork", "/s/1_S.jsonl"]
        );
        assert_eq!(
            args(resume(Some("S"), None, file)).unwrap(),
            ["--mode", "rpc", "--session", "/s/1_S.jsonl"]
        );
        assert!(resume(Some("S"), Some(ForkAt::Whole), None).is_err());
        assert!(resume(Some("S"), Some(ForkAt::Reply("x")), file).is_err());
    }

    /// Pi works in the directory its session's file names, so a session is
    /// resumed as it is only there, and goes on in a fork elsewhere.
    #[cfg(unix)]
    #[test]
    fn a_session_of_another_directory_goes_on_in_a_fork() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("pi");
        std::fs::write(&bin, "").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = |name: &str| {
            let dir = tmp.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };
        let (old, new) = (dir("old"), dir("new"));
        let file = dir("agent/sessions/--old--").join("2026_abc.jsonl");
        std::fs::write(
            &file,
            json!({"type": "session", "id": "abc", "cwd": old}).to_string() + "\n{}\n",
        )
        .unwrap();
        let env = BTreeMap::from([
            ("PATH".to_owned(), tmp.path().display().to_string()),
            (
                "PI_CODING_AGENT_DIR".to_owned(),
                tmp.path().join("agent").display().to_string(),
            ),
        ]);
        let plugins = crate::plugin::Plugins::new(tmp.path().to_owned());
        let argv = |moved_to| {
            let launch = Launch {
                moved_to,
                resume: Some("abc"),
                ..Launch::default()
            };
            Pi.argv(&env, &plugins, launch).unwrap()[3..5].to_vec()
        };
        let file = file.display().to_string();
        assert_eq!(argv(Some(&old)), ["--session", &file]);
        assert_eq!(argv(Some(&new)), ["--fork", &file]);
        assert_eq!(argv(None), ["--session", &file]);
    }

    #[cfg(unix)]
    #[test]
    fn a_launch_carries_the_chasm_skill_and_names_a_resumed_session() {
        let tmp = tempfile::tempdir().unwrap();
        let env = BTreeMap::from([("PATH".to_owned(), tmp.path().display().to_string())]);
        assert!(
            Pi.unavailable(&env)
                .is_some_and(|e| e.contains("no pi on PATH"))
        );
        let bin = tmp.path().join("pi");
        std::fs::write(&bin, "").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(Pi.unavailable(&env), None);
        let plugins = crate::plugin::Plugins::new(tmp.path().to_owned());
        let argv = |resume| {
            Pi.argv(
                &env,
                &plugins,
                Launch {
                    moved_to: None,
                    resume,
                    fork_at: None,
                    ask_approvals: false,
                    allow_rules: &[],
                },
            )
        };
        let guide = tmp.path().join(crate::plugin::PI.dir);
        let (bin, guide) = (bin.display().to_string(), guide.display().to_string());
        let hint = tmp.path().join(crate::plugin::HINT_FILE);
        let hint = hint.to_str().unwrap();
        assert_eq!(
            argv(None).unwrap(),
            [
                &bin,
                "--mode",
                "rpc",
                "--skill",
                &guide,
                "--append-system-prompt",
                hint
            ]
        );
        assert_eq!(
            argv(Some("abc-1")).unwrap(),
            [
                &bin,
                "--mode",
                "rpc",
                "--session-id",
                "abc-1",
                "--skill",
                &guide,
                "--append-system-prompt",
                hint
            ]
        );
        assert_eq!(
            std::fs::read_to_string(
                tmp.path()
                    .join(crate::plugin::PI.dir)
                    .join("skills/chasm/SKILL.md")
            )
            .unwrap(),
            crate::skill::SKILL_MD
        );
        assert!(argv(Some("bad id")).is_err());
        let fork = Pi.argv(
            &env,
            &plugins,
            Launch {
                moved_to: None,
                resume: Some("abc"),
                fork_at: Some(ForkAt::Reply("x")),
                ask_approvals: false,
                allow_rules: &[],
            },
        );
        assert!(fork.is_err());
        // A Pi whose skill can't be written starts without it.
        let blocked = tempfile::tempdir().unwrap();
        std::fs::write(blocked.path().join(crate::plugin::PI.dir), "").unwrap();
        let hint = blocked.path().join(crate::plugin::HINT_FILE);
        let blocked = crate::plugin::Plugins::new(blocked.path().to_owned());
        let argv = Pi.argv(&env, &blocked, Launch::default()).unwrap();
        assert_eq!(
            argv[1..],
            [
                "--mode",
                "rpc",
                "--append-system-prompt",
                hint.to_str().unwrap()
            ]
        );
        assert!(
            blocked
                .problem()
                .is_some_and(|p| p.contains("Pi's chasm skill"))
        );
    }

    #[test]
    fn choices_are_models_and_thinking_levels() {
        let model = Pi
            .choose("i", Choice::Model("deepseek/deepseek-flash"), Some("S"))
            .unwrap();
        assert_eq!(
            parse(&model),
            json!({"id": rpc_id("i"), "type": "set_model", "provider": "deepseek", "modelId": "deepseek-flash"})
        );
        let effort = Pi.choose("i", Choice::Effort("low"), Some("S")).unwrap();
        assert_eq!(parse(&effort)["level"], "low");
        assert!(
            Pi.choose("i", Choice::Mode(chasm_model::AgentMode::Plan), Some("S"))
                .is_none()
        );
        assert!(Pi.choose("i", Choice::Effort("low"), None).is_none());
    }

    #[test]
    fn dialogs_are_answered_the_way_their_method_takes() {
        let reply = |provider, options: &[&str], labels: &[&str], text| {
            let (req, qs) = question(options);
            let answers = answer(labels, text);
            Pi.reply(
                provider,
                &req,
                Reply::Answer {
                    questions: &qs,
                    answers: &answers,
                },
            )
            .map(|line| parse(&line))
        };
        let yes_no = [chasm_pi::CONFIRM_YES, chasm_pi::CONFIRM_NO];
        assert_eq!(
            reply("select:d1", &["Red", "Blue"], &["Blue"], None),
            Some(json!({"type": "extension_ui_response", "id": "d1", "value": "Blue"}))
        );
        assert_eq!(
            reply("confirm:d2", &yes_no, &["Yes"], None).unwrap()["confirmed"],
            true
        );
        assert_eq!(
            reply("confirm:d2", &yes_no, &["No"], None).unwrap()["confirmed"],
            false
        );
        assert_eq!(
            reply("input:d3", &[], &[], Some("Sky")).unwrap()["value"],
            "Sky"
        );
        // What a dialog didn't offer or ask for doesn't answer it.
        assert_eq!(reply("select:d1", &["Red", "Blue"], &["Green"], None), None);
        assert_eq!(reply("select:d1", &["Red", "Blue"], &[], Some("Red")), None);
        assert_eq!(reply("confirm:d2", &yes_no, &["Yes", "No"], None), None);
        assert_eq!(reply("confirm:d2", &yes_no, &[], Some("Yes")), None);
        assert_eq!(reply("input:d3", &[], &[], None), None);
        let (req, _) = question(&[]);
        let denied = Pi.reply("input:d3", &req, Reply::Deny { message: None });
        assert_eq!(parse(&denied.unwrap())["cancelled"], true);
        let refused = Pi.reply("pick:d4", &req, Reply::Refuse);
        assert_eq!(
            parse(&refused.unwrap()),
            json!({"type": "extension_ui_response", "id": "d4", "cancelled": true})
        );
    }

    #[test]
    fn a_prompt_waits_for_the_session_and_joins_its_text() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let content = [
            PromptContent::Text("a".into()),
            PromptContent::Text("b".into()),
        ];
        assert!(
            Pi.prompt(
                "i",
                action,
                &content,
                None,
                &BTreeMap::new(),
                AgentMode::Default
            )
            .is_none()
        );
        let msg = parse(
            &Pi.prompt(
                "i",
                action,
                &content,
                Some("S"),
                &BTreeMap::new(),
                AgentMode::Default,
            )
            .unwrap(),
        );
        assert_eq!(msg["message"], "a\n\nb");
        assert_eq!(msg["streamingBehavior"], "steer");
        assert_eq!(chasm_pi::wire::prompt_action(&msg), Some(action));
    }

    #[test]
    fn an_attachment_goes_with_its_path() {
        let home = tempfile::tempdir().unwrap();
        let (content, line) = crate::attach::image_prompt(home.path());
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let msg = parse(
            &Pi.prompt(
                "i",
                action,
                &content,
                Some("S"),
                &BTreeMap::new(),
                AgentMode::Default,
            )
            .unwrap(),
        );
        // Pi takes images apart from the text: the line names the first.
        assert_eq!(msg["message"], format!("{line}\n\nwhat is it?"));
        assert_eq!(msg["images"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn the_environment_keeps_pi_and_provider_settings_only() {
        for key in [
            "PI_CODING_AGENT_DIR",
            "OPENAI_API_KEY",
            "DEEPSEEK_API_KEY",
            "SOME_VENDOR_API_KEY",
            "AWS_PROFILE",
        ] {
            assert!(inherits(key), "{key}");
        }
        for key in [
            "PI_SESSION_FILE",
            "PI_SESSION_ID",
            "PI_CODING_AGENT",
            "EDITOR",
            "CHASM_CHANNEL",
        ] {
            assert!(!inherits(key), "{key}");
        }
    }

    #[test]
    fn the_scope_narrows_the_models_as_pi_s_picker_does() {
        let model = |id: &str| ModelOption {
            description: None,
            resolved: None,
            id: id.into(),
            name: id.rsplit('/').next().unwrap().to_uppercase(),
            provider: None,
            efforts: Vec::new(),
            default: false,
            default_effort: None,
            speeds: Vec::new(),
        };
        let all = || {
            vec![
                model("openai-codex/gpt-6.2-astra"),
                model("openai-codex/gpt-6-luna"),
                model("google/gemini-2.5-flash"),
                model("deepseek/deepseek-flash"),
            ]
        };
        let ids = |m: Vec<ModelOption>| m.into_iter().map(|m| m.id).collect::<Vec<_>>();
        let scope = |s: &[&str], current| {
            let mut m = all();
            let s: Vec<String> = s.iter().map(|p| (*p).to_owned()).collect();
            narrow(&mut m, &s, current);
            ids(m)
        };
        assert_eq!(
            scope(&["openai-codex/GPT-6.2-astra", "deepseek-flash:high"], None),
            ["openai-codex/gpt-6.2-astra", "deepseek/deepseek-flash"]
        );
        assert_eq!(
            scope(&["openai-codex/*"], Some("google/gemini-2.5-flash")),
            [
                "openai-codex/gpt-6.2-astra",
                "openai-codex/gpt-6-luna",
                "google/gemini-2.5-flash"
            ]
        );
        // Another provider's model of the same name is another model.
        let mut twins = all();
        twins.push(model("openai/gpt-6.2-astra"));
        narrow(
            &mut twins,
            &["openai-codex/*".to_owned()],
            Some("openai-codex/gpt-6.2-astra"),
        );
        assert_eq!(
            ids(twins),
            ["openai-codex/gpt-6.2-astra", "openai-codex/gpt-6-luna"]
        );
        assert_eq!(scope(&[], None).len(), 4);
        assert_eq!(scope(&["nothing-*"], None).len(), 4);
        assert!(glob("g?t-*-astra", "gpt-6.2-astra"));
        assert!(!glob("gpt-*", "deepseek-flash"));
    }

    #[test]
    fn a_session_is_named_by_its_last_session_info() {
        let text = concat!(
            r#"{"type":"session","id":"x"}"#,
            "\n",
            r#"{"type":"session_info","name":"first"}"#,
            "\n",
            r#"{"type":"message","message":{"role":"user","content":"session_info"}}"#,
            "\n",
            r#"{"type":"session_info","name":" Fix the build "}"#,
            "\n"
        );
        assert_eq!(session_name(text), Some(Some("Fix the build".into())));
        assert_eq!(session_name(r#"{"type":"session"}"#), None);
        assert_eq!(
            session_name(r#"{"type":"session_info","name":""}"#),
            Some(None)
        );
        // Only whole lines are read, each once.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("1_x.jsonl");
        std::fs::write(&file, &text[..text.len() - 1]).unwrap();
        let (read, name) = read_names(&file, 0).unwrap();
        assert_eq!(name, Some(Some("first".into())));
        std::fs::write(&file, text).unwrap();
        let (read, name) = read_names(&file, read).unwrap();
        assert_eq!(name, Some(Some("Fix the build".into())));
        assert_eq!(read, text.len() as u64);
        assert!(read_names(&file, read).is_none());

        let clear = concat!(r#"{"type":"session_info","name":""}"#, "\n");
        std::fs::write(&file, clear).unwrap();
        assert_eq!(
            read_names(&file, read),
            Some((clear.len() as u64, Some(None)))
        );
    }
}
