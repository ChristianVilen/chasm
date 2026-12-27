//! A session's debug info ([`SessionInfo`]): what a bug report needs to
//! find its files, read from chasmd's records and the session's runs.
//! Nothing a prompt, a tool or the environment says goes in it.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chasm_core::channel::ChannelPaths;
use chasm_model::{Harness, LiveState, RunSeq, SessionId};
use chasm_protocol::{FetchError, INFO_RUNS, RunInfo, SessionInfo};
use memchr::memmem;
use rusqlite::{Connection, OptionalExtension};

use crate::Shared;
use crate::ctl::{RunState, RunStatus};
use crate::recovery::InterruptReason;
use crate::source::RunSource;

/// How far into a run's output Claude's `system/init` frame, which names
/// its version, is looked for: it comes first, after its hooks' frames.
const INIT_SCAN: u64 = 1 << 20;

/// `session`'s debug info. Reads git and the session's runs: off the
/// connection's thread.
pub(crate) fn info(shared: &Shared, session: SessionId) -> Result<SessionInfo, FetchError> {
    let id = session.to_string();
    let internal = |e: String| FetchError::Internal { message: e };
    let known = (shared.db())
        .query_row(
            "SELECT 1 FROM sessions WHERE session_id = ?1",
            [&id],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| internal(e.to_string()))?
        .is_some();
    let started = shared.engine().exists(&id);
    if !known && !started {
        return Err(FetchError::NotFound {});
    }
    // The session's actor answers before the database is held. One not
    // started yet has no actor and nothing live.
    let live = match started {
        true => shared.engine().live(&id).map_err(internal)?,
        false => LiveState::default(),
    };
    let source = shared.engine().source().clone();
    let mut seqs = match started {
        true => source.runs(&id).map_err(|e| internal(e.to_string()))?,
        false => Vec::new(),
    };
    seqs.reverse();
    let latest = seqs.first().copied();
    let statuses: BTreeMap<String, RunStatus> = (shared.state().runs.iter())
        .filter(|((s, _), _)| *s == id)
        .map(|((_, run), status)| (run.clone(), status.clone()))
        .collect();
    let sid = live.provider_session.as_deref();
    let stored = {
        let db = shared.db();
        stored(&db, &id, sid).map_err(|e| internal(e.to_string()))?
    };
    let state = |run: &str| match statuses.get(run) {
        Some(status) => run_state(&status.state),
        None => (stored.ended.get(run).cloned()).unwrap_or_else(|| "unknown".into()),
    };
    let pid = |run: &str| match statuses.get(run).map(|s| &s.state) {
        Some(RunState::Attached { child_pid }) => Some(*child_pid),
        _ => None,
    };
    let mut names: Vec<String> = seqs.iter().map(RunSeq::to_string).collect();
    // A current run with no directory yet is still the current run.
    if let Some(current) = &stored.current
        && !names.contains(current)
    {
        names.insert(0, current.clone());
    }
    let runs = (names.into_iter().take(INFO_RUNS))
        .map(|run| RunInfo {
            current: stored.current.as_deref() == Some(run.as_str()),
            pid: pid(&run),
            state: state(&run),
            run,
        })
        .collect();
    let harness = stored.harness;
    let profile = crate::profile::of_session_now(shared, &id).map_err(internal)?;
    let env = profile.harness_env();
    let transcript = sid.and_then(|sid| match harness {
        Harness::Claude => {
            crate::claude_jsonl::locate(source.as_ref(), Some(&id), sid, &profile.claude_dir())
                .ok()
                .flatten()
        }
        // Without profiles, where History found it; a profile's is in its
        // own directory only.
        .or_else(|| {
            if profile.is_configured() {
                return None;
            }
            let roots = crate::claude_jsonl::history_roots(&shared.db(), &shared.settings.config());
            (roots.iter()).find_map(|root| crate::claude_jsonl::find(root, sid))
        })
        .or_else(|| stored.transcript.clone()),
        Harness::Codex => {
            crate::harness::codex::rollout(&env, sid).or_else(|| stored.transcript.clone())
        }
        Harness::Pi => {
            crate::harness::pi::session_file(&env, sid).or_else(|| stored.transcript.clone())
        }
        Harness::OpenCode => None,
        Harness::Agy => {
            crate::import::agy::transcript(&env, sid).or_else(|| stored.transcript.clone())
        }
    });
    let config_dir = match harness {
        Harness::Claude => latest
            .and_then(|run| crate::claude_jsonl::run_config(source.as_ref(), &id, run).ok())
            .flatten(),
        // agy keeps its settings beside its conversations.
        Harness::Agy => crate::import::agy::store(&env),
        Harness::Codex | Harness::Pi | Harness::OpenCode => None,
    };
    let harness_version = latest.and_then(|run| match harness {
        Harness::Claude => claude_version(source.as_ref(), &id, run),
        Harness::Agy | Harness::OpenCode => acp_version(source.as_ref(), &id, run),
        Harness::Codex | Harness::Pi => None,
    });
    let intent = latest.and_then(|run| source.intent(&id, run).ok().flatten());
    let direnv = intent.as_ref().map(|i| i.direnv_keys.clone());
    let cwd = intent.and_then(|i| i.cwd).or(stored.cwd.clone());
    let place = cwd.as_deref().and_then(|cwd| place(shared, cwd));
    let (project, worktree, branch) = place.unwrap_or_default();
    let paths = &shared.paths;
    let session_dir = paths.data_dir.join(chasm_run::SESSIONS_DIR).join(&id);
    Ok(SessionInfo {
        session,
        direnv,
        // The agent's own title, as the session's row shows it, over a
        // generated one.
        title: crate::command::title_over(
            stored.renamed.as_deref(),
            live.title.as_deref(),
            stored.generated.as_deref(),
            None,
        ),
        harness,
        harness_version,
        model: live.model.clone().or(stored.model),
        mode: live.mode.clone().or(stored.mode),
        effort: live.effort.clone().or(stored.effort),
        project,
        worktree: worktree.or(cwd),
        branch,
        harness_session: live.provider_session.clone(),
        transcript,
        runs,
        config_dir,
        channel: paths.channel.as_str().to_owned(),
        build: chasm_build::BUILD_ID.to_owned(),
        socket: (paths.socket_path(chasm_core::daemon::SOCKET))
            .unwrap_or_else(|_| paths.runtime_dir.join(chasm_core::daemon::SOCKET)),
        data_dir: paths.data_dir.clone(),
        daemon_log: daemon_log(paths, in_journal()),
        event_log: match latest {
            Some(run) => source.dir(&id, run).join(chasm_run::session_dir::OUT),
            None => session_dir,
        },
    })
}

/// Whether chasmd's output goes to the journal: systemd gives a service a
/// socket for it, while `chasm ctl start` gives chasmd its log file.
fn in_journal() -> bool {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        use std::os::unix::fs::FileTypeExt;
        cfg!(target_os = "linux")
            && (io::stderr().as_fd().try_clone_to_owned())
                .and_then(|fd| std::fs::File::from(fd).metadata())
                .is_ok_and(|m| m.file_type().is_socket())
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Where chasmd's log is: its file, or the command that shows it if it is
/// `in_journal`.
fn daemon_log(paths: &ChannelPaths, in_journal: bool) -> String {
    if !in_journal {
        let file = paths.data_dir.join(chasm_core::daemon::LOG_FILE);
        return file.display().to_string();
    }
    // As scripts/install-linux names the service.
    let unit = match paths.channel.as_str() {
        "stable" => "chasmd.service".to_owned(),
        channel => format!("chasmd-{channel}.service"),
    };
    format!("journalctl --user --user-unit={unit}")
}

/// What chasmd's database holds of a session.
struct Stored {
    harness: Harness,
    /// The user's name for it and the title chasm generated, never one read
    /// from its first prompt, which may hold anything pasted.
    renamed: Option<String>,
    generated: Option<String>,
    model: Option<String>,
    mode: Option<String>,
    effort: Option<String>,
    cwd: Option<PathBuf>,
    current: Option<String>,
    /// How each ended run ended.
    ended: BTreeMap<String, String>,
    /// Where the latest run that recorded the transcript of provider
    /// session `sid` found it, while it is there.
    transcript: Option<PathBuf>,
}

fn stored(db: &Connection, id: &str, sid: Option<&str>) -> rusqlite::Result<Stored> {
    type Row = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let row: Row = db
        .query_row(
            "SELECT model, mode, effort, cwd, current_run, renamed, generated_title \
             FROM sessions WHERE session_id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?
        .unwrap_or_default();
    let mut ended = BTreeMap::new();
    let mut stmt = db.prepare(
        "SELECT run_id, end_reason, exit_status, exit_signal FROM runs WHERE session_id = ?1",
    )?;
    let rows = stmt.query_map([id], |r| {
        let reason: String = r.get(1)?;
        let (status, signal): (Option<i64>, Option<i64>) = (r.get(2)?, r.get(3)?);
        let said = match (reason.as_str(), status, signal) {
            (_, _, Some(signal)) => format!("killed by signal {signal}"),
            ("exited", Some(status), _) => format!("exited {status}"),
            (reason, ..) => reason.replace('_', " "),
        };
        Ok((r.get::<_, String>(0)?, said))
    })?;
    for row in rows {
        let (run, said) = row?;
        ended.insert(run, said);
    }
    let transcript = match sid {
        Some(sid) => db
            .query_row(
                "SELECT source_path FROM run_jsonl WHERE session_id = ?1 \
                 AND provider_session_id = ?2 AND source_path IS NOT NULL \
                 ORDER BY CAST(run_id AS INTEGER) DESC LIMIT 1",
                [id, sid],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(PathBuf::from)
            .filter(|p| p.is_file()),
        None => None,
    };
    Ok(Stored {
        harness: crate::harness::session_harness(db, id)?,
        renamed: row.5,
        generated: row.6,
        model: row.0,
        mode: row.1,
        effort: row.2,
        cwd: row.3.map(PathBuf::from),
        current: row.4,
        ended,
        transcript,
    })
}

/// A live run's state, in a few words.
fn run_state(state: &RunState) -> String {
    match state {
        RunState::Starting => "starting".into(),
        RunState::Attached { .. } => "running".into(),
        RunState::Blocked => "blocked".into(),
        RunState::SpawnFailed => "spawn failed".into(),
        RunState::Interrupted {
            reason: InterruptReason::ShimCrash,
        } => "interrupted: shim crashed".into(),
        RunState::Interrupted {
            reason: InterruptReason::HostRestart,
        } => "interrupted: host restarted".into(),
        RunState::Exited {
            signal: Some(signal),
            ..
        } => format!("killed by signal {signal}"),
        RunState::Exited {
            status: Some(status),
            ..
        } => format!("exited {status}"),
        RunState::Exited { .. } => "exited".into(),
        RunState::Missing => "missing".into(),
    }
}

/// The project, worktree and branch `cwd` is in, as git lists them, or
/// the folder project whose folder it is.
fn place(shared: &Shared, cwd: &Path) -> Option<(Option<String>, Option<PathBuf>, Option<String>)> {
    let real = chasm_core::os::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    let folder = (shared.db())
        .query_row(
            "SELECT COALESCE(renamed, name) FROM projects WHERE kind <> 'git' AND root = ?1",
            [real.to_string_lossy()],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten();
    if let Some(name) = folder {
        return Some((Some(name), Some(real), None));
    }
    let tools = crate::worktree::tools(shared).ok()?;
    let catalog = chasm_catalog::Catalog::load(&tools, cwd).ok()?;
    let worktree = (catalog.worktrees.iter())
        .filter(|w| real.starts_with(&w.path))
        .max_by_key(|w| w.path.as_os_str().len());
    let git_dir = catalog.project.git_dir.to_string_lossy().into_owned();
    let name = (shared.db())
        .query_row(
            "SELECT COALESCE(renamed, name) FROM projects WHERE common_git_dir = ?1",
            [git_dir],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
        .or_else(|| {
            let root = catalog.project.root.file_name()?;
            Some(root.to_string_lossy().into_owned())
        });
    Some((
        name,
        worktree.map(|w| w.path.clone()),
        worktree.and_then(|w| w.branch_name()).map(str::to_owned),
    ))
}

/// The version Claude reported starting run `run`: the
/// `claude_code_version` of its `system/init` frame.
fn claude_version(source: &RunSource, session: &str, run: RunSeq) -> Option<String> {
    first_found(source, session, run, init_version)
}

/// What `find` finds first in a line of the start of run `run`'s output.
fn first_found(
    source: &RunSource,
    session: &str,
    run: RunSeq,
    find: fn(&[u8]) -> Option<String>,
) -> Option<String> {
    let mut line = Vec::new();
    let mut found = None;
    let read = source.read_out(session, run, 0, Some(INIT_SCAN), &mut |_, bytes| {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(part);
            if line.last() != Some(&b'\n') {
                continue;
            }
            if let Some(version) = find(&line) {
                found = Some(version);
                return Err(io::Error::other("found"));
            }
            line.clear();
        }
        Ok(())
    });
    // Its version or none: an error reading says no more.
    let _ = read;
    found
}

/// The version an ACP agent reported starting run `run`: the
/// `agentInfo.version` of its `initialize` reply, which comes first.
fn acp_version(source: &RunSource, session: &str, run: RunSeq) -> Option<String> {
    first_found(source, session, run, initialize_version)
}

/// The version an `initialize` reply names; `None` for any other line.
fn initialize_version(line: &[u8]) -> Option<String> {
    static KEY: LazyLock<memmem::Finder<'static>> =
        LazyLock::new(|| memmem::Finder::new(b"agentInfo"));
    KEY.find(line)?;
    let frame: serde_json::Value = serde_json::from_slice(line).ok()?;
    frame["result"]["agentInfo"]["version"]
        .as_str()
        .map(str::to_owned)
}

/// The version a `system/init` frame names; `None` for any other line.
fn init_version(line: &[u8]) -> Option<String> {
    static KEY: LazyLock<memmem::Finder<'static>> =
        LazyLock::new(|| memmem::Finder::new(b"claude_code_version"));
    KEY.find(line)?;
    let frame: serde_json::Value = serde_json::from_slice(line).ok()?;
    if frame["type"] != "system" || frame["subtype"] != "init" {
        return None;
    }
    frame["claude_code_version"].as_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use chasm_core::channel::Channel;

    use super::*;

    #[test]
    fn the_version_is_only_the_init_frame_s() {
        let init = br#"{"type":"system","subtype":"init","claude_code_version":"2.1.325"}"#;
        assert_eq!(init_version(init).as_deref(), Some("2.1.325"));
        let echoed = br#"{"type":"user","message":{"content":"\"claude_code_version\":\"9\""}}"#;
        assert_eq!(init_version(echoed), None);
        let agy = br#"{"jsonrpc":"2.0","id":"i","result":{"agentInfo":{"name":"Antigravity","version":"1.5.29"}}}"#;
        assert_eq!(initialize_version(agy).as_deref(), Some("1.5.29"));
        let echoed = br#"{"jsonrpc":"2.0","method":"session/update","params":{"agentInfo":{"version":"9"}}}"#;
        assert_eq!(initialize_version(echoed), None);
    }

    #[test]
    fn the_log_is_its_file_or_how_to_read_the_journal() {
        let log = |channel: &str, in_journal| {
            let paths =
                ChannelPaths::new(Channel::parse(channel).unwrap(), Path::new("/home/u"), 1000);
            (daemon_log(&paths, in_journal), paths.data_dir)
        };
        let (file, data_dir) = log("stable", false);
        assert_eq!(Path::new(&file), data_dir.join("chasmd.log"));
        assert_eq!(
            log("stable", true).0,
            "journalctl --user --user-unit=chasmd.service"
        );
        assert_eq!(
            log("dev", true).0,
            "journalctl --user --user-unit=chasmd-dev.service"
        );
    }
}
