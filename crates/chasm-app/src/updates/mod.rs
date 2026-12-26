//! Chasm updating itself, in the app: the background check and download,
//! the status bar item ([`Item`]), the update sheet ([`sheet`]), Restart
//! to update, and What's new once a release first runs. The work is
//! `chasm_update`'s; this is its frontend, as `chasm update` is the CLI's.
//!
//! [`Updates`] is an app global. Only a release build checks on its own:
//! [`FIRST_CHECK`] after launch, then when the state says the next check
//! is due. A background failure says nothing but the item's tone; what
//! the user asked for (Check for Updates…) says how it went.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chasm_update::state::{CHECK_INTERVAL, FIRST_BACKOFF};
use chasm_update::{Download, Error, NotUpdatable, Offer, Progress, StateDir, Target, Updater};
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString, Task, actions};
use semver::Version;

use crate::actions::Actions;
use crate::sync::SyncHub;

pub mod control;
pub mod notes;
pub mod sheet;

actions!(updates, [CheckForUpdates, WhatsNew]);

/// Turns the automatic check off, as `updates.check: false` does.
pub const NO_CHECK_ENV: &str = "CHASM_NO_UPDATE_CHECK";

/// How long after launch the first automatic check waits.
pub const FIRST_CHECK: Duration = Duration::from_secs(30);

/// The wait after a background download fails, doubling up to
/// [`CHECK_INTERVAL`].
const DOWNLOAD_RETRY: Duration = Duration::from_secs(15 * 60);

/// Where an offer stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// No newer release known.
    Idle,
    /// Downloading the offer's archive.
    Downloading(Progress),
    /// Downloaded and verified: Restart to update installs it.
    Ready,
    /// Offered, but this installation doesn't update itself.
    Available,
    /// The download failed; it is tried again later.
    DownloadFailed(String),
    /// The download isn't what the signed manifest describes.
    VerifyFailed(String),
    /// Installing, handing chasmd over and starting the new app.
    Restarting,
    /// Restart to update failed. `swapped` when the new build is on disk
    /// already, so only reopening Chasm is left.
    RestartFailed { swapped: bool, message: String },
}

/// A check for a newer release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check {
    Idle,
    /// `manual` once the user asked for it, so its outcome is told.
    Running {
        manual: bool,
    },
    /// A check the user asked for failed: the sheet says why. `network`
    /// when the feed couldn't be reached.
    Failed {
        message: String,
        network: bool,
    },
}

/// What the update sheet shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The offer, or the check looking for one; for a build that doesn't
    /// update itself, why.
    Update,
    /// The notes of the releases after `from` up to this build: every
    /// release when `None`.
    WhatsNew { from: Option<Version> },
}

/// A toast the shell is to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub text: String,
    /// With a What's new button.
    pub whats_new: bool,
}

/// Why Restart to update failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The new build is installed already.
    pub swapped: bool,
    /// The download didn't verify: it is gone, and only downloading it
    /// again helps.
    pub unverified: bool,
    pub message: String,
}

/// Installs `download`, if any, into the target, hands chasmd over to the
/// installed build and starts the new app. Runs off the main thread.
pub type Perform =
    Arc<dyn Fn(Option<&Download>, Option<&Target>) -> Result<(), Failure> + Send + Sync>;

/// Saves the drafts before a restart and returns how many didn't save.
type SaveDrafts = Rc<dyn Fn(&mut App) -> Task<usize>>;

/// What the controller works with: the running build and installation,
/// and how it installs. Tests give their own.
pub struct Setup {
    /// The running build's version, without build metadata.
    pub current: Version,
    /// As the build calls itself (`0.2.0+<hash>` from source).
    pub build_id: String,
    /// A release build, which checks on its own and says What's new.
    pub release: bool,
    /// `None` where nothing can be checked: no version or platform.
    pub updater: Option<Updater>,
    pub state: Option<StateDir>,
    pub target: Result<Target, NotUpdatable>,
    /// Whether an install replaces the app where this one runs from: a
    /// bundle or an install tree, not a build run out of its checkout,
    /// whose chasmd is rebuilt as often as it.
    pub installed: bool,
    pub perform: Perform,
    /// Whether the automatic check is on (`updates.check`,
    /// [`NO_CHECK_ENV`]); asked before each.
    pub checks_on: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Setup {
    /// This process's build and installation.
    pub fn for_process(data_dir: &Path) -> Self {
        let updater = Updater::for_process(data_dir).ok();
        let current = chasm_update::version::parse_version(chasm_build::BUILD_ID)
            .unwrap_or_else(|| Version::new(0, 0, 0));
        let installer = updater.clone();
        Self {
            current,
            build_id: chasm_build::BUILD_ID.to_owned(),
            release: chasm_build::RELEASE,
            updater,
            state: Some(StateDir::new(data_dir)),
            target: Target::running(),
            installed: installed(),
            perform: Arc::new(move |download, target| {
                perform(installer.as_ref(), download, target)
            }),
            checks_on: Arc::new(checks_on),
        }
    }
}

/// Whether this process runs from where an install put it.
fn installed() -> bool {
    chasm_core::executable().is_ok_and(|exe| {
        chasm_core::channel::bundle_of(&exe).is_some()
            || (exe.parent()).is_some_and(|dir| dir.join(".chasm-channel").exists())
    })
}

/// Restart to update's work, off the main thread: install, hand chasmd
/// over, and start the new app.
fn perform(
    updater: Option<&Updater>,
    download: Option<&Download>,
    target: Option<&Target>,
) -> Result<(), Failure> {
    let failure = |e: Error| Failure {
        swapped: matches!(e, Error::AfterSwap(_)),
        unverified: matches!(e, Error::Verification(_)),
        message: e.to_string(),
    };
    let mut swapped = download.is_none();
    if let (Some(updater), Some(download), Some(target)) = (updater, download, target) {
        let installed = updater
            .install(download, target, &AtomicBool::new(false))
            .map_err(failure)?;
        swapped = true;
        installed.handover(true).map_err(failure)?;
    }
    crate::relaunch::spawn(true).map_err(|e| Failure {
        swapped,
        unverified: false,
        message: format!("{e:#}"),
    })
}

/// Whether the automatic check is on: `updates.check` in the config file,
/// unless [`NO_CHECK_ENV`] is set.
fn checks_on() -> bool {
    if std::env::var_os(NO_CHECK_ENV).is_some_and(|v| !v.is_empty()) {
        return false;
    }
    let (Some(path), Some(home)) = (chasm_config::path_from_process(), std::env::home_dir()) else {
        return true;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return true;
    };
    let channel = chasm_core::channel::Channel::current()
        .map_or_else(|_| "stable".to_owned(), |c| c.as_str().to_owned());
    chasm_config::parse_with_fonts(&text, &channel, &home, &NoFonts)
        .config
        .is_none_or(|c| c.updates.check)
}

/// Fonts nobody asks about: only `updates.check` is read.
struct NoFonts;

impl chasm_config::Fonts for NoFonts {
    fn installed(&self) -> Option<Vec<String>> {
        None
    }

    fn monospaced(&self, _: &str) -> bool {
        false
    }
}

/// The status bar's update item.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: SharedString,
    pub tone: Tone,
    pub glyph: Glyph,
    pub tip: Option<SharedString>,
    /// Opens the sheet when clicked.
    pub opens: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Something to act on.
    Accent,
    /// Put off with Later: still there, no longer asking.
    Seen,
    /// Under way, nothing to do.
    Quiet,
    Wait,
    Fail,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Glyph {
    Update,
    Spinner,
    /// A progress bar, 0 to 1.
    Bar(f32),
}

pub struct Updates {
    setup: Setup,
    phase: Phase,
    check: Check,
    offer: Option<Offer>,
    download: Option<Download>,
    /// The version put off with Later.
    seen: Option<Version>,
    /// Drafts that held the last Restart to update.
    held: Option<usize>,
    /// A later build chasmd runs, installed since the app started.
    newer_installed: Option<String>,
    /// The version this build replaced, when it first runs after an
    /// update.
    updated_from: Option<Version>,
    /// The sheet the shell is to open.
    request: Option<Mode>,
    toast: Option<Toast>,
    /// Failed background downloads in a row.
    download_failures: u32,
    /// Failed checks in a row, for the wait before the next one whatever
    /// the state file says.
    check_failures: u32,
    /// Cancels the download under way; each download has its own.
    cancel: Arc<AtomicBool>,
    /// Stands in for saving the drafts before a restart, in tests.
    save_drafts: Option<SaveDrafts>,
    timer: Option<Task<()>>,
    checking: Option<Task<()>>,
    downloading: Option<Task<()>>,
    restarting: Option<Task<()>>,
    _hub: Option<gpui::Subscription>,
}

struct GlobalUpdates(Entity<Updates>);

impl Global for GlobalUpdates {}

impl Updates {
    /// Makes the controller for this process the app global: cleans up
    /// after an update, says What's new, and schedules the automatic
    /// check.
    pub fn init(data_dir: &Path, cx: &mut App) -> Entity<Self> {
        let setup = Setup::for_process(data_dir);
        if let Some(state) = &setup.state {
            chasm_update::cleanup(state);
        }
        let updates = Self::install(setup, cx);
        updates.update(cx, |this, cx| this.schedule(Some(FIRST_CHECK), cx));
        cx.on_action(|_: &CheckForUpdates, cx| {
            if let Some(updates) = Self::try_global(cx) {
                updates.update(cx, |u, cx| u.check_for_updates(cx));
            }
        });
        cx.on_action(|_: &WhatsNew, cx| {
            if let Some(updates) = Self::try_global(cx) {
                updates.update(cx, |u, cx| u.whats_new(cx));
            }
        });
        updates
    }

    /// Makes a controller over `setup` the app global, without scheduling
    /// a check.
    pub fn install(setup: Setup, cx: &mut App) -> Entity<Self> {
        let updates = cx.new(|cx| {
            let mut this = Self::new(setup, cx);
            this.launched(cx);
            this
        });
        cx.set_global(GlobalUpdates(updates.clone()));
        updates
    }

    fn new(setup: Setup, cx: &mut Context<Self>) -> Self {
        let hub = SyncHub::try_global(cx).filter(|_| setup.installed);
        let newer_installed = (hub.as_ref())
            .and_then(|hub| hub.read(cx).state().newer_installed().map(str::to_owned));
        let sub = hub.map(|hub| {
            cx.observe(&hub, |this: &mut Self, hub, cx| {
                let newer = hub.read(cx).state().newer_installed().map(str::to_owned);
                if this.newer_installed != newer {
                    this.newer_installed = newer;
                    cx.notify();
                }
            })
        });
        let seen = (setup.state.as_ref())
            .and_then(|s| s.load().seen_version)
            .and_then(|v| Version::parse(&v).ok());
        Self {
            setup,
            phase: Phase::Idle,
            check: Check::Idle,
            offer: None,
            download: None,
            seen,
            held: None,
            newer_installed,
            updated_from: None,
            request: None,
            toast: None,
            download_failures: 0,
            check_failures: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            save_drafts: None,
            timer: None,
            checking: None,
            downloading: None,
            restarting: None,
            _hub: sub,
        }
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalUpdates>().map(|g| g.0.clone())
    }

    /// On launch: a release that first runs after an update says so; the
    /// first release to run says nothing.
    fn launched(&mut self, cx: &mut Context<Self>) {
        if !self.setup.release {
            return;
        }
        let Some(state) = &self.setup.state else {
            return;
        };
        let current = self.setup.current.clone();
        let last = state
            .load()
            .last_seen_version
            .and_then(|v| Version::parse(&v).ok());
        if last.as_ref().is_some_and(|last| *last >= current) {
            return;
        }
        let state = state.clone();
        let seen = current.to_string();
        cx.background_spawn(async move {
            let _ = state.modify(|s| s.last_seen_version = Some(seen));
        })
        .detach();
        if let Some(last) = last {
            self.updated_from = Some(last);
            self.toast = Some(Toast {
                text: format!("Updated to {current}"),
                whats_new: true,
            });
        }
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn check_state(&self) -> &Check {
        &self.check
    }

    pub fn offer(&self) -> Option<&Offer> {
        self.offer.as_ref()
    }

    pub fn current(&self) -> &Version {
        &self.setup.current
    }

    pub fn build_id(&self) -> &str {
        &self.setup.build_id
    }

    pub fn target(&self) -> &Result<Target, NotUpdatable> {
        &self.setup.target
    }

    pub fn held(&self) -> Option<usize> {
        self.held
    }

    pub fn newer_installed(&self) -> Option<&str> {
        self.newer_installed.as_deref()
    }

    pub fn restarting(&self) -> bool {
        self.phase == Phase::Restarting
    }

    /// Whether the offer was put off with Later.
    pub fn seen(&self) -> bool {
        (self.offer.as_ref()).is_some_and(|o| self.seen.as_ref() == Some(o.version()))
    }

    /// The sheet the shell is to open, once.
    pub fn take_request(&mut self) -> Option<Mode> {
        self.request.take()
    }

    /// The toast the shell is to show, once.
    pub fn take_toast(&mut self) -> Option<Toast> {
        self.toast.take()
    }

    /// Whether this is a build from a checkout, which never updates
    /// itself.
    pub fn source_build(&self) -> bool {
        matches!(self.setup.target, Err(NotUpdatable::SourceBuild { .. }))
    }

    /// The release page of the offer, for Show release.
    pub fn release_page(&self) -> Option<String> {
        let updater = self.setup.updater.as_ref()?;
        Some(
            updater
                .feed
                .release_page(&self.offer.as_ref()?.manifest.tag()),
        )
    }

    /// Where the full changelog is.
    pub fn changelog_page(&self) -> String {
        match &self.setup.updater {
            Some(updater) => updater.feed.base().to_owned(),
            None => chasm_update::feed::DEFAULT_FEED.to_owned(),
        }
    }

    /// The status bar's item, if there is anything to say.
    pub fn item(&self) -> Option<Item> {
        let version = self.offer.as_ref().map(|o| o.version().to_string());
        let item = |label: String, tone, glyph, tip: Option<String>, opens| Item {
            label: label.into(),
            tone,
            glyph,
            tip: tip.map(Into::into),
            opens,
        };
        if self.phase == Phase::Restarting {
            return Some(item(
                "Restarting…".into(),
                Tone::Accent,
                Glyph::Spinner,
                None,
                false,
            ));
        }
        if let Some(id) = &self.newer_installed {
            return Some(item(
                "New version ready · Restart".into(),
                Tone::Accent,
                Glyph::Update,
                Some(format!("Chasm {id} is installed. Click to restart into it")),
                true,
            ));
        }
        // Its sheet says all there is.
        if self.source_build() {
            return None;
        }
        let Some(version) = version else {
            return matches!(self.check, Check::Running { manual: true }).then(|| {
                item(
                    "Checking for updates…".into(),
                    Tone::Quiet,
                    Glyph::Spinner,
                    None,
                    false,
                )
            });
        };
        let ready_tone = if self.seen() {
            Tone::Seen
        } else {
            Tone::Accent
        };
        Some(match &self.phase {
            Phase::Idle => return None,
            Phase::Downloading(p) => {
                let share = share(*p);
                item(
                    format!("Downloading {version} · {}%", (share * 100.).floor()),
                    Tone::Quiet,
                    Glyph::Bar(share),
                    Some(format!("Downloading Chasm {version} in the background")),
                    true,
                )
            }
            Phase::Ready => item(
                format!("Update {version}"),
                ready_tone,
                Glyph::Update,
                Some(format!("Chasm {version} is ready. Click for what's new")),
                true,
            ),
            Phase::Available => item(
                format!("Update {version}"),
                ready_tone,
                Glyph::Update,
                Some(format!(
                    "Chasm {version} is available. Click for what's new"
                )),
                true,
            ),
            Phase::DownloadFailed(_) => item(
                format!("Update {version} · download failed"),
                Tone::Wait,
                Glyph::Update,
                Some("The download failed; Chasm tries again on its own".into()),
                true,
            ),
            Phase::VerifyFailed(_) => item(
                format!("Update {version} · not verified"),
                Tone::Fail,
                Glyph::Update,
                Some("The download didn't pass verification and wasn't installed".into()),
                true,
            ),
            Phase::RestartFailed { swapped: true, .. } => item(
                format!("Update {version} · reopen Chasm"),
                Tone::Accent,
                Glyph::Update,
                Some(format!(
                    "Chasm {version} is installed. Quit Chasm and open it again"
                )),
                true,
            ),
            Phase::RestartFailed { swapped: false, .. } => item(
                format!("Update {version} · not installed"),
                Tone::Fail,
                Glyph::Update,
                Some("Installing the update failed. Click for why".into()),
                true,
            ),
            Phase::Restarting => unreachable!("returned above"),
        })
    }

    /// Opens the update sheet, as clicking the item does.
    pub fn open(&mut self, cx: &mut Context<Self>) {
        self.request = Some(Mode::Update);
        cx.notify();
    }

    /// Check for Updates…: the sheet if an offer is known, else a check
    /// whose outcome is told; one under way is joined.
    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.offer.is_some() || self.newer_installed.is_some() {
            self.open(cx);
            return;
        }
        // The sheet says how to update a source build, and the latest
        // release once the check finds it.
        if self.source_build() {
            self.open(cx);
        }
        match self.check {
            Check::Running { ref mut manual } => *manual = true,
            _ => self.start_check(true, cx),
        }
        cx.notify();
    }

    /// What's New: the notes since the build this one replaced, or of
    /// every release.
    pub fn whats_new(&mut self, cx: &mut Context<Self>) {
        self.request = Some(Mode::WhatsNew {
            from: self.updated_from.clone(),
        });
        cx.notify();
    }

    /// Later: closes the sheet; an offer ready to install is put off, so
    /// the item stops asking.
    pub fn later(&mut self, cx: &mut Context<Self>) {
        if self.held.take().is_some() {
            cx.notify();
            return;
        }
        if matches!(self.check, Check::Failed { .. }) {
            self.check = Check::Idle;
        }
        if matches!(self.phase, Phase::Ready | Phase::Available)
            && let Some(version) = self.offer.as_ref().map(|o| o.version().clone())
        {
            if let Some(state) = self.setup.state.clone() {
                let seen = version.to_string();
                cx.background_spawn(async move {
                    let _ = state.modify(|s| s.seen_version = Some(seen));
                })
                .detach();
            }
            self.seen = Some(version);
        }
        cx.notify();
    }

    /// Retry in the sheet: the check or the download again.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        match (&self.check, &self.phase) {
            (Check::Failed { .. }, _) => self.start_check(true, cx),
            (_, Phase::DownloadFailed(_) | Phase::VerifyFailed(_)) => {
                self.download_failures = 0;
                self.start_download(cx);
            }
            (_, Phase::RestartFailed { swapped: false, .. }) => {
                self.phase = Phase::Ready;
                self.restart(false, cx);
            }
            _ => {}
        }
        cx.notify();
    }

    /// Whether this build checks and downloads on its own now: a release
    /// whose updates are on and that can verify what it finds.
    fn automatic(&self) -> bool {
        self.setup.release
            && (self.setup.updater.as_ref()).is_some_and(|u| u.trust.public_key.is_some())
            && (self.setup.checks_on)()
    }

    /// Schedules the next automatic check: after `at_least`, and not
    /// before the state says it is due. A build without a release key
    /// never checks on its own: no check could succeed.
    fn schedule(&mut self, at_least: Option<Duration>, cx: &mut Context<Self>) {
        let keyed = (self.setup.updater.as_ref()).is_some_and(|u| u.trust.public_key.is_some());
        if !self.setup.release || !keyed {
            return;
        }
        let due_in = (self.setup.state.as_ref())
            .and_then(|s| s.load().next_check_ms)
            .map_or(Duration::ZERO, |next| {
                Duration::from_millis(
                    u64::try_from(next.saturating_sub(chasm_update::now_ms())).unwrap_or(0),
                )
            })
            // A clock that jumped forward leaves a far-off schedule.
            .min(CHECK_INTERVAL);
        let wait = at_least.map_or(due_in, |least| least.max(due_in));
        // A release the last check found, and maybe downloaded, is offered
        // without waiting for the next one to be due.
        let wait = match (at_least, self.cached_offer()) {
            (Some(least), true) => least,
            _ => wait,
        };
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.timer = None;
                if this.automatic() && this.check == Check::Idle {
                    this.start_check(false, cx);
                } else {
                    this.schedule(Some(CHECK_INTERVAL), cx);
                }
            });
        }));
    }

    /// Whether the manifest the last check kept offers a newer release.
    fn cached_offer(&self) -> bool {
        let (Some(state), Some(updater)) = (&self.setup.state, &self.setup.updater) else {
            return false;
        };
        (state.load().manifest)
            .and_then(|m| chasm_update::Manifest::parse(m.as_bytes()).ok())
            .is_some_and(|m| updater.current.is_replaced_by(&m.version, m.build_seq))
    }

    fn start_check(&mut self, manual: bool, cx: &mut Context<Self>) {
        let Some(updater) = self.setup.updater.clone() else {
            if manual {
                self.check = Check::Failed {
                    message: "this build names no version to compare releases with".into(),
                    network: false,
                };
                if !self.source_build() {
                    self.request = Some(Mode::Update);
                }
            }
            return;
        };
        self.check = Check::Running { manual };
        if manual {
            // Dropping the timer cancels it; `checked` schedules afresh
            // from the rewritten state.
            self.timer = None;
        }
        let found = cx.background_spawn(async move { updater.check(&AtomicBool::new(false)) });
        self.checking = Some(cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                this.checking = None;
                this.checked(found, cx);
            });
        }));
    }

    /// A check's outcome.
    pub fn checked(&mut self, found: chasm_update::Result<Option<Offer>>, cx: &mut Context<Self>) {
        let manual = matches!(self.check, Check::Running { manual: true });
        self.check = Check::Idle;
        // However the state file fares, the next check waits: the
        // interval after a success, a growing backoff after failures.
        let next = match &found {
            Ok(_) => {
                self.check_failures = 0;
                CHECK_INTERVAL
            }
            Err(_) => {
                let wait = FIRST_BACKOFF
                    .saturating_mul(1 << self.check_failures.min(16))
                    .min(CHECK_INTERVAL);
                self.check_failures = self.check_failures.saturating_add(1);
                wait
            }
        };
        match found {
            Ok(Some(offer)) => {
                self.offered(offer, cx);
                if manual && !self.source_build() {
                    self.request = Some(Mode::Update);
                }
            }
            Ok(None) => {
                if manual && !self.source_build() && self.offer.is_none() {
                    self.toast = Some(Toast {
                        text: format!("Chasm {} is the latest version", self.setup.current),
                        whats_new: false,
                    });
                }
            }
            Err(Error::Cancelled) => {}
            Err(e) => {
                if manual && !self.source_build() {
                    self.check = Check::Failed {
                        network: matches!(e, Error::Network(_)),
                        message: e.to_string(),
                    };
                    self.request = Some(Mode::Update);
                }
            }
        }
        if self.timer.is_none() {
            self.schedule(Some(next), cx);
        }
        cx.notify();
    }

    /// Whether Restart to update is under way or has put the new build in
    /// place: nothing else changes the offer then.
    fn restart_owns(&self) -> bool {
        matches!(
            self.phase,
            Phase::Restarting | Phase::RestartFailed { swapped: true, .. }
        )
    }

    /// A release newer than this build was found: downloaded, where this
    /// installation updates itself.
    fn offered(&mut self, offer: Offer, cx: &mut Context<Self>) {
        if self.restart_owns() {
            return;
        }
        // The same release: its version and its archive. A release rebuilt
        // under the same version is another download.
        let same = self.offer.as_ref().is_some_and(|o| {
            o.version() == offer.version() && o.asset.sha256 == offer.asset.sha256
        });
        self.offer = Some(offer);
        if same && self.phase != Phase::Idle {
            return;
        }
        self.download = None;
        self.download_failures = 0;
        if self.setup.target.is_ok() {
            self.start_download(cx);
        } else {
            self.phase = Phase::Available;
        }
    }

    fn start_download(&mut self, cx: &mut Context<Self>) {
        let Some(offer) = self.offer.clone() else {
            return;
        };
        // A download this one supersedes stops, and with it its hold on
        // the update lock.
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.phase = Phase::Downloading(Progress {
            done: 0,
            total: offer.asset.size,
        });
        let Some(updater) = self.setup.updater.clone() else {
            return;
        };
        let (tx, rx) = async_channel::unbounded::<Progress>();
        let cancel = self.cancel.clone();
        let downloaded = cx.background_spawn(async move {
            let mut last = None;
            updater.download(
                &offer,
                &mut |p| {
                    // Only a whole percent more is worth drawing.
                    let pct = p.done.saturating_mul(100) / p.total.max(1);
                    if last != Some(pct) {
                        last = Some(pct);
                        let _ = tx.try_send(p);
                    }
                },
                &cancel,
            )
        });
        self.downloading = Some(cx.spawn(async move |this, cx| {
            let progress = async {
                while let Ok(p) = rx.recv().await {
                    let _ = this.update(cx, |this, cx| this.progressed(p, cx));
                }
            };
            let (downloaded, ()) = futures_lite::future::zip(downloaded, progress).await;
            let _ = this.update(cx, |this, cx| {
                this.downloading = None;
                this.downloaded(downloaded, cx);
            });
        }));
        cx.notify();
    }

    pub fn progressed(&mut self, progress: Progress, cx: &mut Context<Self>) {
        if let Phase::Downloading(p) = &mut self.phase
            && *p != progress
        {
            *p = progress;
            cx.notify();
        }
    }

    /// A download's outcome. A failure to fetch it is tried again later;
    /// one that didn't verify waits for Download again.
    pub fn downloaded(&mut self, result: chasm_update::Result<Download>, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Downloading(_)) {
            return;
        }
        match result {
            Ok(download) => {
                self.download = Some(download);
                self.download_failures = 0;
                self.phase = Phase::Ready;
            }
            Err(Error::Cancelled) => self.phase = Phase::Idle,
            Err(Error::Verification(e)) => self.phase = Phase::VerifyFailed(e),
            Err(e) => {
                self.phase = Phase::DownloadFailed(e.to_string());
                // Only a build that checks on its own retries on its own;
                // Retry in the sheet is there either way.
                if !self.automatic() {
                    self.downloading = None;
                    cx.notify();
                    return;
                }
                let wait = DOWNLOAD_RETRY
                    .saturating_mul(1 << self.download_failures.min(16))
                    .min(CHECK_INTERVAL);
                self.download_failures = self.download_failures.saturating_add(1);
                self.downloading = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |this, cx| {
                        if matches!(this.phase, Phase::DownloadFailed(_)) && this.automatic() {
                            this.start_download(cx);
                        }
                    });
                }));
            }
        }
        cx.notify();
    }

    /// Whether Restart to update can be pressed now.
    pub fn can_restart(&self) -> bool {
        match &self.phase {
            Phase::Restarting => false,
            _ if self.newer_installed.is_some() => true,
            Phase::Ready => self.download.is_some(),
            _ => false,
        }
    }

    /// Restart to update: saves the drafts, then lets chasmd go, installs,
    /// hands chasmd over and starts the new app. Drafts that won't save
    /// hold it, unless `discard`, which only Discard and restart passes.
    pub fn restart(&mut self, discard: bool, cx: &mut Context<Self>) {
        if !self.can_restart() {
            return;
        }
        let download = match &self.newer_installed {
            Some(_) => None,
            None => self.download.clone(),
        };
        let before = self.phase.clone();
        self.phase = Phase::Restarting;
        self.held = None;
        cx.notify();
        let saved = match (discard, &self.save_drafts, Actions::try_global(cx)) {
            (true, _, _) => Task::ready(0),
            (false, Some(save), _) => save(cx),
            (false, None, Some(actions)) => actions.update(cx, |a, cx| a.save_drafts(cx)),
            (false, None, None) => Task::ready(0),
        };
        let perform = self.setup.perform.clone();
        let target = self.setup.target.clone().ok();
        self.restarting = Some(cx.spawn(async move |this, cx| {
            let unsaved = saved.await;
            if unsaved > 0 {
                let _ = this.update(cx, |this, cx| {
                    this.phase = before;
                    this.held = Some(unsaved);
                    this.restarting = None;
                    cx.notify();
                });
                return;
            }
            // The new app opens its window where this one is.
            cx.update(crate::window_state::flush);
            cx.update(crate::last_place::flush);
            // What chasmd doesn't hold comes back in the new app.
            let kept = cx.update(|cx| {
                let typed = crate::relaunch::typed(cx);
                crate::kept::save(typed, !discard, cx)
            });
            if let Err(err) = kept {
                eprintln!("chasm-app: keep what is typed: {err}");
            }
            // chasmd sees the app gone, so the new one can take its place.
            let hub = cx.update(|cx| SyncHub::try_global(cx));
            if let Some(hub) = &hub {
                hub.update(cx, |hub, _| hub.pause());
            }
            let done = cx
                .background_spawn(async move { perform(download.as_ref(), target.as_ref()) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.restarting = None;
                match done {
                    Ok(()) => crate::dev_control::quit(cx),
                    Err(failure) => {
                        crate::kept::unsave(cx);
                        if let Some(hub) = &hub {
                            hub.update(cx, |hub, _| hub.resume());
                        }
                        this.phase = if failure.unverified {
                            // The bad download is gone: Download again
                            // fetches it afresh.
                            this.download = None;
                            Phase::VerifyFailed(failure.message)
                        } else {
                            Phase::RestartFailed {
                                swapped: failure.swapped,
                                message: failure.message,
                            }
                        };
                        cx.notify();
                    }
                }
            });
        }));
    }
}

/// How much of a download is done, 0 to 1.
pub fn share(p: Progress) -> f32 {
    if p.total == 0 {
        return 0.;
    }
    (p.done as f64 / p.total as f64).clamp(0., 1.) as f32
}

/// A release date `YYYY-MM-DD` as "25 January 2027".
pub fn long_date(date: &str) -> String {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let mut parts = date.splitn(3, '-');
    let (Some(y), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) else {
        return date.to_owned();
    };
    match (m.parse::<usize>(), d.parse::<u32>()) {
        (Ok(m @ 1..=12), Ok(d)) => format!("{d} {} {y}", MONTHS[m - 1]),
        _ => date.to_owned(),
    }
}

/// Stands in for what the network and the installer would do, for dev
/// control to drive the UI through each state.
pub mod fake {
    use std::collections::BTreeMap;

    use chasm_update::{Asset, Build, Manifest};

    use super::*;

    /// An offer of `version`, its archive `size` bytes, with `changelog`
    /// as its notes.
    pub fn offer(current: &Version, version: Version, size: u64, changelog: String) -> Offer {
        let asset = Asset {
            name: chasm_update::manifest::archive_name(
                &version,
                chasm_update::manifest::platform().unwrap_or("macos-aarch64"),
            ),
            sha256: "0".repeat(64),
            size,
        };
        let manifest = Manifest {
            schema: chasm_update::manifest::SCHEMA,
            date: "2027-01-25".into(),
            build_seq: u64::MAX,
            protocol: chasm_protocol::PROTOCOL,
            assets: BTreeMap::from([("fake".to_owned(), asset.clone())]),
            changelog: Asset {
                name: "CHANGELOG.md".into(),
                sha256: "0".repeat(64),
                size: changelog.len() as u64,
            },
            version,
        };
        Offer {
            manifest,
            asset,
            changelog,
            current: Build {
                version: current.clone(),
                build_seq: 0,
            },
        }
    }

    impl Updates {
        /// Offers `offer` as a found release, its download not started.
        pub fn fake_offer(&mut self, offer: Offer, cx: &mut Context<Self>) {
            self.offer = Some(offer);
            self.download = None;
            self.check = Check::Idle;
            self.phase = if self.setup.target.is_ok() {
                Phase::Downloading(Progress {
                    done: 0,
                    total: self.offer.as_ref().map_or(0, |o| o.asset.size),
                })
            } else {
                Phase::Available
            };
            cx.notify();
        }

        /// The offer's download as done, its archive at `archive`.
        pub fn fake_ready(&mut self, archive: std::path::PathBuf, cx: &mut Context<Self>) {
            if let Some(offer) = self.offer.clone() {
                self.phase = Phase::Downloading(Progress { done: 0, total: 0 });
                self.downloaded(Ok(Download { offer, archive }), cx);
            }
        }

        /// The phase as given, for a picture of it.
        pub fn fake_phase(&mut self, phase: Phase, cx: &mut Context<Self>) {
            self.phase = phase;
            cx.notify();
        }

        pub fn fake_check(&mut self, check: Check, cx: &mut Context<Self>) {
            self.check = check;
            cx.notify();
        }

        pub fn fake_held(&mut self, held: Option<usize>, cx: &mut Context<Self>) {
            self.held = held;
            cx.notify();
        }

        pub fn fake_newer_installed(&mut self, id: Option<String>, cx: &mut Context<Self>) {
            self.newer_installed = id;
            cx.notify();
        }

        pub fn fake_target(
            &mut self,
            target: Result<Target, NotUpdatable>,
            cx: &mut Context<Self>,
        ) {
            self.setup.target = target;
            cx.notify();
        }

        /// As if this build first ran after an update from `from`.
        pub fn fake_updated_from(&mut self, from: Version, cx: &mut Context<Self>) {
            self.toast = Some(Toast {
                text: format!("Updated to {}", self.setup.current),
                whats_new: true,
            });
            self.updated_from = Some(from);
            cx.notify();
        }

        /// Replaces how Restart to update installs.
        pub fn fake_perform(&mut self, perform: Perform) {
            self.setup.perform = perform;
        }

        /// Replaces how Restart to update saves the drafts: `save` returns
        /// how many didn't save.
        #[cfg(test)]
        pub fn fake_save_drafts(&mut self, save: impl Fn(&mut App) -> Task<usize> + 'static) {
            self.save_drafts = Some(Rc::new(save));
        }

        /// The state, as dev control reports it.
        pub fn describe(&self) -> String {
            let phase = match &self.phase {
                Phase::Idle => "idle".to_owned(),
                Phase::Downloading(p) => format!("downloading:{}:{}", p.done, p.total),
                Phase::Ready => "ready".into(),
                Phase::Available => "available".into(),
                Phase::DownloadFailed(_) => "download-failed".into(),
                Phase::VerifyFailed(_) => "verify-failed".into(),
                Phase::Restarting => "restarting".into(),
                Phase::RestartFailed { swapped, .. } => format!("restart-failed:{swapped}"),
            };
            let check = match &self.check {
                Check::Idle => "idle",
                Check::Running { manual: false } => "auto",
                Check::Running { manual: true } => "manual",
                Check::Failed { .. } => "failed",
            };
            let item = self.item().map_or_else(
                || "none".to_owned(),
                |i| format!("{:?}:{}", i.tone, i.label.replace(' ', "_")),
            );
            format!(
                "phase={phase} check={check} offer={} seen={} held={} newer={} current={} \
                 updated_from={} item={item}",
                self.offer
                    .as_ref()
                    .map_or_else(|| "none".to_owned(), |o| o.version().to_string()),
                self.seen(),
                self.held.unwrap_or(0),
                self.newer_installed.as_deref().unwrap_or("none"),
                self.setup.current,
                self.updated_from
                    .as_ref()
                    .map_or_else(|| "none".to_owned(), ToString::to_string),
            )
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
