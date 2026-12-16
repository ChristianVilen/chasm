//! Antigravity's plan usage, read from `agy -p /usage --output-format json`.
//!
//! Unlike Claude Code and Codex, `agy acp` does not report account quota over
//! its session stream. [`spawn`] polls `agy` on an interval and after an agy
//! turn ends, following the same safety gates as Orca's Antigravity poller:
//!
//! - Stored credentials are checked non-interactively before spawning `agy`,
//!   so a signed-out host or locked macOS keychain never opens a browser OAuth
//!   flow or a keychain unlock dialog.
//! - `agy --version` is verified (cached by binary stat fingerprint) to be at
//!   least `1.1.11`, the first version whose print-mode `/usage` runs as a
//!   command rather than a billed model turn.
//! - If stdout ever shows model-turn evidence (`num_turns > 0` or a non-empty
//!   `conversation_id`) without a valid usage reply, that binary is latched
//!   unsupported so it is not polled again until replaced.
//! - If stderr ever reports an interactive sign-in prompt, polling holds until
//!   the profile changes or an agy turn completes.

use chasm_core::os::MetadataExt;
use std::collections::BTreeMap;
#[cfg(any(target_os = "macos", all(test, unix)))]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use chasm_catalog::proc::Run;
use chasm_model::{Harness, PlanSpan, PlanUsage, PlanWindow};
use serde_json::Value;

use crate::now_ms;
use crate::publish::global::GlobalMsg;

/// How long usage is left unread when nothing asks for it sooner.
const INTERVAL: Duration = Duration::from_secs(60);
/// The shortest time between two reads.
const MIN_GAP: Duration = Duration::from_secs(10);
/// Bound on `agy --version`.
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// Bound on `agy -p /usage`; matches agy's own `--print-timeout 20s` with slack.
const USAGE_TIMEOUT: Duration = Duration::from_secs(30);
/// Cap on captured stdout; the JSON envelope is a single line under a few KiB.
const MAX_OUTPUT_BYTES: usize = 512 * 1024;
/// First `agy` version where print-mode `/usage` does not spend a model turn.
const MIN_USAGE_VERSION: (u64, u64, u64) = (1, 1, 11);

/// Arguments to read quota without starting a conversation or spending tokens.
/// Never pass `--disable-slash-commands`, which turns `/usage` into a prompt.
const USAGE_ARGS: &[&str] = &[
    "-p",
    "/usage",
    "--output-format",
    "json",
    "--print-timeout",
    "20s",
];

/// File name of agy's file-store OAuth token inside its config directory.
const TOKEN_FILE_NAME: &str = "antigravity-oauth-token";

/// Path to agy's file-store OAuth token under `home`.
///
/// Intentionally uses `Harness::Agy.default_config_dir(home)` and ignores
/// `CHASM_AGY_STORE` so a transcript-store override never redirects OAuth
/// credential lookup to an unrelated account.
fn oauth_token_path(home: &std::path::Path) -> PathBuf {
    chasm_model::Harness::Agy
        .default_config_dir(home)
        .join(TOKEN_FILE_NAME)
}

/// Environment keys under which agy uses its file credential store instead of
/// the OS keyring.
const FILE_STORE_ENV_KEYS: &[&str] = &[
    "SSH_TTY",
    "SSH_CLIENT",
    "SSH_CONNECTION",
    "WSL_DISTRO_NAME",
    "WSL_INTEROP",
];

#[cfg(target_os = "macos")]
const CRED_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(target_os = "macos")]
const KEYCHAIN_SERVICE: &str = "gemini";
#[cfg(target_os = "macos")]
const KEYCHAIN_ACCOUNT: &str = "antigravity";
#[cfg(target_os = "macos")]
const KEYCHAIN_ITEM_NOT_FOUND: i32 = 44;
#[cfg(target_os = "macos")]
const KEYCHAIN_LOCK_CHECK_JXA: &str = r#"ObjC.import("Security");
function run(argv) {
  var status = Ref();
  var err;
  if (argv.length > 0 && argv[0]) {
    var ref = Ref();
    err = $.SecKeychainOpen(argv[0], ref);
    if (err !== 0) return "error";
    err = $.SecKeychainGetStatus(ref[0], status);
  } else {
    err = $.SecKeychainGetStatus(null, status);
  }
  if (err !== 0) return "error";
  return (status[0] & 1) ? "unlocked" : "locked";
}"#;

/// What the poller is told.
pub enum Poll {
    /// Read Antigravity's usage for `id`, using `env` as an agy run gets it,
    /// or stop polling when `env` is `None` (agy is off in this profile).
    Profile {
        id: String,
        env: Option<BTreeMap<String, String>>,
    },
    /// An agy turn ended: read now.
    Now,
}

/// Starts the poller, whose results go to `global`.
pub fn spawn(global: Sender<GlobalMsg>) -> Sender<Poll> {
    let (tx, rx) = channel();
    let _ = thread::Builder::new()
        .name("chasmd-agy-usage".into())
        .spawn(move || run(&global, &rx));
    tx
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BinaryFingerprint {
    program: String,
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
}

impl BinaryFingerprint {
    fn of(program: &str) -> Option<Self> {
        let meta = std::fs::metadata(program).ok()?;
        meta.is_file().then(|| Self {
            program: program.to_owned(),
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.len(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        })
    }
}

#[derive(Default)]
struct State {
    verified: Option<BinaryFingerprint>,
    unsupported: Option<BinaryFingerprint>,
    sign_in_hold: bool,
}

struct Target {
    profile: String,
    env: BTreeMap<String, String>,
}

#[derive(Debug, PartialEq, Eq)]
enum FetchOutcome {
    Windows(Vec<PlanWindow>),
    /// Account is confirmed signed out; any cached reading should be cleared.
    SignedOut,
    /// Transient failure, locked keyring, missing binary, or unsupported version.
    Skip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CredentialPresence {
    Present,
    Absent,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Locked,
}

fn run(global: &Sender<GlobalMsg>, rx: &Receiver<Poll>) {
    run_loop(global, rx, INTERVAL, MIN_GAP, fetch);
}

fn run_loop(
    global: &Sender<GlobalMsg>,
    rx: &Receiver<Poll>,
    interval: Duration,
    min_gap: Duration,
    mut do_fetch: impl FnMut(&BTreeMap<String, String>, &mut State) -> FetchOutcome,
) {
    let mut target: Option<Target> = None;
    let mut state = State::default();
    let mut last: Option<Instant> = None;
    let mut last_usage: Option<(BTreeMap<String, String>, PlanUsage)> = None;
    let mut due = Instant::now();
    loop {
        let wait = if target.is_none() || state.sign_in_hold {
            None
        } else {
            Some(due.saturating_duration_since(Instant::now()))
        };
        let msg = match wait {
            Some(d) => match rx.recv_timeout(d) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => return,
            },
        };
        if let Some(msg) = msg {
            match msg {
                Poll::Profile { id, env } => {
                    let prev_id = target.as_ref().map(|t| t.profile.as_str());
                    let switched = prev_id != Some(id.as_str());
                    target = env.map(|env| Target { profile: id, env });
                    state.sign_in_hold = false;
                    // Switching to another profile with the same agy env:
                    // republish a recent reading at once instead of waiting
                    // out min_gap.
                    if switched
                        && let Some(t) = &target
                        && let Some((prev_env, usage)) = &last_usage
                        && prev_env == &t.env
                        && last.is_some_and(|at| at.elapsed() < min_gap)
                    {
                        let msg = GlobalMsg::PlanUsage {
                            profile: t.profile.clone(),
                            harness: Harness::Agy,
                            usage: Some(usage.clone()),
                        };
                        if global.send(msg).is_err() {
                            return;
                        }
                        continue;
                    }
                    due = Instant::now();
                }
                Poll::Now => {
                    state.sign_in_hold = false;
                    due = due.min(Instant::now());
                }
            }
        }
        if target.is_none() || state.sign_in_hold {
            continue;
        }
        if Instant::now() < due {
            continue;
        }
        if let Some(at) = last
            && at.elapsed() < min_gap
        {
            due = at + min_gap;
            continue;
        }
        last = Some(Instant::now());
        due = Instant::now() + interval;
        let Some(t) = &target else {
            continue;
        };
        match do_fetch(&t.env, &mut state) {
            FetchOutcome::Windows(windows) => {
                let usage = PlanUsage {
                    at_ms: now_ms(),
                    windows,
                };
                last_usage = Some((t.env.clone(), usage.clone()));
                let msg = GlobalMsg::PlanUsage {
                    profile: t.profile.clone(),
                    harness: Harness::Agy,
                    usage: Some(usage),
                };
                if global.send(msg).is_err() {
                    return;
                }
            }
            FetchOutcome::SignedOut => {
                if last_usage.take().is_some() {
                    let msg = GlobalMsg::PlanUsage {
                        profile: t.profile.clone(),
                        harness: Harness::Agy,
                        usage: None,
                    };
                    if global.send(msg).is_err() {
                        return;
                    }
                }
            }
            FetchOutcome::Skip => {}
        }
    }
}

/// Reads Antigravity's plan usage windows for `env`.
fn fetch(env: &BTreeMap<String, String>, state: &mut State) -> FetchOutcome {
    let Ok(program) = crate::harness::agy::bin(env) else {
        return FetchOutcome::Skip;
    };
    fetch_program(&program, env, state)
}

fn fetch_program(program: &str, env: &BTreeMap<String, String>, state: &mut State) -> FetchOutcome {
    match credential_presence(env) {
        CredentialPresence::Present => {}
        CredentialPresence::Absent => return FetchOutcome::SignedOut,
        CredentialPresence::Locked => return FetchOutcome::Skip,
    }
    let fp = BinaryFingerprint::of(program);
    if fp.is_some() && state.unsupported == fp {
        return FetchOutcome::Skip;
    }
    if fp.is_none() || state.verified != fp {
        let Some(version_out) = run_agy(program, &["--version"], env, VERSION_TIMEOUT) else {
            return FetchOutcome::Skip;
        };
        let version_text = if version_out.stdout.trim().is_empty() {
            &version_out.stderr
        } else {
            &version_out.stdout
        };
        if !version_out.status.is_some_and(|s| s.success()) {
            return FetchOutcome::Skip;
        }
        match parse_cli_version(version_text) {
            Some(v) if v >= MIN_USAGE_VERSION => state.verified = fp.clone(),
            Some(_) => {
                state.unsupported = fp;
                return FetchOutcome::Skip;
            }
            None => return FetchOutcome::Skip,
        }
    }

    let Some(out) = run_agy(program, USAGE_ARGS, env, USAGE_TIMEOUT) else {
        return FetchOutcome::Skip;
    };
    if let Some(windows) = parse(&out.stdout) {
        return FetchOutcome::Windows(windows);
    }
    if stdout_shows_model_turn(&out.stdout) {
        state.unsupported = fp;
        return FetchOutcome::Skip;
    }
    if (!out.status.is_some_and(|s| s.success())) && stderr_shows_interactive_sign_in(&out.stderr) {
        state.sign_in_hold = true;
        return FetchOutcome::SignedOut;
    }
    FetchOutcome::Skip
}

struct CommandOutput {
    status: Option<ExitStatus>,
    stdout: String,
    stderr: String,
}

fn run_agy(
    program: &str,
    args: &[&str],
    env: &BTreeMap<String, String>,
    timeout: Duration,
) -> Option<CommandOutput> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .env_clear()
        .envs(env)
        .envs(chasm_agy::launch::ENV.iter().copied());
    let mut run = Run::spawn(&mut cmd, MAX_OUTPUT_BYTES).ok()?;
    let status = run.wait(timeout).ok()?;
    Some(CommandOutput {
        status,
        stdout: String::from_utf8_lossy(&run.stdout).into_owned(),
        stderr: run.log().text,
    })
}

/// Whether stored agy credentials are non-interactively confirmed for `env`.
fn credential_presence(env: &BTreeMap<String, String>) -> CredentialPresence {
    let Some(home) = env.get("HOME").filter(|h| !h.is_empty()).map(PathBuf::from) else {
        return CredentialPresence::Absent;
    };
    let token_file = || {
        if oauth_token_path(&home).is_file() {
            CredentialPresence::Present
        } else {
            CredentialPresence::Absent
        }
    };
    if forces_file_store(env) {
        return token_file();
    }
    #[cfg(target_os = "macos")]
    {
        // Only consult the host macOS login keychain when `HOME` matches the
        // OS user's own home directory; isolated homes (tests, demos) use
        // only their own file store.
        if os_home().is_some_and(|real| norm_path(&home) == norm_path(&real)) {
            return match macos_keychain_presence() {
                KeychainPresence::Present => CredentialPresence::Present,
                // When the keychain item exists in a locked keychain, agy
                // checks it before the file store and would pop an unlock
                // dialog.
                KeychainPresence::Locked => CredentialPresence::Locked,
                KeychainPresence::Absent => token_file(),
            };
        }
    }
    token_file()
}

fn forces_file_store(env: &BTreeMap<String, String>) -> bool {
    FILE_STORE_ENV_KEYS
        .iter()
        .any(|key| env.get(*key).is_some_and(|v| !v.is_empty()))
}

#[cfg(target_os = "macos")]
fn norm_path(p: &Path) -> PathBuf {
    chasm_core::os::canonicalize(p).unwrap_or_else(|_| p.components().collect())
}

#[cfg(target_os = "macos")]
fn os_home() -> Option<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: getpwuid_r writes only into `pwd` and `buf`, both sized as
    // passed, and the strings it points `pwd` at live in `buf`.
    unsafe {
        let mut pwd = std::mem::zeroed::<libc::passwd>();
        let mut buf = vec![0 as libc::c_char; 4096];
        let mut out = std::ptr::null_mut();
        let rc = libc::getpwuid_r(
            libc::geteuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut out,
        );
        if rc != 0 || out.is_null() || pwd.pw_dir.is_null() {
            return None;
        }
        let dir = CStr::from_ptr(pwd.pw_dir).to_bytes();
        (!dir.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(dir)))
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeychainPresence {
    Present,
    Absent,
    Locked,
}

#[cfg(target_os = "macos")]
fn macos_keychain_presence() -> KeychainPresence {
    let mut cmd = Command::new("/usr/bin/security");
    cmd.args([
        "find-generic-password",
        "-s",
        KEYCHAIN_SERVICE,
        "-a",
        KEYCHAIN_ACCOUNT,
    ])
    .stdin(Stdio::null());
    let Ok(mut run) = Run::spawn(&mut cmd, 64 * 1024) else {
        return KeychainPresence::Locked;
    };
    let Ok(Some(status)) = run.wait(CRED_TIMEOUT) else {
        return KeychainPresence::Locked;
    };
    if status.code() == Some(KEYCHAIN_ITEM_NOT_FOUND) {
        return KeychainPresence::Absent;
    }
    if !status.success() || run.stdout.is_empty() {
        return KeychainPresence::Locked;
    }
    let stdout = String::from_utf8_lossy(&run.stdout);
    let keychain_path = parse_keychain_path(&stdout);
    if macos_keychain_unlocked(keychain_path.as_deref()) {
        KeychainPresence::Present
    } else {
        KeychainPresence::Locked
    }
}

#[cfg(target_os = "macos")]
fn parse_keychain_path(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let rest = line.strip_prefix("keychain:")?.trim();
        let inner = rest.strip_prefix('"')?.strip_suffix('"')?;
        (!inner.is_empty()).then(|| inner.to_owned())
    })
}

#[cfg(target_os = "macos")]
fn macos_keychain_unlocked(keychain_path: Option<&str>) -> bool {
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.args(["-l", "JavaScript", "-e", KEYCHAIN_LOCK_CHECK_JXA]);
    if let Some(path) = keychain_path {
        cmd.args(["--", path]);
    }
    cmd.stdin(Stdio::null());
    let Ok(mut run) = Run::spawn(&mut cmd, 4 * 1024) else {
        return false;
    };
    let Ok(Some(status)) = run.wait(CRED_TIMEOUT) else {
        return false;
    };
    status.success() && String::from_utf8_lossy(&run.stdout).trim() == "unlocked"
}

/// Parses `agy -p /usage --output-format json` stdout into plan windows.
///
/// Tolerates CLI log lines around the JSON envelope, skips disabled buckets
/// and unrecognized window lengths, maps zero-value timestamps to `None`, and
/// orders each group's windows shortest span first.
pub fn parse(stdout: &str) -> Option<Vec<PlanWindow>> {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(windows) = parse_envelope(&v) {
            return Some(windows);
        }
    }
    None
}

fn parse_envelope(v: &Value) -> Option<Vec<PlanWindow>> {
    if v["status"].as_str() != Some("SUCCESS") {
        return None;
    }
    if v["command"]["name"].as_str() != Some("usage") {
        return None;
    }
    let groups = v["command"]["data"]["groups"].as_array()?;
    let mut windows = Vec::new();
    for group in groups {
        let group_name = group["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let Some(buckets) = group["buckets"].as_array() else {
            continue;
        };
        let mut group_windows: Vec<PlanWindow> = buckets
            .iter()
            .filter_map(|b| parse_bucket(b, group_name.as_deref()))
            .collect();
        group_windows.sort_by_key(|w| w.span);
        windows.extend(group_windows);
    }
    (!windows.is_empty()).then_some(windows)
}

fn parse_bucket(bucket: &Value, group: Option<&str>) -> Option<PlanWindow> {
    if bucket["disabled"].as_bool() == Some(true) {
        return None;
    }
    let span = match bucket["window"].as_str()? {
        "5h" => PlanSpan::FiveHours,
        "weekly" => PlanSpan::SevenDays,
        _ => return None,
    };
    let remaining = bucket["remaining_fraction"]
        .as_f64()
        .filter(|f| f.is_finite())?;
    let used_pct = ((1.0 - remaining) * 100.0).round().clamp(0.0, 100.0) as u16;
    // agy sends zero-value timestamps (1970-01-01 or 0001-01-01) when no reset
    // is scheduled.
    let resets_at_ms = bucket["reset_time"]
        .as_str()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp_millis())
        .filter(|&ms| ms > 0);
    Some(PlanWindow {
        span,
        used_pct,
        resets_at_ms,
        group: group.map(str::to_owned),
    })
}

/// Whether `stdout` shows a billed model turn instead of a slash-command reply.
pub fn stdout_shows_model_turn(stdout: &str) -> bool {
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if v["num_turns"].as_u64().is_some_and(|n| n > 0) {
            return true;
        }
        if v["conversation_id"].as_str().is_some_and(|s| !s.is_empty()) {
            return true;
        }
    }
    false
}

/// Whether `stderr` shows agy starting an interactive browser OAuth login.
pub fn stderr_shows_interactive_sign_in(stderr: &str) -> bool {
    stderr.contains("Authentication required. Please visit the URL")
}

/// Parses the first `major.minor.patch` version found in `agy --version`.
pub fn parse_cli_version(text: &str) -> Option<(u64, u64, u64)> {
    for token in text.split_whitespace() {
        let trimmed = token.trim_start_matches('v');
        let core = trimmed.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let (Some(a), Some(b), Some(c), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if let (Ok(major), Ok(minor), Ok(patch)) = (a.parse(), b.parse(), c.parse()) {
            return Some((major, minor, patch));
        }
    }
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn win(span: PlanSpan, used_pct: u16, resets_at_ms: Option<i64>, group: &str) -> PlanWindow {
        PlanWindow {
            span,
            used_pct,
            resets_at_ms,
            group: Some(group.to_owned()),
        }
    }

    #[test]
    fn parses_grouped_usage_envelope_and_orders_spans_shortest_first() {
        let stdout = r#"noise line before json
{"conversation_id":"","status":"SUCCESS","num_turns":0,"command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.287038654088974,"reset_time":"2026-12-12T22:28:34Z"},{"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.9661855101585388,"reset_time":"2026-12-11T17:18:29Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1},{"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1}]}]}}}
"#;
        let windows = parse(stdout).unwrap();
        assert_eq!(
            windows,
            vec![
                win(
                    PlanSpan::FiveHours,
                    3,
                    Some(1_797_009_509_000),
                    "Gemini Models"
                ),
                win(
                    PlanSpan::SevenDays,
                    71,
                    Some(1_797_114_514_000),
                    "Gemini Models"
                ),
                win(PlanSpan::FiveHours, 0, None, "Claude and GPT models"),
                win(PlanSpan::SevenDays, 0, None, "Claude and GPT models"),
            ]
        );
    }

    #[test]
    fn zero_value_reset_times_and_disabled_or_unknown_buckets_are_handled() {
        let stdout = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"name":"Gemini Models","buckets":[
                {"id":"gemini-5h","window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},
                {"id":"gemini-weekly","window":"weekly","remaining_fraction":0,"reset_time":"0001-01-01T00:00:00Z"},
                {"id":"disabled","window":"5h","remaining_fraction":1,"disabled":true},
                {"id":"unknown","window":"monthly","remaining_fraction":0.5}
            ]}
        ]}}}"#;
        // Single-line envelope as agy prints it.
        let line: String = stdout.lines().map(str::trim).collect();
        let windows = parse(&line).unwrap();
        assert_eq!(
            windows,
            vec![
                win(PlanSpan::FiveHours, 0, None, "Gemini Models"),
                win(PlanSpan::SevenDays, 100, None, "Gemini Models"),
            ]
        );
        assert_eq!(parse(r#"{"status":"ERROR","error":"signed out"}"#), None);
        assert_eq!(parse("not json"), None);
    }

    #[test]
    fn detects_model_turns_and_sign_in_prompts() {
        assert!(stdout_shows_model_turn(
            r#"{"conversation_id":"abc","status":"SUCCESS","num_turns":1}"#
        ));
        assert!(stdout_shows_model_turn(
            r#"{"conversation_id":"abc","status":"ERROR","num_turns":0}"#
        ));
        assert!(!stdout_shows_model_turn(
            r#"{"conversation_id":"","status":"SUCCESS","num_turns":0}"#
        ));
        assert!(stderr_shows_interactive_sign_in(
            "Authentication required. Please visit the URL: https://example.com"
        ));
        assert!(!stderr_shows_interactive_sign_in("network timeout"));
    }

    #[test]
    fn parses_cli_versions() {
        assert_eq!(parse_cli_version("1.5.29\n"), Some((1, 5, 29)));
        assert_eq!(parse_cli_version("agy v1.1.11-beta.1"), Some((1, 1, 11)));
        assert_eq!(parse_cli_version("1.1.10"), Some((1, 1, 10)));
        assert_eq!(parse_cli_version("unknown"), None);
    }

    fn write_script(dir: &Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn test_env(home: &Path) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("HOME".to_owned(), home.to_string_lossy().into_owned()),
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
        ])
    }

    fn write_token(home: &Path) {
        let token = oauth_token_path(home);
        std::fs::create_dir_all(token.parent().unwrap()).unwrap();
        std::fs::write(&token, "{}").unwrap();
    }

    #[test]
    fn fetch_skips_when_unsigned_in_and_caches_version_when_signed_in() {
        let tmp = tempfile::tempdir().unwrap();
        let calls = tmp.path().join("calls.log");
        let script = format!(
            "#!/bin/sh\n\
             echo \"$*\" >> \"{}\"\n\
             if [ \"$1\" = \"--version\" ]; then echo 1.5.29; exit 0; fi\n\
             if [ \"$AGY_CLI_DISABLE_AUTO_UPDATE\" != \"true\" ]; then exit 2; fi\n\
             printf '%s\\n' '{{\"conversation_id\":\"\",\"status\":\"SUCCESS\",\"num_turns\":0,\"command\":{{\"name\":\"usage\",\"data\":{{\"groups\":[{{\"name\":\"Gemini Models\",\"buckets\":[{{\"id\":\"gemini-5h\",\"window\":\"5h\",\"remaining_fraction\":0.9}}]}}]}}}}}}'\n",
            calls.display()
        );
        let bin = write_script(tmp.path(), "agy", &script);
        let env = test_env(tmp.path());
        let mut state = State::default();

        // No token file in isolated HOME: reports signed out and never spawns agy.
        assert_eq!(
            fetch_program(&bin, &env, &mut state),
            FetchOutcome::SignedOut
        );
        assert!(!calls.exists());

        // With token file: checks --version once, then polls /usage; second
        // poll skips --version.
        write_token(tmp.path());
        let expected =
            FetchOutcome::Windows(vec![win(PlanSpan::FiveHours, 10, None, "Gemini Models")]);
        assert_eq!(fetch_program(&bin, &env, &mut state), expected);
        assert_eq!(fetch_program(&bin, &env, &mut state), expected);
        let logged: Vec<String> = std::fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            logged,
            vec![
                "--version",
                "-p /usage --output-format json --print-timeout 20s",
                "-p /usage --output-format json --print-timeout 20s",
            ]
        );
    }

    #[test]
    fn fetch_rejects_old_versions_and_latches_model_turns_and_sign_in_prompts() {
        let tmp = tempfile::tempdir().unwrap();
        write_token(tmp.path());
        let env = test_env(tmp.path());

        // Older than 1.1.11: never invokes /usage, and latches unsupported so
        // --version isn't re-spawned on later polls either.
        let old_calls = tmp.path().join("old.log");
        let old_bin = write_script(
            tmp.path(),
            "agy-old",
            &format!(
                "#!/bin/sh\necho \"$*\" >> \"{}\"\nif [ \"$1\" = \"--version\" ]; then echo 1.1.10; fi\n",
                old_calls.display()
            ),
        );
        let mut state = State::default();
        assert_eq!(
            fetch_program(&old_bin, &env, &mut state),
            FetchOutcome::Skip
        );
        assert_eq!(
            fetch_program(&old_bin, &env, &mut state),
            FetchOutcome::Skip
        );
        assert_eq!(
            std::fs::read_to_string(&old_calls).unwrap().trim(),
            "--version"
        );

        // Model turn on /usage: latches unsupported so it is not invoked again.
        let billed_calls = tmp.path().join("billed.log");
        let billed_bin = write_script(
            tmp.path(),
            "agy-billed",
            &format!(
                "#!/bin/sh\necho \"$*\" >> \"{}\"\n\
                 if [ \"$1\" = \"--version\" ]; then echo 1.5.29; exit 0; fi\n\
                 echo '{{\"conversation_id\":\"conv-1\",\"status\":\"SUCCESS\",\"num_turns\":1}}'\n",
                billed_calls.display()
            ),
        );
        let mut state = State::default();
        assert_eq!(
            fetch_program(&billed_bin, &env, &mut state),
            FetchOutcome::Skip
        );
        assert_eq!(
            fetch_program(&billed_bin, &env, &mut state),
            FetchOutcome::Skip
        );
        let logged: Vec<String> = std::fs::read_to_string(&billed_calls)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(logged.len(), 2, "second fetch must be latched off");

        // Interactive browser sign-in prompt sets sign_in_hold and reports SignedOut.
        let signin_bin = write_script(
            tmp.path(),
            "agy-signin",
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo 1.5.29; exit 0; fi\n\
             echo 'Authentication required. Please visit the URL: https://example.com' >&2\n\
             exit 1\n",
        );
        let mut state = State::default();
        assert!(!state.sign_in_hold);
        assert_eq!(
            fetch_program(&signin_bin, &env, &mut state),
            FetchOutcome::SignedOut
        );
        assert!(state.sign_in_hold);
    }

    #[test]
    fn poller_republishes_on_profile_switch_clears_on_sign_out_and_recovers_on_now() {
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};

        let (global_tx, global_rx) = channel();
        let (poll_tx, poll_rx) = channel();
        let w = |pct| vec![win(PlanSpan::FiveHours, pct, None, "Gemini Models")];
        let outcomes = Arc::new(Mutex::new(VecDeque::from([
            (FetchOutcome::Windows(w(42)), false),
            (FetchOutcome::SignedOut, true),
            (FetchOutcome::Windows(w(55)), false),
        ])));
        let calls = Arc::new(Mutex::new(0usize));
        let outcomes_bg = outcomes.clone();
        let calls_bg = calls.clone();
        let handle = thread::spawn(move || {
            run_loop(
                &global_tx,
                &poll_rx,
                Duration::from_secs(60),
                Duration::from_millis(200),
                move |_env, state| {
                    *calls_bg.lock().unwrap() += 1;
                    let (outcome, hold) = outcomes_bg
                        .lock()
                        .unwrap()
                        .pop_front()
                        .unwrap_or((FetchOutcome::Skip, false));
                    state.sign_in_hold = hold;
                    outcome
                },
            );
        });

        let recv_usage = |timeout| match global_rx.recv_timeout(timeout).unwrap() {
            GlobalMsg::PlanUsage {
                profile,
                harness,
                usage,
            } => {
                assert_eq!(harness, Harness::Agy);
                (profile, usage.map(|u| u.windows.first().unwrap().used_pct))
            }
            _ => panic!("unexpected GlobalMsg"),
        };

        let env = BTreeMap::from([("HOME".to_owned(), "/tmp/fake".to_owned())]);
        poll_tx
            .send(Poll::Profile {
                id: "a".into(),
                env: Some(env.clone()),
            })
            .unwrap();
        assert_eq!(recv_usage(Duration::from_secs(2)), ("a".into(), Some(42)));
        assert_eq!(*calls.lock().unwrap(), 1);

        // Switching to another profile with the same env within min_gap
        // republishes immediately without another fetch.
        poll_tx
            .send(Poll::Profile {
                id: "b".into(),
                env: Some(env),
            })
            .unwrap();
        assert_eq!(recv_usage(Duration::from_secs(2)), ("b".into(), Some(42)));
        assert_eq!(*calls.lock().unwrap(), 1);

        // After min_gap, Poll::Now triggers a fetch that reports SignedOut and
        // sets sign_in_hold, clearing the cached reading.
        thread::sleep(Duration::from_millis(220));
        poll_tx.send(Poll::Now).unwrap();
        assert_eq!(recv_usage(Duration::from_secs(2)), ("b".into(), None));
        assert_eq!(*calls.lock().unwrap(), 2);

        // Another Poll::Now lifts sign_in_hold and reads fresh usage.
        thread::sleep(Duration::from_millis(220));
        poll_tx.send(Poll::Now).unwrap();
        assert_eq!(recv_usage(Duration::from_secs(2)), ("b".into(), Some(55)));
        assert_eq!(*calls.lock().unwrap(), 3);

        drop(poll_tx);
        handle.join().unwrap();
    }

    #[test]
    fn oauth_token_path_ignores_transcript_store_override() {
        let home = std::path::Path::new("/Users/alice");
        assert_eq!(
            oauth_token_path(home),
            PathBuf::from("/Users/alice/.gemini/antigravity-cli/antigravity-oauth-token")
        );
        // Even when CHASM_AGY_STORE is present in a child env, Harness::Agy
        // config resolution never redirects credential/config paths to it.
        let env = BTreeMap::from([(
            chasm_history::agy::STORE_ENV.to_owned(),
            "/tmp/demo-agy-store".to_owned(),
        )]);
        assert_eq!(
            chasm_model::Harness::Agy
                .config_dir_from_env(&env, home)
                .join(TOKEN_FILE_NAME),
            oauth_token_path(home)
        );
    }
}
