//! Read-only diagnostics. Call run on a background thread. Only SafeReport
//! and its text rendering are suitable for sharing.
mod daemon;
mod local;

use Severity::*;
use chasm_core::channel::ChannelPaths;
use serde::Serialize;
use std::{
    fmt::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Installation,
    Daemon,
    Configuration,
    Harnesses,
    Tools,
    Notifications,
}

impl Section {
    pub const ALL: [Self; 6] = [
        Self::Installation,
        Self::Daemon,
        Self::Configuration,
        Self::Harnesses,
        Self::Tools,
        Self::Notifications,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Self::Installation => "Installation",
            Self::Daemon => "Daemon",
            Self::Configuration => "Configuration",
            Self::Harnesses => "Harnesses",
            Self::Tools => "Tools",
            Self::Notifications => "Notifications",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Skipped,
    Pass,
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Missing,
    Refused,
    Incompatible,
    TimedOut,
    Unavailable,
    Invalid,
    ChannelUnavailable,
    DaemonUnavailable,
    Disabled,
    Recovering,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Retry,
    OpenConfig,
    Recheck,
}

#[derive(Clone, Debug, Serialize)]
pub struct SafeFinding {
    pub check: &'static str,
    pub section: Section,
    pub label: &'static str,
    pub severity: Severity,
    pub value: &'static str,
    pub reason: Option<Reason>,
    pub effect: Option<&'static str>,
    pub remedy: Option<&'static str>,
    pub action: Option<Action>,
    pub line: Option<u32>,
    pub profile: Option<usize>,
    pub count: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Finding {
    /// Local expansion key. May contain private data.
    pub id: String,
    pub label: String,
    pub value: String,
    pub evidence: Vec<String>,
    safe: SafeFinding,
}

impl std::ops::Deref for Finding {
    type Target = SafeFinding;
    fn deref(&self) -> &Self::Target {
        &self.safe
    }
}

fn row(
    section: Section,
    check: &'static str,
    label: &'static str,
    severity: Severity,
    value: &'static str,
) -> Finding {
    Finding {
        id: check.into(),
        label: label.into(),
        value: value.into(),
        evidence: vec![],
        safe: SafeFinding {
            check,
            section,
            label,
            severity,
            value,
            reason: None,
            effect: None,
            remedy: None,
            action: None,
            line: None,
            profile: None,
            count: None,
        },
    }
}
impl Finding {
    fn reason(mut self, r: Reason) -> Self {
        self.safe.reason = Some(r);
        self
    }
    fn help(mut self, effect: &'static str, remedy: &'static str, action: Action) -> Self {
        self.safe.effect = Some(effect);
        self.safe.remedy = Some(remedy);
        self.safe.action = Some(action);
        self
    }
    fn detail(mut self, value: impl ToString) -> Self {
        self.value = value.to_string();
        self
    }
    fn evidence(mut self, e: impl ToString) -> Self {
        self.evidence.push(e.to_string());
        self
    }
    fn count(mut self, n: usize) -> Self {
        self.safe.count = Some(n);
        self.value = format!("{} · {n}", self.value);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Running,
    Cancelled,
    Complete,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub timestamp_ms: u64,
    pub state: State,
    pub findings: Vec<Finding>,
    pub completed: usize,
    pub total: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct SafeReport {
    pub timestamp_ms: u64,
    pub state: State,
    pub version: &'static str,
    pub os: &'static str,
    pub protocol: u16,
    pub severity: Option<Severity>,
    pub findings: Vec<SafeFinding>,
}

impl Report {
    pub fn severity(&self) -> Option<Severity> {
        self.findings.iter().map(|f| f.severity).max()
    }
    pub fn section_severity(&self, s: Section) -> Option<Severity> {
        self.findings
            .iter()
            .filter(|f| f.section == s)
            .map(|f| f.severity)
            .max()
    }
    pub fn safe(&self) -> SafeReport {
        SafeReport {
            timestamp_ms: self.timestamp_ms,
            state: self.state,
            version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            protocol: chasm_protocol::PROTOCOL,
            severity: if self.state == State::Complete {
                self.severity()
            } else {
                None
            },
            findings: self.findings.iter().map(|f| f.safe.clone()).collect(),
        }
    }
    pub fn text(&self) -> String {
        self.safe().text()
    }
}
impl SafeReport {
    pub fn text(&self) -> String {
        let mut out = format!(
            "Chasm {} · {} · protocol {}\n{:?} · Unix time {} ms\n",
            self.version, self.os, self.protocol, self.state, self.timestamp_ms
        );
        let mut section = None;
        for f in &self.findings {
            if section != Some(f.section) {
                section = Some(f.section);
                let _ = writeln!(out, "\n{}", f.section.title());
            }
            let _ = write!(out, "  {:?}  ", f.severity);
            if let Some(p) = f.profile {
                let _ = write!(out, "Profile {p} · ");
            }
            let _ = write!(out, "{}  {}", f.label, f.value);
            if let Some(n) = f.count {
                let _ = write!(out, " · {n}");
            }
            if let Some(n) = f.line {
                let _ = write!(out, " · line {n}");
            }
            out.push('\n');
            for line in [f.effect, f.remedy].into_iter().flatten() {
                let _ = writeln!(out, "    {line}");
            }
        }
        out
    }
}

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);
impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed)
    }
    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

const BUDGET: Duration = Duration::from_secs(3);
type Probe = fn(&ChannelPaths) -> Vec<Finding>;
use Section::*;
const PROBES: &[(Section, &str, &str, Probe)] = &[
    (Daemon, "socket", "Runtime socket", daemon::socket),
    (Daemon, "status", "Daemon status", daemon::status),
    (Configuration, "config", "Config file", local::config),
    (
        Configuration,
        "profiles",
        "Unknown profiles",
        daemon::profiles,
    ),
    (Harnesses, "index", "Harness availability", daemon::index),
    (
        Notifications,
        "banners",
        "Desktop banners",
        local::notifications,
    ),
    #[cfg(target_os = "macos")]
    (Installation, "launch", "LaunchAgent", local::launch),
];

const COUNT: usize = PROBES.len() + 3;
type Output = (Vec<Finding>, Option<ChannelPaths>);
type Sender = mpsc::Sender<(usize, Option<Output>)>;

// A filesystem lookup or connect can outlive the caller's deadline.
// Limit these per check so a stuck mount cannot exhaust other checks.
fn start(
    tx: &Sender,
    index: usize,
    cancel: &Cancellation,
    job: impl FnOnce() -> Output + Send + 'static,
) {
    use std::sync::atomic::AtomicUsize;
    static ACTIVE: [AtomicUsize; COUNT] = [const { AtomicUsize::new(0) }; COUNT];
    struct Slot(usize);
    impl Drop for Slot {
        fn drop(&mut self) {
            ACTIVE[self.0].fetch_sub(1, Ordering::Relaxed);
        }
    }
    if cancel.cancelled() {
        return;
    }
    if ACTIVE[index]
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < 4).then_some(n + 1)
        })
        .is_err()
    {
        let _ = tx.send((index, None));
        return;
    }
    let slot = Slot(index);
    let reply = tx.clone();
    let token = cancel.clone();
    if std::thread::Builder::new()
        .spawn(move || {
            let _slot = slot;
            if !token.cancelled() {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).ok();
                let _ = reply.send((index, result));
            }
        })
        .is_err()
    {
        let _ = tx.send((index, None));
    }
}

fn channel(paths: Option<ChannelPaths>) -> Output {
    match paths.map(Ok).unwrap_or_else(ChannelPaths::current) {
        Ok(p) => (
            vec![
                row(Installation, "channel", "Channel", Pass, "Resolved")
                    .detail(&p.channel)
                    .evidence(p.data_dir.display()),
            ],
            Some(p),
        ),
        Err(e) => (
            vec![
                row(
                    Installation,
                    "channel",
                    "Channel",
                    Error,
                    "Cannot resolve channel",
                )
                .reason(Reason::Invalid)
                .evidence(e)
                .help(
                    "Channel checks cannot run.",
                    "Check CHASM_CHANNEL and the home directory.",
                    Action::Recheck,
                ),
            ],
            None,
        ),
    }
}

/// Resolve the current channel unless the caller already has its paths.
/// Progress contains only finished groups. The final snapshot is returned.
pub fn run(
    paths: Option<ChannelPaths>,
    cancel: &Cancellation,
    mut progress: impl FnMut(&Report),
) -> Report {
    let mut report = Report {
        timestamp_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
        state: State::Running,
        findings: vec![],
        completed: 0,
        total: COUNT,
    };
    let checks = [
        (Installation, "channel", "Channel"),
        (Installation, "install", "Installation"),
        (Tools, "tools", "Commands"),
    ]
    .into_iter()
    .chain(PROBES.iter().map(|&(s, id, label, _)| (s, id, label)))
    .collect::<Vec<_>>();
    let mut groups: [Option<Vec<Finding>>; COUNT] = std::array::from_fn(|_| None);
    let (tx, rx) = mpsc::channel();
    let deadline = Instant::now() + BUDGET + Duration::from_millis(250);
    start(&tx, 0, cancel, move || channel(paths));
    start(&tx, 1, cancel, || (local::installation(), None));
    start(&tx, 2, cancel, || (local::tools(), None));
    while report.completed < COUNT && !cancel.cancelled() {
        let left = deadline.saturating_duration_since(Instant::now());
        let result = rx.recv_timeout(left.min(Duration::from_millis(30)));
        if cancel.cancelled() {
            break;
        }
        let timed_out = result.is_err();
        if timed_out && Instant::now() < deadline {
            continue;
        }
        let (i, output) =
            result.unwrap_or_else(|_| (groups.iter().position(Option::is_none).unwrap(), None));
        let (section, id, label) = checks[i];
        let (rows, resolved) = output.unwrap_or_else(|| {
            let severity = if matches!(id, "channel" | "status" | "config" | "install" | "tools") {
                Error
            } else {
                Warning
            };
            let (value, reason) = if timed_out {
                ("Timed out", Reason::TimedOut)
            } else {
                ("Check unavailable", Reason::Unavailable)
            };
            (
                vec![
                    row(section, id, label, severity, value)
                        .reason(reason)
                        .help(
                            "The check did not finish.",
                            "Retry when the system responds.",
                            Action::Retry,
                        ),
                ],
                None,
            )
        });
        groups[i] = Some(rows);
        if i == 0 {
            for (n, &(section, id, label, probe)) in PROBES.iter().enumerate() {
                if let Some(p) = resolved.clone() {
                    start(&tx, n + 3, cancel, move || (probe(&p), None));
                } else {
                    groups[n + 3] = Some(vec![
                        row(section, id, label, Skipped, "Channel unavailable")
                            .reason(Reason::ChannelUnavailable),
                    ]);
                }
            }
        }
        report.completed = groups.iter().flatten().count();
        report.findings = groups.iter().flatten().flatten().cloned().collect();
        report.findings.sort_by_key(|f| f.section);
        progress(&report);
    }
    report.state = if cancel.cancelled() {
        State::Cancelled
    } else {
        State::Complete
    };
    report
}
#[cfg(all(test, unix))]
mod tests;
