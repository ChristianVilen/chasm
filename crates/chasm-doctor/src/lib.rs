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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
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
    WorkerFailed,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    Caller,
    Daemon,
}

#[derive(Clone, Debug, Serialize)]
pub struct SafeFinding {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_source: Option<ConfigSource>,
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
    /// Local edit target, bound to this run even while previous results remain visible.
    pub config_path: Option<std::path::PathBuf>,
    /// The file beside the config the finding is about instead, relative to
    /// it: a theme's.
    pub file: Option<String>,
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
        config_path: None,
        file: None,
        safe: SafeFinding {
            config_source: match section {
                Configuration if matches!(check, "config" | "validation" | "defined") => {
                    Some(ConfigSource::Caller)
                }
                Configuration | Harnesses => Some(ConfigSource::Daemon),
                _ => None,
            },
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
    fn diagnostic(
        mut self,
        d: &chasm_config::Diagnostic,
        occurrences: &mut std::collections::BTreeMap<String, usize>,
    ) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        (&d.file, &d.key, d.line, &d.message, self.severity).hash(&mut hash);
        let key = format!("{}:{:x}", self.check, hash.finish());
        let index = occurrences.entry(key.clone()).or_default();
        self.id = format!("{key}:{index}");
        *index += 1;
        self.safe.line = d.line;
        if let Some(line) = d.line {
            self.label = format!("{} · line {line}", self.label);
        }
        self.value = match &d.key {
            Some(key) => format!("{key}: {}", d.message),
            None => d.message.clone(),
        };
        if let Some(file) = &d.file {
            self.value = format!("{file}: {}", self.value);
            self.file = Some(file.clone());
        }
        self
    }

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
    Failed,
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
    /// Record failure to launch the outer worker before any probes started.
    pub fn worker_failed(&mut self) {
        self.state = State::Failed;
        self.findings.push(
            row(
                Installation,
                "worker",
                "Diagnostics",
                Error,
                "Could not start checks",
            )
            .reason(Reason::WorkerFailed)
            .help(
                "No checks ran.",
                "Try running diagnostics again.",
                Action::Retry,
            ),
        );
    }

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
const RUN_BUDGET: Duration = BUDGET.saturating_add(Duration::from_millis(250));
type Probe = fn(&ChannelPaths) -> Vec<Finding>;
use Section::*;
const PROBES: &[(Section, &str, &str, Probe)] = &[
    (Daemon, "socket", "Runtime socket", daemon::socket),
    (Daemon, "status", "Daemon status", daemon::status),
    (Configuration, "config", "Caller config", local::config),
    (
        Configuration,
        "daemon_config",
        "Daemon config",
        daemon::config,
    ),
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

type LocalProbe = fn() -> Vec<Finding>;
const INSTALL: &[(&str, &str, LocalProbe)] = &[
    ("app", "Desktop app", local::app),
    ("chasmd", "Daemon executable", local::daemon_executable),
];
/// The CLI check, then the tools: these search the daemon's `PATH`, so
/// they start once the daemon status check has finished.
const CLI: usize = 1 + INSTALL.len();
const TOOL_START: usize = CLI + 1;
const CHANNEL_START: usize = TOOL_START + local::TOOLS.len();
const COUNT: usize = PROBES.len() + CHANNEL_START;
const STATUS: usize = CHANNEL_START + 1;
const _: () = assert!(matches!(
    PROBES[STATUS - CHANNEL_START].1.as_bytes(),
    b"status"
));

/// What a check learned that later checks use.
enum Resolved {
    Nothing,
    Channel(ChannelPaths),
    /// The `PATH` the daemon reported, if it did.
    DaemonPath(Option<String>),
}
type Output = (Vec<Finding>, Resolved);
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
            Resolved::Channel(p),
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
            Resolved::Nothing,
        ),
    }
}

fn unfinished(
    (section, id, label): (Section, &'static str, &'static str),
    timed_out: bool,
) -> Vec<Finding> {
    let severity = if matches!(id, "channel" | "status" | "config" | "chasmd" | "git") {
        Error
    } else {
        Warning
    };
    let (value, reason) = if timed_out {
        ("Timed out", Reason::TimedOut)
    } else {
        ("Check unavailable", Reason::WorkerFailed)
    };
    vec![
        row(section, id, label, severity, value)
            .reason(reason)
            .help(
                "The check did not finish.",
                "Retry when the system responds.",
                Action::Retry,
            ),
    ]
}

/// Run from the desktop app. Resolve the current channel unless the caller already has its paths.
/// Progress contains only finished groups. The final snapshot is returned.
pub fn run(
    paths: Option<ChannelPaths>,
    cancel: &Cancellation,
    progress: impl FnMut(&Report),
) -> Report {
    run_for(
        paths,
        cancel,
        progress,
        "Running app version",
        RUN_BUDGET,
        None,
    )
}

/// Use the workspace publication behind the desktop config banner, even
/// when a new connection to the daemon is unavailable.
pub fn run_app(
    paths: ChannelPaths,
    published: Option<&chasm_protocol::AppConfig>,
    cancel: &Cancellation,
    progress: impl FnMut(&Report),
) -> Report {
    run_for(
        Some(paths),
        cancel,
        progress,
        "Running app version",
        RUN_BUDGET,
        published,
    )
}

pub fn run_cli() -> SafeReport {
    run_for(
        None,
        &Cancellation::default(),
        |_| {},
        "Running CLI version",
        RUN_BUDGET,
        None,
    )
    .safe()
}

fn run_for(
    paths: Option<ChannelPaths>,
    cancel: &Cancellation,
    mut progress: impl FnMut(&Report),
    version_label: &'static str,
    budget: Duration,
    published: Option<&chasm_protocol::AppConfig>,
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
    let checks = [(Installation, "channel", "Channel")]
        .into_iter()
        .chain(
            INSTALL
                .iter()
                .map(|&(id, label, _)| (Installation, id, label)),
        )
        .chain([(Installation, "cli", "CLI on PATH")])
        .chain(local::TOOLS.iter().map(|&(name, ..)| (Tools, name, name)))
        .chain(PROBES.iter().map(|&(s, id, label, _)| (s, id, label)))
        .collect::<Vec<_>>();
    let mut groups: [Option<Vec<Finding>>; COUNT] = std::array::from_fn(|_| None);
    let (tx, rx) = mpsc::channel();
    let deadline = Instant::now() + budget;
    start(&tx, 0, cancel, move || channel(paths));
    let build = local::build(version_label);
    let daemon_path = published
        .filter(|c| !c.path.contains('\u{fffd}'))
        .map(|c| std::path::PathBuf::from(&c.path))
        .filter(|p| p.is_absolute());
    if let Some(config) = published {
        let index = checks
            .iter()
            .position(|&(_, id, _)| id == "daemon_config")
            .unwrap();
        groups[index] = Some(daemon::published_config(config));
    }
    let caller_path = chasm_config::path_from_process().filter(|p| p.is_absolute());
    for (n, &(_, _, probe)) in INSTALL.iter().enumerate() {
        start(&tx, n + 1, cancel, move || (probe(), Resolved::Nothing));
    }
    let mut daemon_reported = None;
    let mut searching = false;
    while report.completed < COUNT && !cancel.cancelled() {
        let left = deadline.saturating_duration_since(Instant::now());
        let result = rx.recv_timeout(left.min(Duration::from_millis(30)));
        if cancel.cancelled() {
            break;
        }
        if Instant::now() >= deadline {
            for (group, &check) in groups.iter_mut().zip(&checks) {
                group.get_or_insert_with(|| unfinished(check, true));
            }
        } else {
            let Ok((i, output)) = result else { continue };
            let (rows, resolved) =
                output.unwrap_or_else(|| (unfinished(checks[i], false), Resolved::Nothing));
            groups[i] = Some(rows);
            let resolved = match resolved {
                Resolved::Channel(p) => Some(p),
                Resolved::DaemonPath(path) => {
                    daemon_reported = path;
                    None
                }
                Resolved::Nothing => None,
            };
            if i == 0 {
                for (n, &(section, id, label, probe)) in PROBES.iter().enumerate() {
                    if groups[n + CHANNEL_START].is_some() {
                        continue;
                    }
                    if id == "config"
                        && let (Some(p), Some(config)) = (resolved.clone(), published)
                    {
                        let Some(path) = daemon_path.clone() else {
                            groups[n + CHANNEL_START] = Some(vec![
                                row(
                                    Configuration,
                                    "config",
                                    "Daemon file",
                                    Skipped,
                                    "No usable absolute path",
                                )
                                .reason(Reason::Unavailable),
                            ]);
                            continue;
                        };
                        let diagnostics = config.diagnostics.clone();
                        start(&tx, n + CHANNEL_START, cancel, move || {
                            (
                                local::config_at(&p, Some(path), &diagnostics),
                                Resolved::Nothing,
                            )
                        });
                    } else if let (Some(p), "status") = (resolved.clone(), id) {
                        start(&tx, n + CHANNEL_START, cancel, move || {
                            let (rows, path) = daemon::checked_status(&p);
                            (rows, Resolved::DaemonPath(path))
                        });
                    } else if let Some(p) = resolved.clone() {
                        start(&tx, n + CHANNEL_START, cancel, move || {
                            (probe(&p), Resolved::Nothing)
                        });
                    } else {
                        groups[n + CHANNEL_START] = Some(vec![
                            row(section, id, label, Skipped, "Channel unavailable")
                                .reason(Reason::ChannelUnavailable),
                        ]);
                    }
                }
            }
            if !searching && groups[STATUS].is_some() {
                searching = true;
                let search = local::Search::daemon(daemon_reported.take());
                let cli = search.clone();
                start(&tx, CLI, cancel, move || {
                    (local::cli(&cli), Resolved::Nothing)
                });
                for n in 0..local::TOOLS.len() {
                    let search = search.clone();
                    start(&tx, n + TOOL_START, cancel, move || {
                        (local::tool(n, &search), Resolved::Nothing)
                    });
                }
            }
        }
        report.completed = groups.iter().flatten().count();
        report.findings = std::iter::once(&build)
            .chain(groups.iter().flatten().flatten())
            .cloned()
            .collect();
        report.findings.sort_by_key(|f| f.section);
        for f in &mut report.findings {
            if published.is_some() && f.config_source == Some(ConfigSource::Caller) {
                f.safe.config_source = Some(ConfigSource::Daemon);
                f.safe.label = match f.check {
                    "validation" => "Daemon file validation",
                    "defined" => "Daemon file profiles",
                    _ => "Daemon file",
                };
                f.label = match f.line {
                    Some(line) => format!("{} · line {line}", f.safe.label),
                    None => f.safe.label.into(),
                };
            }
            if f.action == Some(Action::OpenConfig) {
                f.config_path = match f.config_source {
                    Some(ConfigSource::Caller) => caller_path.clone(),
                    Some(ConfigSource::Daemon) => daemon_path.clone(),
                    None => None,
                };
                if let (Some(path), Some(file)) = (&mut f.config_path, &f.file) {
                    path.set_file_name(file);
                }
            }
        }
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
