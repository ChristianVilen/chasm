//! Claude's plan usage, read from the same endpoint its `/usage` reads.
//!
//! Runs report usage only while they run, and only for the account they
//! run as, so a figure built from them goes stale between turns and misses
//! Claude sessions outside Chasm. [`spawn`] asks Anthropic for the active
//! profile's usage on an interval, and when told a turn happened.
//!
//! The login is only read, never refreshed: Claude rotates its refresh
//! token when it renews the access token, and a second client doing so
//! would sign it out. A login whose access token has expired is skipped
//! until Claude renews it, and the runs' reports stand in meanwhile.
//!
//! Each read also names who the profile is signed in as, from Claude's
//! config file, whether or not its usage could be read.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use chasm_model::{Harness, PlanSpan, PlanUsage, PlanWindow};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::publish::global::GlobalMsg;
use crate::{curl, now_ms};

/// How long usage is left unread when nothing asks for it sooner.
const INTERVAL: Duration = Duration::from_secs(60);
/// The shortest time between two reads.
const MIN_GAP: Duration = Duration::from_secs(10);
const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

/// What the poller is told.
pub enum Poll {
    /// Read the usage of the account logged in at this profile's Claude
    /// configuration directory, from now on, and its account from Claude's
    /// config file at `config_file`.
    Profile {
        id: String,
        claude_dir: PathBuf,
        config_file: PathBuf,
    },
    /// A turn ran: read now.
    Now,
}

/// Starts the poller, whose results go to `global`.
pub fn spawn(global: Sender<GlobalMsg>) -> Sender<Poll> {
    let (tx, rx) = channel();
    let _ = thread::Builder::new()
        .name("chasmd-claude-usage".into())
        .spawn(move || run(&global, &rx));
    tx
}

fn run(global: &Sender<GlobalMsg>, rx: &Receiver<Poll>) {
    let mut target: Option<(String, PathBuf, PathBuf)> = None;
    // The account last sent for the target, so an unchanged one isn't sent
    // again.
    let mut account: Option<Option<chasm_protocol::Account>> = None;
    let mut last: Option<Instant> = None;
    let mut due = Instant::now();
    loop {
        match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(Poll::Profile {
                id,
                claude_dir,
                config_file,
            }) => {
                target = Some((id, claude_dir, config_file));
                account = None;
                due = Instant::now();
            }
            Ok(Poll::Now) => due = due.min(Instant::now()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if Instant::now() < due {
            continue;
        }
        if let Some(at) = last
            && at.elapsed() < MIN_GAP
        {
            due = at + MIN_GAP;
            continue;
        }
        last = Some(Instant::now());
        due = Instant::now() + INTERVAL;
        let Some((profile, dir, config_file)) = &target else {
            continue;
        };
        let read = crate::account::claude(config_file);
        if account.as_ref() != Some(&read) {
            let msg = GlobalMsg::Account {
                profile: profile.clone(),
                harness: Harness::Claude,
                account: read.clone(),
            };
            if global.send(msg).is_err() {
                return;
            }
            account = Some(read);
        }
        if let Some(windows) = fetch(dir) {
            let usage = PlanUsage {
                at_ms: now_ms(),
                windows,
            };
            let msg = GlobalMsg::PlanUsage {
                profile: profile.clone(),
                harness: Harness::Claude,
                usage: Some(usage),
            };
            if global.send(msg).is_err() {
                return;
            }
        }
    }
}

/// The usage windows of the account logged in for `claude_dir`; `None`
/// when there is no usable login or the read fails.
fn fetch(claude_dir: &Path) -> Option<Vec<PlanWindow>> {
    let token = access_token(claude_dir)?;
    let auth = curl::quoted(&format!("Authorization: Bearer {token}"))?;
    // The header goes through curl's config on stdin, out of `ps`.
    let config = format!(
        "silent\nfail\nmax-time = 15\nurl = \"{USAGE_URL}\"\n\
         header = {auth}\n\
         header = \"anthropic-beta: oauth-2025-04-20\"\n"
    );
    let mut curl = Command::new("curl");
    curl.args(["-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = chasm_core::spawn::spawn(&mut curl).ok()?;
    child.stdin.take()?.write_all(config.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    out.status
        .success()
        .then(|| parse(&String::from_utf8_lossy(&out.stdout)))
        .flatten()
}

/// The windows of an `/api/oauth/usage` response: `five_hour` and
/// `seven_day`, each with a `utilization` in percent and `resets_at` as an
/// ISO 8601 time. A window without a utilization is left out; `None` when
/// the body isn't a usage report or reports no window.
pub fn parse(body: &str) -> Option<Vec<PlanWindow>> {
    let v: Value = serde_json::from_str(body).ok()?;
    let windows: Vec<PlanWindow> = [
        ("five_hour", PlanSpan::FiveHours),
        ("seven_day", PlanSpan::SevenDays),
    ]
    .into_iter()
    .filter_map(|(name, span)| {
        let w = &v[name];
        let used = w["utilization"]
            .as_f64()
            .filter(|u| u.is_finite() && *u >= 0.)?;
        Some(PlanWindow {
            span,
            used_pct: used.round().min(f64::from(u16::MAX)) as u16,
            resets_at_ms: w["resets_at"]
                .as_str()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis()),
            group: None,
        })
    })
    .collect();
    (!windows.is_empty()).then_some(windows)
}

/// The keychain service Claude stores the login of `claude_dir` under: its
/// default directory's has no suffix, any other's has the first eight hex
/// digits of the SHA-256 of the directory's path.
pub fn keychain_service(claude_dir: &Path, default_dir: &Path) -> String {
    let norm = |p: &Path| p.components().collect::<PathBuf>();
    if norm(claude_dir) == norm(default_dir) {
        return "Claude Code-credentials".to_owned();
    }
    let digest = Sha256::digest(claude_dir.to_string_lossy().as_bytes());
    let hex: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("Claude Code-credentials-{hex}")
}

/// The login's access token, if it hasn't expired.
fn access_token(claude_dir: &Path) -> Option<String> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let stored = keychain(claude_dir, &home)
        .or_else(|| std::fs::read_to_string(claude_dir.join(".credentials.json")).ok())?;
    token_of(&stored, now_ms())
}

/// The access token in the credentials JSON `stored`, unless it expires
/// by `now_ms`.
pub fn token_of(stored: &str, now_ms: i64) -> Option<String> {
    let v: Value = serde_json::from_str(stored).ok()?;
    let login = &v["claudeAiOauth"];
    if login["expiresAt"].as_i64().is_some_and(|at| at <= now_ms) {
        return None;
    }
    login["accessToken"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

#[cfg(target_os = "macos")]
fn keychain(claude_dir: &Path, home: &Path) -> Option<String> {
    let user = objc2_foundation::NSUserName();
    // An isolated HOME (e.g. a demo) must not read the host's default login.
    let os_home = objc2_foundation::NSHomeDirectoryForUser(Some(&user))?;
    if home != Path::new(&os_home.to_string()) {
        return None;
    }
    let mut cmd = keychain_query(claude_dir, home, &user.to_string())?;
    let out = chasm_core::spawn::output(&mut cmd).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Claude keys a login by both service and macOS account. A service-only
/// query can return another account's login, even an expired one.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn keychain_query(claude_dir: &Path, home: &Path, account: &str) -> Option<Command> {
    if account.is_empty() {
        return None;
    }
    let service = keychain_service(claude_dir, &home.join(".claude"));
    let mut cmd = Command::new("/usr/bin/security");
    cmd.args(["find-generic-password", "-s", &service, "-a", account, "-w"]);
    Some(cmd)
}

#[cfg(not(target_os = "macos"))]
fn keychain(_: &Path, _: &Path) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_gives_each_window_in_percent_with_its_reset() {
        let body = r#"{"five_hour":{"utilization":23.4,"resets_at":"2026-12-11T12:00:00.5+00:00"},
            "seven_day":{"utilization":90.6,"resets_at":"2026-12-11T19:00:00+00:00"},
            "seven_day_opus":{"utilization":99.0,"resets_at":null},"extra_usage":null}"#;
        let windows = parse(body).unwrap();
        assert_eq!(
            windows,
            vec![
                PlanWindow {
                    span: PlanSpan::FiveHours,
                    used_pct: 23,
                    resets_at_ms: Some(1_796_990_400_500),
                    group: None,
                },
                PlanWindow {
                    span: PlanSpan::SevenDays,
                    used_pct: 91,
                    resets_at_ms: Some(1_797_015_600_000),
                    group: None,
                },
            ]
        );
    }

    #[test]
    fn a_window_without_utilization_is_left_out_and_no_window_is_no_report() {
        let one = r#"{"five_hour":{"utilization":null,"resets_at":null},
            "seven_day":{"utilization":4,"resets_at":null}}"#;
        let windows = parse(one).unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].span, PlanSpan::SevenDays);
        assert_eq!(parse(r#"{"type":"error","error":{}}"#), None);
        assert_eq!(parse("not json"), None);
    }

    #[test]
    fn the_keychain_service_follows_the_config_dir() {
        let home = Path::new("/Users/x");
        assert_eq!(
            keychain_service(Path::new("/Users/x/./.claude/"), &home.join(".claude")),
            "Claude Code-credentials"
        );
        // sha256("/Users/alice/.claude-work")[..8], as Claude names it.
        assert_eq!(
            keychain_service(
                Path::new("/Users/alice/.claude-work"),
                &home.join(".claude")
            ),
            "Claude Code-credentials-be865d75"
        );
    }

    #[test]
    #[cfg(unix)]
    fn duplicate_keychain_entries_are_scoped_to_account_and_profile() {
        let home = Path::new("/Users/alice");
        let default = home.join(".claude");
        let work = home.join(".claude-work");
        let personal_service = "Claude Code-credentials";
        let work_service = "Claude Code-credentials-be865d75";
        let entries = [
            (personal_service, "old", "stale", 100),
            (personal_service, "current", "personal", 300),
            (work_service, "current", "work", 300),
        ];
        // security returns the first entry matching all supplied filters.
        let lookup = |dir: &Path, account: &str| {
            let cmd = keychain_query(dir, home, account)?;
            let args: Vec<_> = cmd.get_args().collect();
            let filter = |flag: &str| args.windows(2).find(|a| a[0] == flag).map(|a| a[1]);
            let (_, _, token, expiry) = entries.iter().find(|(service, user, ..)| {
                filter("-s").is_none_or(|s| s == *service)
                    && filter("-a").is_none_or(|a| a == *user)
            })?;
            let stored =
                serde_json::json!({"claudeAiOauth":{"accessToken":token,"expiresAt":expiry}});
            token_of(&stored.to_string(), 200)
        };
        assert_eq!(lookup(&default, "current").as_deref(), Some("personal"));
        assert_eq!(lookup(&work, "current").as_deref(), Some("work"));
        assert_eq!(lookup(&default, "absent"), None);
        assert_eq!(lookup(&work, "old"), None);
        assert!(keychain_query(&default, home, "").is_none());
    }

    #[test]
    fn an_expired_login_gives_no_token() {
        let stored = r#"{"claudeAiOauth":{"accessToken":"t","expiresAt":2000}}"#;
        assert_eq!(token_of(stored, 1000).as_deref(), Some("t"));
        assert_eq!(token_of(stored, 2000), None);
        assert_eq!(token_of(r#"{"mcpOAuth":{}}"#, 0), None);
    }
}
