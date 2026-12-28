//! Starting the app again from where it is installed, so an app that a
//! newer Chasm replaced on disk runs the new build.
//!
//! [`Relaunch`] does it on its own when chasmd refuses this app as older
//! than itself, which leaves a window nothing works in. It waits for the
//! installed app to be another build than this one, keeps what is typed
//! ([`crate::kept`]), starts the new app and quits once that one runs. It
//! tries once for each build of chasmd, which [`FILE`] remembers across
//! processes, so an app refused again after its restart says so and waits
//! for the user. What can't be kept holds the automatic restart; the user
//! can still restart then.
//!
//! An app chasmd still serves is never restarted without being asked: see
//! [`crate::updates`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, Global, Task, WeakEntity};
use serde::{Deserialize, Serialize};

use crate::actions::Actions;
use crate::hosts::HostRegistry;
use crate::kept::Unsaved;
use crate::sync::SyncHub;
use crate::sync::state::NewerDaemon;
use crate::{app_window, dev_control};

/// The build last restarted for, and how the next process is to open; in
/// the channel's data directory.
pub const FILE: &str = "relaunch.json";

/// How often a condition the restart waits for is looked at.
const POLL: Duration = Duration::from_millis(500);

/// How long the installed app may stay this build, or fail to say which it
/// is, before the restart gives up.
const INSTALL_WAIT: Duration = Duration::from_secs(15);

/// How long to wait for the installed app to be the very build of the
/// chasmd that refused this one, before taking any other build.
const SAME_BUILD_WAIT: Duration = Duration::from_secs(5);

/// How long files being attached may take before they are left behind.
const IMPORT_WAIT: Duration = Duration::from_secs(10);

/// How long the new app may take to be the channel's app.
const START_WAIT: Duration = Duration::from_secs(20);

/// How old a [`Launch`] may be for the process that reads it to be the one
/// it was written for.
const LAUNCH_AGE_MS: i64 = 60_000;

/// How the process started in this one's place opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    /// This app was the frontmost one, so the new one is to be.
    pub front: bool,
    /// A window was open.
    pub window: bool,
    at_ms: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    /// The chasmd build ([`NewerDaemon::key`]) last restarted for.
    attempted: Option<String>,
    launch: Option<Launch>,
}

impl Record {
    fn read(dir: &Path) -> Self {
        (std::fs::read(dir.join(FILE)).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn write(&self, dir: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        chasm_run::session_dir::write_atomic(dir, FILE, &bytes)
            .with_context(|| format!("write {}", dir.join(FILE).display()))
    }
}

/// How this process is to open, if another started it in its place just
/// now. Asked once.
pub fn take_launch(data_dir: &Path) -> Option<Launch> {
    let mut record = Record::read(data_dir);
    let launch = record.launch.take()?;
    if let Err(err) = record.write(data_dir) {
        eprintln!("chasm-app: {err:#}");
    }
    let age = chasm_update::now_ms() - launch.at_ms;
    (0..=LAUNCH_AGE_MS).contains(&age).then_some(launch)
}

/// Where a restart for a newer chasmd stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// None is needed.
    Idle,
    /// Under way.
    Updating,
    /// Waits until something that can't be kept is done with: the words
    /// after "restarts once".
    Held(&'static str),
    /// It takes the user: why.
    Failed(String),
}

/// What the restart works with. Tests give their own.
pub struct Setup {
    pub data_dir: PathBuf,
    /// This process's build.
    pub build_id: String,
    /// Whether the app can start itself again on this platform.
    pub supported: bool,
    /// The build of the app installed where this one runs from.
    pub installed: Arc<dyn Fn() -> Result<String> + Send + Sync>,
    /// Starts the installed app, in front if `true`, and returns once it
    /// is the channel's app.
    pub start: Arc<dyn Fn(bool) -> Result<()> + Send + Sync>,
    pub quit: Rc<dyn Fn(&mut App)>,
    /// Whether this app is the frontmost one.
    pub front: Rc<dyn Fn(&App) -> bool>,
}

impl Setup {
    pub fn for_process(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
            build_id: chasm_build::BUILD_ID.to_owned(),
            supported: !cfg!(windows),
            installed: Arc::new(installed),
            start: Arc::new(spawn),
            quit: Rc::new(dev_control::quit),
            front: Rc::new(is_front),
        }
    }
}

pub struct Relaunch {
    setup: Setup,
    phase: Phase,
    /// What is typed couldn't be written, and the user was told: the next
    /// restart goes without it.
    unkept: bool,
    task: Option<Task<()>>,
    _hub: gpui::Subscription,
}

struct GlobalRelaunch(Entity<Relaunch>);

impl Global for GlobalRelaunch {}

/// Why a restart didn't happen.
enum Stop {
    /// chasmd took the app back meanwhile.
    Reconnected,
    Failed(String),
}

impl Relaunch {
    /// Makes the controller the app global: after [`HostRegistry::init`].
    pub fn init(setup: Setup, cx: &mut App) -> Entity<Self> {
        let hub = SyncHub::global(cx);
        let this = cx.new(|cx| Self {
            setup,
            phase: Phase::Idle,
            unkept: false,
            task: None,
            _hub: cx.observe(&hub, |this: &mut Self, _, cx| this.hub_changed(cx)),
        });
        cx.set_global(GlobalRelaunch(this.clone()));
        this
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalRelaunch>().map(|g| g.0.clone())
    }

    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Whether the app can start itself again.
    pub fn supported(&self) -> bool {
        self.setup.supported
    }

    fn hub_changed(&mut self, cx: &mut Context<Self>) {
        let hub = SyncHub::global(cx);
        let state = hub.read(cx).state();
        if state.connected() && self.phase != Phase::Idle {
            // The task under way sees it, and stops.
            self.phase = Phase::Idle;
            self.unkept = false;
            cx.notify();
        } else if self.phase == Phase::Idle && self.task.is_none() && state.superseded() {
            self.begin(false, cx);
        }
    }

    /// Restarts now, as the user asks: also for a build already tried, and
    /// without what holds the automatic restart.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        let superseded = SyncHub::global(cx).read(cx).state().superseded();
        if superseded && self.setup.supported && self.phase != Phase::Updating {
            self.begin(true, cx);
        }
    }

    fn begin(&mut self, asked: bool, cx: &mut Context<Self>) {
        let Some(newer) = SyncHub::global(cx).read(cx).state().newer_daemon() else {
            return;
        };
        if !self.setup.supported {
            return self.failed(
                "This window is from before the update, and nothing works in it. \
                 Quit Chasm and open it again.",
                cx,
            );
        }
        let record = Record::read(&self.setup.data_dir);
        if !asked && record.attempted.as_deref() == Some(newer.key.as_str()) {
            return self.failed(
                "Chasm restarted, but the installed app is still older than its background \
                 service, chasmd. Install Chasm again, then restart it.",
                cx,
            );
        }
        self.phase = Phase::Updating;
        cx.notify();
        self.task = Some(cx.spawn(async move |this, cx| {
            let stop = match Self::run(&this, newer, asked, cx).await {
                Ok(()) => return,
                Err(stop) => stop,
            };
            let _ = this.update(cx, |this, cx| {
                this.task = None;
                match stop {
                    Stop::Failed(why) => this.failed(why, cx),
                    Stop::Reconnected => {
                        this.phase = Phase::Idle;
                        cx.notify();
                        // It may have been refused once more since.
                        this.hub_changed(cx);
                    }
                }
            });
        }));
    }

    fn failed(&mut self, why: impl Into<String>, cx: &mut Context<Self>) {
        self.phase = Phase::Failed(why.into());
        cx.notify();
    }

    /// The restart, up to this process's quit.
    async fn run(
        this: &WeakEntity<Self>,
        newer: NewerDaemon,
        asked: bool,
        cx: &mut AsyncApp,
    ) -> Result<(), Stop> {
        let gone = |_| Stop::Reconnected;
        Self::wait_for_install(this, &newer, cx).await?;
        // Only what is still being read or written may delay a restart the
        // user asked for.
        let mut waited = Duration::ZERO;
        loop {
            let timed_out = waited >= IMPORT_WAIT;
            let (blocker, waiting) = cx.update(|cx| {
                // Remote hosts still take saves; their drafts aren't kept
                // on disk.
                let remote = HostRegistry::save_remote_drafts(cx);
                let blocker = blocker(cx).or_else(|| {
                    (remote && timed_out).then_some("your drafts on other servers are saved")
                });
                let local_importing =
                    Actions::try_global(cx).is_some_and(|a| a.read(cx).any_importing());
                (blocker.filter(|_| !asked), remote || local_importing)
            });
            if blocker.is_none() && (!waiting || timed_out) {
                break;
            }
            this.update(cx, |this, cx| {
                let phase = blocker.map_or(Phase::Updating, Phase::Held);
                if this.phase != Phase::Idle && this.phase != phase {
                    this.phase = phase;
                    cx.notify();
                }
            })
            .map_err(gone)?;
            cx.background_executor().timer(POLL).await;
            waited = waited.saturating_add(POLL);
            Self::still_refused(cx)?;
        }
        let (start, front) = this
            .update(cx, |this, cx| {
                this.phase = Phase::Updating;
                cx.notify();
                this.leave(&newer, cx)
            })
            .map_err(gone)??;
        let started = cx.background_spawn(async move { start(front) }).await;
        this.update(cx, |this, cx| match started {
            Ok(()) => {
                (this.setup.quit.clone())(cx);
                Ok(())
            }
            Err(err) => {
                // This process still holds it all.
                crate::kept::unsave(cx);
                Err(Stop::Failed(format!(
                    "The new version didn't start: {err:#}. Try again, or quit Chasm and \
                     open it."
                )))
            }
        })
        .map_err(gone)?
    }

    /// Waits until the app installed where this one runs from is another
    /// build, as an install may still be replacing it.
    async fn wait_for_install(
        this: &WeakEntity<Self>,
        newer: &NewerDaemon,
        cx: &mut AsyncApp,
    ) -> Result<(), Stop> {
        let (installed, ours) = this
            .read_with(cx, |this, _| {
                (this.setup.installed.clone(), this.setup.build_id.clone())
            })
            .map_err(|_| Stop::Reconnected)?;
        let mut waited = Duration::ZERO;
        loop {
            let ask = installed.clone();
            let found = cx.background_spawn(async move { ask() }).await;
            let why = match found {
                Ok(id) if id == ours => "The app on disk is still this older version. Finish \
                                         installing Chasm, then restart it."
                    .to_owned(),
                Ok(id) => {
                    let same = newer.build_id.as_ref().is_none_or(|theirs| *theirs == id);
                    if same || waited >= SAME_BUILD_WAIT {
                        return Ok(());
                    }
                    String::new()
                }
                Err(err) => format!("The installed app can't be started: {err:#}."),
            };
            if waited >= INSTALL_WAIT {
                return Err(Stop::Failed(why));
            }
            cx.background_executor().timer(POLL).await;
            waited += POLL;
            Self::still_refused(cx)?;
        }
    }

    fn still_refused(cx: &mut AsyncApp) -> Result<(), Stop> {
        let refused = cx.update(|cx| SyncHub::global(cx).read(cx).state().superseded());
        refused.then_some(()).ok_or(Stop::Reconnected)
    }

    /// Writes down all the next process needs. Returns how to start it,
    /// and whether in front.
    #[allow(clippy::type_complexity)]
    fn leave(
        &mut self,
        newer: &NewerDaemon,
        cx: &mut Context<Self>,
    ) -> Result<(Arc<dyn Fn(bool) -> Result<()> + Send + Sync>, bool), Stop> {
        // The new app opens its window where this one is.
        crate::window_state::flush(cx);
        crate::last_place::flush(cx);
        if let Err(err) = crate::kept::save(typed(cx), true, cx)
            && !std::mem::replace(&mut self.unkept, true)
        {
            return Err(Stop::Failed(format!(
                "What you typed couldn't be kept for the restart ({err}). Copy what you \
                 need, then restart."
            )));
        }
        let front = (self.setup.front.clone())(cx);
        let record = Record {
            attempted: Some(newer.key.clone()),
            launch: Some(Launch {
                front,
                window: app_window::current(cx).is_some(),
                at_ms: chasm_update::now_ms(),
            }),
        };
        // Without the record nothing would stop a restart from repeating.
        if let Err(err) = record.write(&self.setup.data_dir) {
            crate::kept::unsave(cx);
            return Err(Stop::Failed(format!("{err:#}.")));
        }
        Ok((self.setup.start.clone(), front))
    }
}

/// Runs dev control's `relaunch ARGS`, answering with the phase after it:
/// `state`, or `fake updating|held|failed|idle` to show one for a picture.
pub fn control(args: &[&str], cx: &mut App) -> Result<String> {
    let relaunch = Relaunch::try_global(cx).context("the app has no relaunch controller")?;
    let phase = match args {
        ["state"] => None,
        ["fake", "idle"] => Some(Phase::Idle),
        ["fake", "updating"] => Some(Phase::Updating),
        ["fake", "held"] => Some(Phase::Held("the name you are typing is entered")),
        ["fake", "failed"] => Some(Phase::Failed(
            "The new version didn't start: it didn't come up. Try again, or quit Chasm and \
             open it."
                .into(),
        )),
        _ => bail!("usage: relaunch state | fake updating|held|failed|idle"),
    };
    relaunch.update(cx, |this, cx| {
        if let Some(phase) = phase {
            this.phase = phase;
            cx.notify();
        }
        Ok(match &this.phase {
            Phase::Idle => "idle".into(),
            Phase::Updating => "updating".into(),
            Phase::Held(why) => format!("held: {why}"),
            Phase::Failed(why) => format!("failed: {why}"),
        })
    })
}

/// What the window's views hold typed.
pub fn typed(cx: &App) -> Unsaved {
    (app_window::current(cx).and_then(|w| w.read(cx).ok()))
        .map(|root| root.shell().read(cx).typed(cx))
        .unwrap_or_default()
}

fn blocker(cx: &App) -> Option<&'static str> {
    let root = app_window::current(cx)?.read(cx).ok()?;
    root.shells().find_map(|shell| {
        let shell = shell.read(cx);
        shell.restart_blocker(cx).or_else(|| {
            shell
                .typed_on_remote(cx)
                .then_some("what you are writing on another server is sent or removed")
        })
    })
}

#[cfg(target_os = "macos")]
fn is_front(_: &App) -> bool {
    crate::macos::is_frontmost()
}

/// A window of it has the keyboard.
#[cfg(not(target_os = "macos"))]
fn is_front(cx: &App) -> bool {
    cx.active_window().is_some()
}

/// The build of the app installed at this one's path, as it says itself.
fn installed() -> Result<String> {
    let exe = chasm_core::executable().context("find this app's executable")?;
    let mut command = Command::new(&exe);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child =
        chasm_core::spawn::spawn(&mut command).with_context(|| format!("run {}", exe.display()))?;
    // Its one line fits the pipe, so it never waits to be read.
    let deadline = Instant::now() + INSTALL_WAIT;
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{} doesn't answer", exe.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    match text.split_whitespace().last() {
        Some(id) if out.status.success() => Ok(id.to_owned()),
        _ => bail!("{} --version failed: {}", exe.display(), out.status),
    }
}

/// Whether the app at this one's path is no longer the file this process
/// runs, as after a package manager's update.
#[cfg(target_os = "linux")]
pub fn replaced() -> bool {
    chasm_core::executable()
        .is_ok_and(|installed| other_file(Path::new("/proc/self/exe"), &installed))
}

/// Whether both files are there and aren't the same one.
#[cfg(target_os = "linux")]
fn other_file(running: &Path, installed: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let id = |path: &Path| std::fs::metadata(path).map(|m| (m.dev(), m.ino()));
    matches!((id(running), id(installed)), (Ok(a), Ok(b)) if a != b)
}

/// Lets the app installed over this one take its place while no window is
/// open, for a user who starts Chasm again. The new one opens its window;
/// if it doesn't start, `otherwise` runs here.
#[cfg(target_os = "linux")]
pub fn yield_to_installed(otherwise: impl FnOnce(&mut App) + 'static, cx: &mut App) {
    cx.spawn(async move |cx| {
        let started = cx.background_spawn(async { spawn(true) }).await;
        cx.update(|cx| match started {
            Ok(()) => dev_control::quit(cx),
            Err(err) => {
                eprintln!("chasm-app: the installed app didn't start: {err:#}");
                otherwise(cx);
            }
        });
    })
    .detach();
}

/// Starts a new process of the app at this one's path, which after an
/// install holds the new build, and returns once it runs. A bundle opens
/// through LaunchServices as a new instance (`open -n`), which returns
/// once the app has launched; a bare executable, as `cargo run` starts,
/// runs again with this process's arguments and environment. This app
/// first gives up its single-instance socket, which the new one takes, and
/// takes it back if the new one doesn't start. Unless `front`, the new app
/// leaves the frontmost one where it is.
pub fn spawn(front: bool) -> Result<()> {
    crate::instance::hand_over(|paths| {
        let mut child = start(front)?;
        let Some(paths) = paths else {
            return Ok(());
        };
        let deadline = Instant::now() + START_WAIT;
        while !chasm_core::app_instance::running(paths) {
            if let Some(status) = child.as_mut().map(Child::try_wait).transpose()?.flatten() {
                bail!("it exited: {status}");
            }
            if Instant::now() >= deadline {
                bail!("it didn't come up");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    })
}

/// Opens a new instance of a bundle, without bringing it to the front
/// unless `front`.
fn open_command(front: bool) -> Command {
    let mut open = Command::new("/usr/bin/open");
    open.arg("-n");
    if !front {
        open.arg("-g");
    }
    open
}

/// The new process, where it is this one's child.
fn start(front: bool) -> Result<Option<Child>> {
    let exe = chasm_core::executable().context("find this app's executable")?;
    match chasm_core::channel::bundle_of(&exe) {
        Some(bundle) => {
            // A controlled app stays in the background, so it never takes
            // the keyboard from the user's frontmost app.
            let mut open = open_command(front && !dev_control::enabled());
            // LaunchServices doesn't pass this process's environment on: a
            // controlled app's new process stays controlled and off screen.
            if dev_control::enabled() {
                for (name, value) in forwarded() {
                    let mut pair = OsString::from(name);
                    pair.push("=");
                    pair.push(value);
                    open.arg("--env").arg(pair);
                }
            }
            let status = open
                .arg(&bundle)
                .stdin(Stdio::null())
                .status()
                .with_context(|| format!("run open for {}", bundle.display()))?;
            if !status.success() {
                bail!("open {} failed: {status}", bundle.display());
            }
            Ok(None)
        }
        None => {
            let mut command = Command::new(&exe);
            command
                .args(std::env::args_os().skip(1))
                .stdin(Stdio::null());
            chasm_core::spawn::spawn(&mut command)
                .map(Some)
                .with_context(|| format!("start {}", exe.display()))
        }
    }
}

/// The variables a controlled app's new process needs to stay controlled
/// on the same channel, with the same config and update feed.
fn forwarded() -> impl Iterator<Item = (&'static str, OsString)> {
    [
        dev_control::ENV,
        dev_control::UNTHROTTLED,
        "CHASM_CHANNEL",
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_RUNTIME_DIR",
        "CHASM_NO_UPDATE_CHECK",
        chasm_update::feed::FEED_ENV,
    ]
    .into_iter()
    // Only builds with the update-test feature read the trust overrides,
    // and a release build must not even name them: the release check
    // looks for these names in every binary.
    .chain(
        #[cfg(feature = "update-test")]
        [
            chasm_update::verify::PUBLIC_KEY_ENV,
            chasm_update::verify::CODESIGN_REQUIREMENT_ENV,
        ],
        #[cfg(not(feature = "update-test"))]
        [],
    )
    .filter_map(|name| Some((name, std::env::var_os(name)?)))
}

#[cfg(test)]
pub(crate) mod controller_tests;

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn an_app_replaced_on_disk_is_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let (app, new) = (dir.path().join("app"), dir.path().join("new"));
        std::fs::write(&app, "old").unwrap();
        let open = std::fs::File::open(&app).unwrap();
        let running = PathBuf::from(format!(
            "/proc/self/fd/{}",
            std::os::fd::AsRawFd::as_raw_fd(&open)
        ));
        assert!(!other_file(&running, &app));
        std::fs::write(&new, "new").unwrap();
        std::fs::rename(&new, &app).unwrap();
        assert!(other_file(&running, &app));
        // Taken away, or an install half done: nothing to start.
        std::fs::remove_file(&app).unwrap();
        assert!(!other_file(&running, &app));
    }

    #[test]
    fn restart_after_linux_tree_replacement() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        // Run this test in a disposable copy so /proc/self/exe really
        // follows the old tree through rename and removal.
        let exe = std::env::current_exe().unwrap();
        if std::env::var_os("CHASM_TEST_RELAUNCH_COPY").as_deref() == Some(exe.as_os_str()) {
            let dir = exe.parent().unwrap();
            let old = dir.with_file_name(".chasm-stage-test");
            let late = std::env::var_os("CHASM_TEST_LATE").is_some();
            if !late {
                chasm_core::channel::Channel::current().unwrap();
            }
            fs::rename(dir, &old).unwrap();
            fs::remove_file(old.join("chasm-app")).unwrap();
            fs::remove_dir(old).unwrap();
            if late {
                assert!(chasm_core::channel::Channel::current().is_err());
                return;
            }
            fs::create_dir(dir).unwrap();
            fs::write(&exe, "#!/bin/sh\necho restarted\n").unwrap();
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(
                chasm_core::daemon::chasmd_bin().unwrap(),
                dir.join("chasmd")
            );
            spawn(true).unwrap();
            return;
        }
        // Beside this binary, where a link will do: a copy takes hundreds
        // of megabytes.
        let tmp = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
        let dir = tmp.path().join("install");
        fs::create_dir(&dir).unwrap();
        let copy = dir.join("chasm-app");
        fs::hard_link(&exe, &copy).unwrap();
        let mut cmd = Command::new(&copy);
        cmd.env_clear()
            .env("CHASM_TEST_RELAUNCH_COPY", &copy)
            .env("HOME", tmp.path())
            .arg("restart_after_linux_tree_replacement");
        let output = cmd.env("CHASM_CHANNEL", "test-relaunch").output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("restarted"));
        fs::remove_file(&copy).unwrap();
        fs::hard_link(&exe, &copy).unwrap();
        let output = cmd
            .env_remove("CHASM_CHANNEL")
            .env("CHASM_TEST_LATE", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
}
