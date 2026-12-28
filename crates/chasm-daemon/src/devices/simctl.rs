//! Simulators through `xcrun simctl`, in a device set of Chasm's own.
//!
//! Every command names the set with `--set`, so none can reach the user's
//! simulators, which are in the default one. `xcodebuild` looks only there,
//! so it can't run tests on Chasm's devices; it builds for them with
//! `-destination 'generic/platform=iOS Simulator'`.
//!
//! # Clones
//!
//! `simctl clone` makes one that uses files of the simulator it was cloned
//! from. [`super::detach`] says how, and what is done about it.
//! [`containment`](Simulators::containment) checks the result after every
//! boot, since a system may keep paths somewhere else one day.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime};

use chasm_device_protocol::AppOutput;
use chasm_protocol::{
    DEVICE_SERVICES, DEVICE_TEXT_SIZES, DeviceAppearance, DeviceData, DeviceLocation,
    DevicePermission, DevicePermissionIs,
};
use chasm_run::sample::Proc;
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde_json::Value;

#[cfg(unix)]
use super::detach;
use super::memory::{self, Room};
use super::reset::{Kept, Steps};
use super::sim::{Containment, Kind, Power, Runtime, Sim, SimError, Simulators, Watch};
use super::slim::{self, Profile};

/// How long an operation that isn't a boot may take. They take seconds on
/// a quiet Mac and minutes on a busy one.
const LIMIT: Duration = Duration::from_secs(300);
/// How long a look may be held up by what the device is set to.
const READS: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);
const STARTS: Duration = Duration::from_secs(30);
/// How long iOS may take to renew a photo library, which a busy Mac draws out.
const RENEWS: Duration = Duration::from_secs(180);
/// How long photos may wait for that, which somebody waits for.
const SCANS: Duration = Duration::from_secs(120);
/// How long a library has to say that its files were looked through until it
/// is believed: while it is renewed, it says so for a moment too.
const STAYS: Duration = Duration::from_secs(3);

pub(crate) struct Simctl {
    set: PathBuf,
    host: OnceLock<String>,
}

impl Simctl {
    pub fn new(set: PathBuf) -> Self {
        Self {
            set,
            host: OnceLock::new(),
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new("/usr/bin/xcrun");
        cmd.arg("simctl").arg("--set").arg(&self.set);
        cmd
    }

    fn run<const N: usize>(
        &self,
        what: &'static str,
        args: [&str; N],
    ) -> Result<Vec<u8>, SimError> {
        fs::create_dir_all(&self.set).map_err(failed)?;
        let mut cmd = self.command();
        cmd.args(args);
        finish(cmd, what, LIMIT, None)
    }

    /// What `simctl ui` says of a simulator's look.
    fn look(&self, what: &'static str, args: [&str; 3]) -> Result<String, SimError> {
        let mut cmd = self.command();
        cmd.args(args);
        let told = finish(cmd, what, READS, None)?;
        Ok(String::from_utf8_lossy(&told).trim().to_lowercase())
    }

    fn device(&self, udid: &str) -> PathBuf {
        self.set.join(udid)
    }

    /// Closes the files of a simulator that is shut down, or opens them.
    fn seal(&self, udid: &str, sealed: bool) -> Result<(), SimError> {
        #[cfg(unix)]
        detach::seal(&self.device(udid), sealed).map_err(failed)?;
        #[cfg(not(unix))]
        let _ = (udid, sealed);
        Ok(())
    }

    /// The files of other simulators that a booted one uses.
    #[cfg(unix)]
    fn strays(&self, udid: &str) -> Result<Vec<PathBuf>, SimError> {
        let homes = detach::Homes::new(&self.set, chasm_core::os::home_dir().as_deref());
        let mut found = detach::strays(&self.device(udid), &homes).map_err(failed)?;
        let pids: Vec<_> = processes_of(udid)?.iter().map(i32::to_string).collect();
        let mut lsof = Command::new("/usr/sbin/lsof");
        lsof.args(["-nPw", "-Fn", "-p", &pids.join(",")]);
        let (_, open, why) = output(lsof, "list its open files", LIMIT, None)?;
        // It fails if a process has ended meanwhile, having listed the rest.
        if !open.starts_with(b"p") {
            return Err(failed(format!(
                "cannot list its open files: {}",
                why.trim()
            )));
        }
        found.extend(detach::open_strays(&open, udid, &homes));
        Ok(found)
    }

    #[cfg(not(unix))]
    fn strays(&self, _: &str) -> Result<Vec<PathBuf>, SimError> {
        Ok(Vec::new())
    }

    /// Whether a `simctl` waits for a copy of a simulator in the set, which
    /// an earlier chasmd may have started.
    fn is_asked_to_copy(&self) -> io::Result<bool> {
        self.is_asked(&["clone"])
    }

    /// Whether a `simctl` for the set runs whose arguments begin with
    /// `command`, whoever started it.
    fn is_asked(&self, command: &[&str]) -> io::Result<bool> {
        let mut args = chasm_run::sample::ArgsReader::new()?;
        let all = chasm_run::sample::processes()?;
        Ok((all.iter())
            .filter(|p| !p.zombie && p.name == "simctl")
            .filter_map(|p| args.args(p.pid))
            .any(|args| asks(&args, &self.set, command)))
    }

    fn library(&self, udid: &str) -> PathBuf {
        (self.device(udid)).join("data/Media/PhotoData/Photos.sqlite")
    }

    fn listed_apps(&self, udid: &str) -> Result<BTreeMap<String, App>, SimError> {
        let listed = self.run("list its apps", ["listapps", udid])?;
        let json = converted(&listed, "json", "read its list of apps")?;
        serde_json::from_slice(&json).map_err(failed)
    }
}

/// An app as `simctl listapps` tells of it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct App {
    #[serde(default)]
    application_type: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    data_container: Option<String>,
    #[serde(default)]
    group_containers: BTreeMap<String, Value>,
}

fn failed(e: impl ToString) -> SimError {
    SimError::Failed(e.to_string())
}

/// Runs `cmd` to its end, giving `watch` each line it prints. Its output,
/// or why it failed.
fn finish(
    cmd: Command,
    what: &'static str,
    limit: Duration,
    watch: Option<&dyn Watch>,
) -> Result<Vec<u8>, SimError> {
    let (success, out, err) = output(cmd, what, limit, watch)?;
    if success {
        Ok(out)
    } else {
        Err(classify(&err, what))
    }
}

/// As [`finish`], but tells whether it succeeded, with all it printed.
fn output(
    mut cmd: Command,
    what: &'static str,
    limit: Duration,
    watch: Option<&dyn Watch>,
) -> Result<(bool, Vec<u8>, String), SimError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = chasm_core::spawn::spawn(&mut cmd)
        .map_err(|e| SimError::NoXcode(format!("cannot run xcrun: {e}")))?;
    let (line, lines) = mpsc::channel();
    let stdout = child.stdout.take().expect("piped");
    let out = std::thread::spawn(move || {
        let mut all = Vec::new();
        let mut reader = BufReader::new(stdout);
        loop {
            let from = all.len();
            match reader.read_until(b'\n', &mut all) {
                Ok(0) | Err(_) => return all,
                Ok(_) => {
                    let _ = line.send(String::from_utf8_lossy(&all[from..]).trim().to_owned());
                }
            }
        }
    });
    let mut stderr = child.stderr.take().expect("piped");
    let err = std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = stderr.read_to_end(&mut all);
        String::from_utf8_lossy(&all).into_owned()
    });
    let end = Instant::now() + limit;
    let status = loop {
        if let Some(watch) = watch {
            for text in lines.try_iter() {
                watch.says(&text);
            }
        }
        if let Some(status) = child.try_wait().map_err(failed)? {
            break status;
        }
        if watch.is_some_and(|w| w.stopped()) {
            end_child(&mut child);
            return Err(SimError::Stopped);
        }
        if Instant::now() >= end {
            end_child(&mut child);
            return Err(SimError::TimedOut(what));
        }
        std::thread::sleep(POLL);
    };
    let out = out.join().unwrap_or_default();
    Ok((status.success(), out, err.join().unwrap_or_default()))
}

fn end_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// What `simctl` means by the text it failed with.
fn classify(stderr: &str, what: &str) -> SimError {
    let has = |text: &str| stderr.contains(text);
    if has("No space left on device") || has("NSPOSIXErrorDomain, code=28") {
        SimError::DiskFull
    } else if has("Invalid device: ") || has("Invalid device or device pair") {
        SimError::Gone
    } else if has("unable to find utility") || has("xcode-select") || has("license") {
        SimError::NoXcode(stderr.trim().to_owned())
    } else {
        // The first line says only that something failed; the rest why.
        let why: Vec<_> = stderr
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("An error was encountered"))
            .collect();
        SimError::Failed(format!("the simulator couldn't {what}: {}", why.join(" ")))
    }
}

/// Leaves only apps and folders on a home screen: SpringBoard's own word
/// for a widget, or a stack of them, is a custom icon.
fn drop_widgets(icons: &mut serde_json::Value) {
    use serde_json::Value;
    match icons {
        Value::Array(all) => {
            all.retain(|icon| icon["iconType"] != "custom" && icon["elementType"] != "widget");
            all.iter_mut().for_each(drop_widgets);
        }
        Value::Object(map) => map.values_mut().for_each(drop_widgets),
        _ => {}
    }
}

/// A home screen's property list without its widgets.
fn without_widgets(plist: &[u8]) -> Result<Vec<u8>, SimError> {
    const READ: &str = "read its home screen";
    const WRITE: &str = "write its home screen";
    let xml = converted(plist, "xml1", READ)?;
    let texts = dates_as_texts(&String::from_utf8_lossy(&xml));
    let json = converted(texts.as_bytes(), "json", READ)?;
    let mut icons = serde_json::from_slice(&json).map_err(failed)?;
    drop_widgets(&mut icons);
    let json = serde_json::to_vec(&icons).map_err(failed)?;
    let xml = converted(&json, "xml1", WRITE)?;
    let dates = texts_as_dates(&String::from_utf8_lossy(&xml));
    converted(dates.as_bytes(), "binary1", WRITE)
}

/// `plist`, in any form, in `format`.
fn converted(plist: &[u8], format: &str, what: &'static str) -> Result<Vec<u8>, SimError> {
    let mut file = tempfile::NamedTempFile::new().map_err(failed)?;
    io::Write::write_all(&mut file, plist).map_err(failed)?;
    let mut cmd = Command::new("/usr/bin/plutil");
    cmd.args(["-convert", format, "-o", "-"]).arg(file.path());
    finish(cmd, what, LIMIT, None)
}

/// A property list has dates and JSON has none, so there one is a text
/// that begins with this.
const DATE: &str = "chasm-date:";

/// The dates in a property list's XML as texts. What its texts say is
/// escaped, so a tag is one.
fn dates_as_texts(xml: &str) -> String {
    xml.replace("<date>", &format!("<string>{DATE}"))
        .replace("</date>", "</string>")
}

/// Back from [`dates_as_texts`].
fn texts_as_dates(xml: &str) -> String {
    let date = format!("<string>{DATE}");
    let mut parts = xml.split(&date);
    let mut whole = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        whole.push_str("<date>");
        whole.push_str(&part.replacen("</string>", "</date>", 1));
    }
    whole
}

/// The path a `file:` URL or a plain path names, with symlinks resolved.
fn real(path: &str) -> PathBuf {
    let path = url::Url::parse(path)
        .ok()
        .and_then(|u| u.to_file_path().ok())
        .unwrap_or_else(|| path.into());
    fs::canonicalize(&path).unwrap_or(path)
}

/// `apps` as they lie with regard to `home`, the simulator's directory,
/// whose disk holds the bundles in `on_disk`.
fn contained(apps: &BTreeMap<String, App>, home: &Path, on_disk: &[PathBuf]) -> Containment {
    let mut found = Containment::default();
    let mut listed = HashSet::new();
    for (bundle, app) in apps {
        // Apps of the system run from the runtime, which no device writes.
        let own = (app.application_type != "System")
            .then_some(app.path.as_deref())
            .flatten();
        let places = own
            .into_iter()
            .chain(app.data_container.as_deref())
            .chain(app.group_containers.values().filter_map(Value::as_str));
        for place in places {
            let place = real(place);
            if !place.starts_with(home) {
                found
                    .outside
                    .push((bundle.clone(), place.display().to_string()));
            }
        }
        listed.extend(own.map(real));
    }
    found.unlisted = on_disk.iter().filter(|b| !listed.contains(*b)).count();
    found
}

/// Has iOS take `bundle` as allowed all photos, once `simctl` has recorded
/// that it is. Version 1 of that record is from before an app could be
/// allowed some photos only: with it iOS 26 still has the app ask, and
/// `simctl` writes it there.
fn all_photos(records: &Path, bundle: &str) -> rusqlite::Result<()> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(records, flags)?;
    db.busy_timeout(Duration::from_secs(2))?;
    let update = "UPDATE access SET auth_version = 2 \
                  WHERE service = 'kTCCServicePhotos' AND client = ?1 AND auth_version = 1";
    db.execute(update, [bundle])?;
    let allowed = "SELECT 1 FROM access WHERE service = 'kTCCServicePhotos' \
                   AND client = ?1 AND auth_value = 2 AND auth_version >= 2";
    db.query_row(allowed, [bundle], |_| Ok(()))
}

/// What iOS has recorded of `bundle`, by its name of the service: the value
/// and the version of the record. `None` if that can't be read.
fn tcc(records: &Path, bundle: &str) -> Option<HashMap<String, (i64, i64)>> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(records, flags).ok()?;
    db.busy_timeout(Duration::from_secs(2)).ok()?;
    let select = "SELECT service, auth_value, auth_version FROM access WHERE client = ?1";
    let mut select = db.prepare(select).ok()?;
    let rows = select.query_map([bundle], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))));
    rows.ok()?.collect::<Result<_, _>>().ok()
}

fn in_tcc(records: Option<&HashMap<String, (i64, i64)>>, service: &str) -> DevicePermissionIs {
    let name = match service {
        "camera" => "kTCCServiceCamera",
        "microphone" => "kTCCServiceMicrophone",
        "photos" => "kTCCServicePhotos",
        "photos-add" => "kTCCServicePhotosAdd",
        "contacts" => "kTCCServiceAddressBook",
        "calendar" => "kTCCServiceCalendar",
        "reminders" => "kTCCServiceReminders",
        "media-library" => "kTCCServiceMediaLibrary",
        "motion" => "kTCCServiceMotion",
        "siri" => "kTCCServiceSiri",
        _ => return DevicePermissionIs::Unknown,
    };
    let Some(records) = records else {
        return DevicePermissionIs::Unknown;
    };
    match records.get(name) {
        // With this one iOS still has the app ask: see `all_photos`.
        Some((2, 1)) if service == "photos" => DevicePermissionIs::Unknown,
        Some((0, _)) => DevicePermissionIs::Denied,
        Some((2, _)) => DevicePermissionIs::Allowed,
        Some((3, _)) => DevicePermissionIs::Limited,
        Some(_) => DevicePermissionIs::Unknown,
        // `simctl` can record one answer for all, and how that counts for
        // each isn't known.
        None if records.contains_key("kTCCServiceAll") => DevicePermissionIs::Unknown,
        None => DevicePermissionIs::NotAsked,
    }
}

/// How the location stands for `bundle`, by what `locationd` has recorded.
fn location(clients: &Path, bundle: &str) -> DevicePermissionIs {
    let key = format!("i{bundle}:").replace('.', "\\.");
    let mut cmd = Command::new("/usr/bin/plutil");
    cmd.args([
        "-extract",
        &format!("{key}.Authorization"),
        "raw",
        "-o",
        "-",
    ])
    .arg(clients);
    let Ok((read, out, err)) = output(cmd, "read the location permission", READS, None) else {
        return DevicePermissionIs::Unknown;
    };
    let out = String::from_utf8_lossy(&out);
    match out.trim() {
        "1" if read => DevicePermissionIs::Denied,
        "2" if read => DevicePermissionIs::WhileUsed,
        "4" if read => DevicePermissionIs::Allowed,
        // It could read the file, and found no record of an answer.
        _ if !read
            && [&*out, &err]
                .iter()
                .any(|t| t.contains("No value at that key path")) =>
        {
            DevicePermissionIs::NotAsked
        }
        _ => DevicePermissionIs::Unknown,
    }
}

/// Where `app` keeps its data, if it has any.
fn data_of(app: &App) -> Option<DeviceData> {
    let folder = |url: &str| real(url).display().to_string();
    let groups = app.group_containers.iter();
    Some(DeviceData {
        folder: folder(app.data_container.as_deref()?),
        defaults: String::new(),
        groups: groups
            .filter_map(|(group, at)| Some((group.clone(), folder(at.as_str()?))))
            .collect(),
        running: false,
    })
}

/// Whether `simctl` failed to open a URL because no app takes its scheme.
fn is_unclaimed(why: &str) -> bool {
    why.contains("LSApplicationWorkspaceErrorDomain") && why.contains("code=115")
}

/// The bundles of the apps installed on the simulator at `home`.
fn bundles(home: &Path) -> Vec<PathBuf> {
    let entries = |dir: &Path| {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.path()).collect::<Vec<_>>()
    };
    entries(&home.join("data/Containers/Bundle/Application"))
        .iter()
        .flat_map(|dir| entries(dir))
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .collect()
}

/// Whether `text` is a simulator's ID, and so safe to delete a directory by.
pub(super) fn is_id(text: &str) -> bool {
    text.len() == 36
        && (text.bytes().enumerate()).all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// The user's folder of macOS's crash reports, where it writes them whatever
/// `HOME` says.
pub(super) fn own_reports() -> Option<PathBuf> {
    #[cfg(unix)]
    return chasm_core::os::account_home()
        .map(|home| home.join(chasm_core::crash::MACOS_REPORTS_DIR));
    #[cfg(not(unix))]
    None
}

/// Where the simulator `udid` writes its logs.
fn logs(udid: &str) -> Option<PathBuf> {
    let home = chasm_core::os::home_dir()?;
    Some(home.join("Library/Logs/CoreSimulator").join(udid))
}

/// The simulator whose `launchd_sim` was started with `args`.
fn booted_by(args: &[String]) -> Option<String> {
    if !Path::new(args.first()?).ends_with("launchd_sim") {
        return None;
    }
    let plist = Path::new(args.get(1)?);
    let data = plist.ancestors().find(|p| p.ends_with("data"))?;
    Some(data.parent()?.file_name()?.to_str()?.to_owned())
}

/// Whether a `simctl` started with `args` is to do `command` in `set`.
fn asks(args: &[String], set: &Path, command: &[&str]) -> bool {
    let after = args.iter().skip_while(|a| *a != "--set").skip(1);
    let mut after = after.map(String::as_str);
    after.next().is_some_and(|s| Path::new(s) == set)
        && command.iter().all(|word| after.next() == Some(word))
}

/// The booted simulators by their ID, with their `launchd_sim`.
fn launchds(all: &[Proc]) -> Result<Vec<(String, Proc)>, SimError> {
    let mut args = chasm_run::sample::ArgsReader::new().map_err(failed)?;
    Ok((all.iter())
        .filter(|p| !p.zombie && p.name == "launchd_sim")
        .filter_map(|p| Some((booted_by(&args.args(p.pid)?)?, p.clone())))
        .collect())
}

/// The processes of a booted simulator, its `launchd_sim` first.
#[cfg_attr(not(unix), allow(dead_code))]
fn processes_of(udid: &str) -> Result<Vec<i32>, SimError> {
    let all = chasm_run::sample::processes().map_err(failed)?;
    let launchd = launchds(&all)?.into_iter().find(|(id, _)| id == udid);
    let (_, launchd) = launchd.ok_or_else(|| failed("the simulator isn't booted"))?;
    let below = chasm_run::procs::descendants(launchd.pid).map_err(failed)?;
    Ok(std::iter::once(launchd.pid)
        .chain(below.iter().map(|p| p.pid))
        .collect())
}

/// Whether the report `name` is of a crash of the simulators' service.
fn is_service_crash(name: &str) -> bool {
    (name.starts_with("SimLaunchHost") || name.starts_with("com.apple.CoreSimulator"))
        && name.ends_with(".ips")
}

/// Where Chasm's device set is, given the channel's `data` directory.
///
/// Next to it in `~/Library/Developer` if the path has a space, as the one
/// in `Application Support` does: a process of iOS percent-encodes the path
/// of its device, and would leave files in a directory
/// `Application%20Support` that nobody deletes.
pub(crate) fn device_set(data: &Path) -> PathBuf {
    let library = data.ancestors().nth(3);
    match (library, data.file_name()) {
        (Some(library), Some(channel)) if data.to_string_lossy().contains(' ') => library
            .join("Developer/Chasm")
            .join(channel)
            .join("Devices"),
        _ => data.join("device-set"),
    }
}

fn bundle_id(app: &Path) -> Result<String, SimError> {
    let mut cmd = Command::new("/usr/bin/plutil");
    cmd.args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
        .arg(app.join("Info.plist"));
    let id = finish(cmd, "read the app's Info.plist", LIMIT, None)
        .map_err(|_| SimError::Failed(format!("{} isn't an app bundle", app.display())))?;
    Ok(String::from_utf8_lossy(&id).trim().to_owned())
}

#[derive(Deserialize)]
struct Devices {
    devices: BTreeMap<String, Vec<Device>>,
}

#[derive(Deserialize)]
struct Device {
    udid: String,
    name: String,
    state: String,
}

#[derive(Deserialize)]
struct Runtimes {
    runtimes: Vec<ListedRuntime>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedRuntime {
    name: String,
    identifier: String,
    version: String,
    #[serde(default)]
    platform: String,
    is_available: bool,
    #[serde(default)]
    supported_device_types: Vec<ListedModel>,
}

#[derive(Deserialize)]
struct ListedModel {
    name: String,
    identifier: String,
}

fn runtimes_in(json: &[u8]) -> Result<Vec<Runtime>, SimError> {
    let mut listed: Runtimes = serde_json::from_slice(json).map_err(failed)?;
    listed
        .runtimes
        .retain(|r| r.is_available && r.platform == "iOS");
    let version = |r: &ListedRuntime| -> Vec<u32> {
        r.version
            .split('.')
            .map(|n| n.parse().unwrap_or(0))
            .collect()
    };
    listed.runtimes.sort_by_key(version);
    let kind = |name, id| Kind { name, id };
    Ok((listed.runtimes.into_iter())
        .map(|r| Runtime {
            system: kind(r.name, r.identifier),
            models: (r.supported_device_types.into_iter())
                .map(|m| kind(m.name, m.identifier))
                .collect(),
        })
        .collect())
}

struct Resetting<'a> {
    sims: &'a Simctl,
    udid: &'a str,
}

impl Steps for Resetting<'_> {
    fn copy(&self, app: &Path, to: &Path) -> Result<(), SimError> {
        let mut cp = Command::new("/bin/cp");
        cp.arg("-Rc").arg(app).arg(to);
        finish(cp, "copy the app", LIMIT, None).map(drop)
    }

    fn uninstall(&self, bundle: &str) -> Result<(), SimError> {
        (self.sims)
            .run("uninstall the app", ["uninstall", self.udid, bundle])
            .map(drop)
    }

    fn install(&self, app: &Path) -> Result<(), SimError> {
        self.sims.install(self.udid, app).map(drop)
    }
}

impl Simulators for Simctl {
    fn set(&self) -> &Path {
        &self.set
    }

    fn runtimes(&self) -> Result<Vec<Runtime>, SimError> {
        runtimes_in(&self.run("list the systems", ["list", "-j", "runtimes"])?)
    }

    fn list(&self) -> Result<Vec<Sim>, SimError> {
        let listed = self.run("list the simulators", ["list", "-j", "devices"])?;
        let listed: Devices = serde_json::from_slice(&listed).map_err(failed)?;
        Ok((listed.devices.into_values().flatten())
            .map(|d| Sim {
                udid: d.udid,
                name: d.name,
                power: match d.state.as_str() {
                    "Shutdown" => Power::Off,
                    "Booted" => Power::On,
                    _ => Power::Changing,
                },
            })
            .collect())
    }

    /// Each booted simulator has a `launchd_sim`, which names its
    /// directory. `simctl list` would tell of one set only.
    fn booted(&self) -> Result<HashMap<String, u64>, SimError> {
        let all = chasm_run::sample::processes().map_err(failed)?;
        let launchds = launchds(&all)?;
        Ok((launchds.into_iter())
            .map(|(id, p)| (id, p.start_us))
            .collect())
    }

    fn service_crashed_since(&self, time: SystemTime) -> bool {
        // The service's launcher runs as root, so its reports go to the
        // machine's directory; those of what runs as the user to theirs.
        let own = own_reports();
        let shared = PathBuf::from("/Library/Logs/DiagnosticReports");
        own.into_iter()
            .chain([shared])
            .filter_map(|dir| fs::read_dir(dir).ok())
            .flatten()
            .flatten()
            .any(|e| {
                let name = e.file_name();
                is_service_crash(&name.to_string_lossy())
                    && (e.metadata().and_then(|m| m.modified())).is_ok_and(|at| at >= time)
            })
    }

    fn create(&self, name: &str, model: &str, system: &str) -> Result<String, SimError> {
        let udid = self.run("be made", ["create", name, model, system])?;
        Ok(String::from_utf8_lossy(&udid).trim().to_owned())
    }

    fn clone_of(&self, udid: &str, name: &str) -> Result<String, SimError> {
        self.seal(udid, false)?;
        let clone = self.run("be cloned", ["clone", udid, name]);
        self.seal(udid, true)?;
        let udid = clone?;
        Ok(String::from_utf8_lossy(&udid).trim().to_owned())
    }

    /// The system's service copies, and goes on if `simctl` is killed. It
    /// writes the `device.plist` last.
    fn is_copying(&self) -> bool {
        let dirs = fs::read_dir(&self.set).into_iter().flatten().flatten();
        let half = (dirs.map(|d| d.path())).any(|home| {
            let id = home.file_name().and_then(|n| n.to_str()).is_some_and(is_id);
            id && !home.join("device.plist").exists()
        });
        half || self.is_asked_to_copy().unwrap_or(false)
    }

    fn boot(&self, udid: &str, limit: Duration, watch: &dyn Watch) -> Result<(), SimError> {
        let mut cmd = self.command();
        cmd.args(["bootstatus", udid, "-b"]);
        finish(cmd, "boot", limit, Some(watch)).map(drop)
    }

    fn shutdown(&self, udid: &str) -> Result<(), SimError> {
        match self.run("shut down", ["shutdown", udid]) {
            Err(SimError::Failed(e)) if e.contains("current state: Shutdown") => Ok(()),
            result => result.map(drop),
        }
    }

    fn delete(&self, udid: &str) -> Result<(), SimError> {
        self.seal(udid, false)?;
        self.run("be deleted", ["delete", udid])?;
        // What the host keeps for it stays behind.
        let logs = logs(udid).filter(|_| is_id(udid));
        if is_id(udid)
            && let Err(e) = Kept::new(&self.set, udid).forget_all()
        {
            eprintln!("chasmd: cannot delete the apps kept for {udid}: {e}");
        }
        for dir in logs.into_iter().chain([slim::launchd_dir(udid)]) {
            match fs::remove_dir_all(&dir) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    eprintln!("chasmd: cannot delete {}: {e}", dir.display());
                }
                _ => {}
            }
        }
        Ok(())
    }

    #[cfg(unix)]
    fn detach(&self, udid: &str, from: &str) -> Result<(), SimError> {
        detach::detach(&self.device(udid), from)
            .map_err(|e| failed(format!("the copy can't be made independent: {e}")))
    }

    #[cfg(not(unix))]
    fn detach(&self, _: &str, _: &str) -> Result<(), SimError> {
        Err(failed("there are no simulators here"))
    }

    fn configure(&self, udid: &str) -> Result<(), SimError> {
        let keyboard = "com.apple.keyboard.preferences";
        for (domain, key, value) in [
            (keyboard, "DidShowContinuousPathIntroduction", "true"),
            (keyboard, "DidShowGestureKeyboardIntroduction", "true"),
            // Or iOS asks whether to save the password, over the app and
            // some time after a sign-in.
            ("com.apple.WebUI", "AutoFillPasswords", "false"),
        ] {
            self.run(
                "be set up",
                [
                    "spawn", udid, "defaults", "write", domain, key, "-bool", value,
                ],
            )?;
        }
        Ok(())
    }

    fn remove_widgets(&self, udid: &str) -> Result<(), SimError> {
        let home = self.device(udid).join("data/Library/SpringBoard");
        // The second is what the first is made from where it has to be.
        for name in ["IconState.plist", "DesiredIconState.plist"] {
            let path = home.join(name);
            let old = match fs::read(&path) {
                Ok(old) => old,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(failed(e)),
            };
            let icons = without_widgets(&old)?;
            let mut new = tempfile::NamedTempFile::new_in(&home).map_err(failed)?;
            io::Write::write_all(&mut new, &icons).map_err(failed)?;
            new.persist(&path).map_err(failed)?;
        }
        Ok(())
    }

    fn renew_photos(&self, udid: &str, watch: &dyn Watch) -> Result<(), SimError> {
        let library = self.library(udid);
        if awaits_scan(&library) {
            return Ok(());
        }
        // Its own services don't touch the library, and a photo would stay.
        self.run("open Photos", ["launch", udid, "com.apple.mobileslideshow"])?;
        let end = Instant::now() + RENEWS;
        let mut scanned_since = None;
        while !awaits_scan(&library) {
            // While it is renewed, it says so for a moment too.
            let since = scanned(&library).map(|_| *scanned_since.get_or_insert_with(Instant::now));
            if since.is_some_and(|since| since.elapsed() > Duration::from_secs(5)) {
                break;
            }
            if watch.stopped() {
                return Err(SimError::Stopped);
            }
            if Instant::now() >= end {
                return Err(SimError::TimedOut("renew its photo library"));
            }
            std::thread::sleep(POLL);
        }
        Ok(())
    }

    fn settle_photos(&self, udid: &str) -> Result<(), SimError> {
        let library = self.library(udid);
        // One that isn't renewed yet is looked through as part of that.
        let Some(scanned) = scanned(&library) else {
            return Ok(());
        };
        // What was under way as it was shut down. It has iOS look again,
        // whatever the library says.
        let begun = library.with_file_name("Caches/ClientServerTransactions");
        let begun: Vec<_> = match fs::read_dir(begun) {
            Ok(all) => all.collect::<Result<_, _>>().map_err(failed)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(failed(e)),
        };
        if (scanned >= 1 && begun.is_empty()) || !lists_all(&library)? {
            return Ok(());
        }
        for one in begun {
            match one.file_type().map_err(failed)?.is_dir() {
                true => fs::remove_dir_all(one.path()),
                false => fs::remove_file(one.path()),
            }
            .map_err(failed)?;
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(library, flags).map_err(failed)?;
        db.busy_timeout(Duration::from_secs(2)).map_err(failed)?;
        let update = "UPDATE ZGLOBALKEYVALUE SET ZINTEGERVALUE = 1 WHERE ZKEY = ?1";
        db.execute(update, [SCANNED]).map(drop).map_err(failed)
    }

    fn await_photos(&self, udid: &str, watch: &dyn Watch) -> Result<(), SimError> {
        let library = self.library(udid);
        let is_scanned = || scanned(&library).is_some_and(|scanned| scanned >= 1);
        if is_scanned() {
            return Ok(());
        }
        // What does both as it starts. Nothing is seen of it, and one that
        // runs isn't disturbed.
        let service = "user/foreground/com.apple.assetsd";
        let mut start = self.command();
        start.args(["spawn", udid, "launchctl", "kickstart", service]);
        if let Err(e) = finish(start, "start its photo service", STARTS, Some(watch)) {
            // It starts by itself too, only later.
            eprintln!("chasmd: cannot start the photo service of {udid}: {e:?}");
        }
        let end = Instant::now() + SCANS;
        let mut since = None;
        loop {
            since = is_scanned().then(|| since.unwrap_or_else(Instant::now));
            if since.is_some_and(|since| since.elapsed() >= STAYS) {
                return Ok(());
            }
            if watch.stopped() {
                return Err(SimError::Stopped);
            }
            if Instant::now() >= end {
                return Err(SimError::TimedOut("look through its photos"));
            }
            std::thread::sleep(POLL);
        }
    }

    fn containment(&self, udid: &str) -> Result<Containment, SimError> {
        let home = fs::canonicalize(self.device(udid)).map_err(failed)?;
        // The disk first: what is installed meanwhile is then listed.
        let on_disk = bundles(&home);
        let mut found = contained(&self.listed_apps(udid)?, &home, &on_disk);
        found.strays = self.strays(udid)?;
        Ok(found)
    }

    fn set_services(&self, udid: &str, profile: &Profile) -> Result<(), SimError> {
        let dir = slim::launchd_dir(udid);
        let old = match fs::read(dir.join(slim::OVERRIDES)) {
            Ok(old) => {
                let json = converted(&old, "json", "read which services it has")?;
                serde_json::from_slice(&json).map_err(failed)?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(failed(e)),
        };
        slim::write(&dir, old, profile)
            .map_err(|e| failed(format!("cannot choose its services: {e}")))
    }

    fn memory(&self, udid: &str) -> Result<u64, SimError> {
        let pids = processes_of(udid)?;
        let mut top = Command::new("/usr/bin/top");
        top.args(["-l", "1", "-stats", "pid,mem,cmprs"]);
        let top = finish(top, "tell its memory", LIMIT, None)?;
        let ratio = chasm_run::sample::compression_ratio().unwrap_or(1.0);
        Ok(memory::taken(&String::from_utf8_lossy(&top), &pids, ratio))
    }

    fn bundle(&self, app: &Path) -> Result<String, SimError> {
        bundle_id(app)
    }

    fn install(&self, udid: &str, app: &Path) -> Result<String, SimError> {
        let id = bundle_id(app)?;
        let mut cmd = self.command();
        cmd.args(["install", udid]).arg(app);
        finish(cmd, "install the app", LIMIT, None)?;
        // What was kept of it is older.
        let _ = Kept::new(&self.set, udid).forget(&id);
        Ok(id)
    }

    fn launch(
        &self,
        udid: &str,
        bundle: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        output: Option<&AppOutput>,
    ) -> Result<u32, SimError> {
        let mut cmd = self.command();
        cmd.args(["launch", "--terminate-running-process"]);
        if let Some(AppOutput { stdout, stderr }) = output {
            cmd.arg(format!("--stdout={stdout}"));
            cmd.arg(format!("--stderr={stderr}"));
        }
        cmd.args([udid, bundle]);
        cmd.args(args);
        // simctl passes these on without the prefix.
        cmd.envs(env.iter().map(|(k, v)| (format!("SIMCTL_CHILD_{k}"), v)));
        let out = finish(cmd, "launch the app", LIMIT, None)?;
        let out = String::from_utf8_lossy(&out);
        (out.trim().rsplit(' ').next())
            .and_then(|pid| pid.parse().ok())
            .ok_or_else(|| SimError::Failed(format!("the app has no pid: {out}")))
    }

    fn apps(&self, udid: &str) -> Vec<String> {
        let mut apps: Vec<_> = (bundles(&self.device(udid)).iter())
            .filter_map(|app| bundle_id(app).ok())
            .collect();
        apps.sort();
        apps
    }

    fn app(&self, udid: &str, bundle: &str) -> Option<PathBuf> {
        let mut apps = bundles(&self.device(udid)).into_iter();
        apps.find(|app| bundle_id(app).is_ok_and(|id| id == bundle))
    }

    fn system_app(&self, udid: &str, bundle: &str) -> Result<Option<PathBuf>, SimError> {
        let app = self.listed_apps(udid)?.remove(bundle);
        Ok(app.and_then(|app| app.path).map(|path| real(&path)))
    }

    fn pid_at(&self, udid: &str, _bundle: &str, app: &Path) -> Option<u32> {
        // An app of the system has one path on all simulators.
        let own = processes_of(udid).ok()?;
        // Processes tell their path without links.
        let app = fs::canonicalize(app).ok()?;
        let mut args = chasm_run::sample::ArgsReader::new().ok()?;
        let all = chasm_run::sample::processes().ok()?;
        let mut is_app = |p: &&Proc| {
            let program = args.args(p.pid).and_then(|a| a.into_iter().next());
            // Its extensions are further inside.
            let program = program.and_then(|p| fs::canonicalize(p).ok());
            !p.zombie && program.is_some_and(|p| p.parent() == Some(&app))
        };
        let found = all
            .iter()
            .filter(|p| own.contains(&p.pid) && is_app(p))
            .max_by_key(|p| p.start_us)?;
        u32::try_from(found.pid).ok()
    }

    fn name(&self, udid: &str) -> Option<String> {
        let mut cmd = Command::new("/usr/bin/plutil");
        cmd.args(["-extract", "name", "raw", "-o", "-"])
            .arg(self.device(udid).join("device.plist"));
        let name = finish(cmd, "read its name", LIMIT, None).ok()?;
        Some(String::from_utf8_lossy(&name).trim().to_owned())
    }

    fn open_url(&self, udid: &str, url: &str) -> Result<(), SimError> {
        // A URL has a scheme, so it can't be taken for an option.
        if url::Url::parse(url).is_err() {
            return Err(SimError::Refused(
                "that isn't a URL with a scheme, such as https: or the app's own".to_owned(),
            ));
        }
        let opened = self.run("open the URL", ["openurl", udid, url]);
        opened.map(drop).map_err(|e| match e {
            SimError::Failed(why) if is_unclaimed(&why) => {
                let scheme = url.split(':').next().unwrap_or_default();
                SimError::Refused(format!("no app on the device opens `{scheme}:` links"))
            }
            e => e,
        })
    }

    fn appearance(&self, udid: &str) -> Result<DeviceAppearance, SimError> {
        let told = self.look("tell its appearance", ["ui", udid, "appearance"])?;
        match told.as_str() {
            "light" => Ok(DeviceAppearance::Light),
            "dark" => Ok(DeviceAppearance::Dark),
            other => Err(failed(format!("its appearance is {other:?}"))),
        }
    }

    fn set_appearance(&self, udid: &str, to: DeviceAppearance) -> Result<(), SimError> {
        let args = ["ui", udid, "appearance", to.name()];
        self.run("change its appearance", args).map(drop)
    }

    fn text_size(&self, udid: &str) -> Result<String, SimError> {
        let told = self.look("tell its text size", ["ui", udid, "content_size"])?;
        match DEVICE_TEXT_SIZES.contains(&told.as_str()) {
            true => Ok(told),
            false => Err(failed(format!("its text size is {told:?}"))),
        }
    }

    fn set_text_size(&self, udid: &str, to: &str) -> Result<(), SimError> {
        let args = ["ui", udid, "content_size", to];
        self.run("change its text size", args).map(drop)
    }

    fn set_location(&self, udid: &str, to: Option<DeviceLocation>) -> Result<(), SimError> {
        let what = "change its location";
        match to {
            Some(place) => self.run(what, ["location", udid, "set", &place.to_string()]),
            None => self.run(what, ["location", udid, "clear"]),
        }
        .map(drop)
    }

    fn set_permission(
        &self,
        udid: &str,
        service: &str,
        bundle: &str,
        to: DevicePermission,
    ) -> Result<(), SimError> {
        let to = match to {
            DevicePermission::Allow => "grant",
            DevicePermission::Deny => "revoke",
            DevicePermission::Ask => "reset",
        };
        let args = ["privacy", udid, to, service, bundle];
        self.run("change the permission", args)?;
        match (service, to) {
            ("photos", "grant") => {
                let records = self.device(udid).join("data/Library/TCC/TCC.db");
                all_photos(&records, bundle).map_err(|e| {
                    let what = "iOS may still have the app ask for photos";
                    SimError::Half(format!("{what}: {e}"))
                })
            }
            _ => Ok(()),
        }
    }

    fn permissions(&self, udid: &str, bundle: &str) -> Vec<(&'static str, DevicePermissionIs)> {
        let data = self.device(udid).join("data/Library");
        let recorded = tcc(&data.join("TCC/TCC.db"), bundle);
        let location = location(&data.join("Caches/locationd/clients.plist"), bundle);
        (DEVICE_SERVICES.iter())
            .filter(|(service, _)| *service != "all")
            .map(|(service, _)| {
                let is = match *service {
                    "location" => match location {
                        DevicePermissionIs::WhileUsed => DevicePermissionIs::Allowed,
                        is => is,
                    },
                    "location-always" => location,
                    service => in_tcc(recorded.as_ref(), service),
                };
                (*service, is)
            })
            .collect()
    }

    fn declares(&self, app: &Path, keys: &[&str]) -> bool {
        keys.iter().any(|key| {
            let mut cmd = Command::new("/usr/bin/plutil");
            cmd.args(["-extract", key, "raw", "-o", "-"])
                .arg(app.join("Info.plist"));
            finish(cmd, "read the app's Info.plist", LIMIT, None).is_ok()
        })
    }

    fn opens(&self, app: &Path, scheme: &str) -> bool {
        #[derive(Deserialize)]
        struct Links {
            #[serde(rename = "CFBundleURLSchemes", default)]
            schemes: Vec<String>,
        }
        let mut cmd = Command::new("/usr/bin/plutil");
        cmd.args(["-extract", "CFBundleURLTypes", "json", "-o", "-"])
            .arg(app.join("Info.plist"));
        let told = finish(cmd, "read the app's Info.plist", LIMIT, None).ok();
        let links: Vec<Links> = told
            .and_then(|told| serde_json::from_slice(&told).ok())
            .unwrap_or_default();
        (links.iter().flat_map(|l| &l.schemes)).any(|s| s.eq_ignore_ascii_case(scheme))
    }

    fn add_photos(&self, udid: &str, files: &[PathBuf]) -> Result<(), SimError> {
        let mut cmd = self.command();
        cmd.args(["addmedia", udid]).args(files);
        let added = finish(cmd, "add them", LIMIT, None).map(drop);
        added.map_err(|e| match e {
            // How `simctl` ends over a file that isn't what its name says.
            SimError::Failed(why) if why.contains("uncaught exception") => {
                let why = "the device couldn't read a file: it isn't what its name says";
                SimError::Refused(why.to_owned())
            }
            e => e,
        })
    }

    fn is_adding(&self, udid: &str) -> bool {
        self.is_asked(&["addmedia", udid]).unwrap_or(false)
    }

    fn photos(&self, udid: &str, names: &[String]) -> Option<Vec<u64>> {
        photos_named(&self.library(udid), names)
    }

    fn quit(&self, udid: &str, bundle: &str) -> Result<(), SimError> {
        self.run("quit the app", ["terminate", udid, bundle])
            .map(drop)
    }

    fn data(&self, udid: &str, bundle: &str) -> Result<Option<DeviceData>, SimError> {
        let mut apps = self.listed_apps(udid)?;
        let data = apps.remove(bundle).and_then(|app| data_of(&app));
        Ok(data.map(|data| {
            let quote = |path: &Path| chasm_core::text::shell_quote(&path.to_string_lossy());
            let file = format!("Library/Preferences/{bundle}.plist");
            let defaults = format!(
                "xcrun simctl --set {} spawn {udid} defaults write {}",
                quote(&self.set),
                quote(&Path::new(&data.folder).join(file)),
            );
            DeviceData { defaults, ..data }
        }))
    }

    /// Uninstalls and installs it: only the system can take an app's data,
    /// its settings held in memory and its shared data away together.
    fn reset_app(&self, udid: &str, bundle: &str) -> Result<(), SimError> {
        let apps = self.listed_apps(udid)?;
        let app = (apps.get(bundle)).filter(|a| a.application_type != "System");
        let path = app.and_then(|a| a.path.as_deref()).map(real);
        let steps = Resetting { sims: self, udid };
        Kept::new(&self.set, udid).reset(bundle, path.as_deref(), &steps)
    }

    fn put_back(&self, udid: &str) {
        let kept = Kept::new(&self.set, udid).all();
        if kept.is_empty() {
            return;
        }
        let there = bundles(&self.device(udid));
        let there: Vec<_> = there.iter().filter_map(|a| bundle_id(a).ok()).collect();
        for (bundle, app) in kept {
            if !there.contains(&bundle)
                && let Err(e) = self.install(udid, &app)
            {
                eprintln!("chasmd: cannot put {bundle} back on {udid}: {e:?}");
            }
        }
    }

    #[cfg(unix)]
    fn free_bytes(&self) -> Option<u64> {
        let dir = self.set.ancestors().find(|p| p.exists())?;
        let stat = rustix::fs::statvfs(dir).ok()?;
        Some(stat.f_bavail * stat.f_frsize)
    }

    #[cfg(not(unix))]
    fn free_bytes(&self) -> Option<u64> {
        None
    }

    fn pressure(&self) -> Option<chasm_run::sample::Pressure> {
        chasm_run::sample::memory_pressure()
    }

    fn room(&self) -> Option<Room> {
        Some(Room {
            total: chasm_run::sample::memory_size()?,
            used: chasm_run::sample::memory_used()?,
        })
    }

    fn host(&self) -> String {
        let version = self.host.get_or_init(|| {
            let mut cmd = Command::new("/usr/bin/sw_vers");
            cmd.arg("-productVersion");
            let version = finish(cmd, "tell its version", LIMIT, None).unwrap_or_default();
            String::from_utf8_lossy(&version).trim().to_owned()
        });
        version.clone()
    }
}

/// Under what a photo library keeps whether iOS looked through its files: 1
/// once it did, -1 while it is still to.
const SCANNED: &str = "ImportedFileSystemAssets";

/// What a library that iOS has renewed says under [`SCANNED`].
fn scanned(library: &Path) -> Option<i64> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(library, flags).ok()?;
    let get = "SELECT ZINTEGERVALUE FROM ZGLOBALKEYVALUE WHERE ZKEY = ?1";
    db.query_row(get, [SCANNED], |r| r.get(0)).ok()
}

/// Whether iOS has renewed the library and is still to look through its
/// files.
fn awaits_scan(library: &Path) -> bool {
    scanned(library).is_some_and(|scanned| scanned < 1)
}

/// Whether the library has each photo and video whose file is there. One that
/// was cut off as it was added may be a file only.
fn lists_all(library: &Path) -> Result<bool, SimError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(library, flags).map_err(failed)?;
    let get = "SELECT ZDIRECTORY || '/' || ZFILENAME FROM ZASSET \
               WHERE ZDIRECTORY IS NOT NULL AND ZFILENAME IS NOT NULL";
    let mut get = db.prepare(get).map_err(failed)?;
    let listed = get.query_map([], |r| r.get::<_, String>(0));
    // The two files of a live photo are one entry.
    let listed: BTreeSet<_> = listed
        .and_then(|all| all.map(|p| Ok(Path::new(&p?).with_extension(""))).collect())
        .map_err(failed)?;
    let media = library.ancestors().nth(2).unwrap_or(library);
    let mut dirs = vec![media.join("DCIM")];
    while let Some(dir) = dirs.pop() {
        let entries = match fs::read_dir(&dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            entries => entries.map_err(failed)?,
        };
        for entry in entries {
            let entry = entry.map_err(failed)?;
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if entry.file_type().map_err(failed)?.is_dir() {
                dirs.push(path);
            } else if !(path.strip_prefix(media))
                .is_ok_and(|path| listed.contains(&path.with_extension("")))
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// How many photos and videos that aren't deleted came from files of each of
/// these names, if the library can be read.
fn photos_named(library: &Path, names: &[String]) -> Option<Vec<u64>> {
    if !library.exists() {
        return Some(vec![0; names.len()]);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(library, flags).ok()?;
    db.busy_timeout(Duration::from_secs(2)).ok()?;
    // A device begins with a library of an older make, whose table has
    // another name, and renews it when it first uses it.
    let mut count = ["ZASSET", "ZGENERICASSET"].iter().find_map(|assets| {
        let count = format!(
            "SELECT count(*) FROM {assets} a \
             JOIN ZADDITIONALASSETATTRIBUTES b ON b.ZASSET = a.Z_PK \
             WHERE a.ZTRASHEDSTATE = 0 AND b.ZORIGINALFILENAME = ?1"
        );
        db.prepare(&count).ok()
    })?;
    (names.iter())
        .map(|name| count.query_row([name], |r| r.get::<_, u64>(0)).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_set_has_no_space_in_its_path() {
        let set = |data: &str| device_set(Path::new(data));
        assert_eq!(
            set("/Users/x/Library/Application Support/chasm/stable"),
            Path::new("/Users/x/Library/Developer/Chasm/stable/Devices")
        );
        assert_eq!(
            set("/home/x/.local/share/chasm/stable"),
            Path::new("/home/x/.local/share/chasm/stable/device-set")
        );
    }

    #[test]
    fn a_home_screen_keeps_its_apps_and_folders_without_widgets() {
        let widget = serde_json::json!({"elementType": "widget", "iconType": "custom"});
        let stack = serde_json::json!({"elements": [widget], "iconType": "custom"});
        let folder = serde_json::json!({"listType": "folder", "iconLists": [["b"]]});
        let mut icons = serde_json::json!({
            "buttonBar": ["a"],
            "iconLists": [[widget, stack, "c"], [folder]],
            "today": {"iconLists": [[widget]]},
        });
        drop_widgets(&mut icons);
        let left = serde_json::json!({
            "buttonBar": ["a"],
            "iconLists": [["c"], [folder]],
            "today": {"iconLists": [[]]},
        });
        assert_eq!(icons, left);
    }

    #[test]
    fn a_photo_library_is_read_before_the_device_first_used_it_too() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("Photos.sqlite");
        let names = ["a.png".to_owned(), "b.png".to_owned()];
        assert_eq!(photos_named(&library, &names), Some(vec![0, 0]));
        let db = Connection::open(&library).unwrap();
        db.execute_batch(
            "CREATE TABLE ZGENERICASSET (Z_PK INTEGER PRIMARY KEY, ZTRASHEDSTATE INTEGER);
             CREATE TABLE ZADDITIONALASSETATTRIBUTES (ZASSET INTEGER, ZORIGINALFILENAME TEXT);
             INSERT INTO ZGENERICASSET VALUES (1, 0), (2, 1);
             INSERT INTO ZADDITIONALASSETATTRIBUTES VALUES (1, 'a.png'), (2, 'b.png');",
        )
        .unwrap();
        assert_eq!(photos_named(&library, &names), Some(vec![1, 0]));
        db.execute_batch("ALTER TABLE ZGENERICASSET RENAME TO ZASSET")
            .unwrap();
        assert_eq!(photos_named(&library, &names), Some(vec![1, 0]));
        db.execute_batch("DROP TABLE ZASSET").unwrap();
        assert_eq!(photos_named(&library, &names), None);
    }

    #[test]
    fn dates_outlive_json() {
        let xml = "<dict><key>made</key><date>2026-12-24T09:41:00Z</date>\
                   <key>name</key><string>&lt;date&gt;</string></dict>";
        let texts = dates_as_texts(xml);
        assert!(texts.contains("<string>chasm-date:2026-12-24T09:41:00Z</string>"));
        assert_eq!(texts_as_dates(&texts), xml);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_home_screen_with_a_date_loses_only_its_widgets() {
        let plist = |icons: &str| {
            format!(
                "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict>\
                 <key>creationDate</key><date>2026-12-24T09:41:00Z</date>\
                 <key>iconLists</key><array><array>{icons}<string>a</string></array></array>\
                 </dict></plist>"
            )
        };
        let widget = "<dict><key>iconType</key><string>custom</string></dict>";
        let left = without_widgets(plist(widget).as_bytes()).unwrap();
        let wanted = converted(plist("").as_bytes(), "binary1", "be read").unwrap();
        assert!(left.starts_with(b"bplist"));
        let xml = |plist: &[u8]| converted(plist, "xml1", "be read").unwrap();
        assert_eq!(xml(&left), xml(&wanted));
    }

    #[test]
    fn a_copy_that_goes_on_is_told_by_its_simctl() {
        let args = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let set = Path::new("/x/Devices");
        let is = |line| asks(&args(line), set, &["clone"]);
        assert!(is("/bin/simctl --set /x/Devices clone A Chasm 01"));
        assert!(!is("/bin/simctl --set /x/Devices boot clone"));
        assert!(!is("/bin/simctl --set /y/Devices clone A B"));
        assert!(!is("/bin/simctl clone A B"));
        let adds = |line| asks(&args(line), set, &["addmedia", "A"]);
        assert!(adds("/bin/simctl --set /x/Devices addmedia A /a.png"));
        assert!(!adds("/bin/simctl --set /x/Devices addmedia B A"));
    }

    #[test]
    fn a_half_made_copy_is_seen_on_the_disk() {
        let set = tempfile::tempdir().unwrap();
        let sims = Simctl::new(set.path().to_owned());
        let home = set.path().join("9A09A748-1872-4FB0-96AE-35368AA32DC4");
        fs::create_dir(set.path().join("other")).unwrap();
        fs::create_dir(&home).unwrap();
        assert!(sims.is_copying());
        fs::write(home.join("device.plist"), "").unwrap();
        assert!(!sims.is_copying());
    }

    #[test]
    fn only_a_crash_of_the_service_is_one() {
        assert!(is_service_crash(
            "SimLaunchHost.arm64-2026-12-23-223828.ips"
        ));
        // A report of high use, not a crash.
        assert!(!is_service_crash(
            "com.apple.CoreSimulator.CoreSimulatorService_2026-12-23-215123_Mac.diag"
        ));
        assert!(!is_service_crash("Simulator-2026-12-23-223828.ips"));
    }

    fn app(kind: &str, path: &str, data: Option<&str>, group: Option<&str>) -> App {
        App {
            application_type: kind.into(),
            path: Some(path.into()),
            data_container: data.map(Into::into),
            group_containers: group
                .map(|g| ("group.a".to_owned(), Value::String(g.into())))
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn an_app_that_reaches_outside_its_simulator_is_found() {
        let home = Path::new("/no such/set/CLONE");
        let own = "/no such/set/CLONE/data/Containers/Bundle/Application/1/A.app";
        let good = app(
            "User",
            own,
            Some("file:///no%20such/set/CLONE/data/Containers/Data/Application/2/"),
            Some("file:///no%20such/set/CLONE/data/Containers/Shared/AppGroup/3/"),
        );
        let system = app("System", "/runtime/Reminders.app", None, None);
        let apps = BTreeMap::from([("a".to_owned(), good), ("s".to_owned(), system)]);
        let on_disk = [PathBuf::from(own)];
        assert_eq!(contained(&apps, home, &on_disk), Containment::default());

        for (bundle, data, group) in [
            ("/no such/set/BASE/A.app", None, None),
            (own, Some("file:///no%20such/set/BASE/data/"), None),
            (own, None, Some("file:///no%20such/set/BASE/data/")),
            // A name that merely starts the same.
            (own, Some("/no such/set/CLONE-2/data"), None),
        ] {
            let apps = BTreeMap::from([("a".to_owned(), app("User", bundle, data, group))]);
            let found = contained(&apps, home, &[]);
            assert_eq!(found.outside.len(), 1, "{bundle} {data:?} {group:?}");
        }
        // A system app's data is the device's own as well.
        let system = app(
            "System",
            "/runtime/R.app",
            Some("/no such/set/BASE/d"),
            None,
        );
        let apps = BTreeMap::from([("s".to_owned(), system)]);
        assert_eq!(contained(&apps, home, &[]).outside.len(), 1);
    }

    #[test]
    fn an_app_the_system_has_yet_to_list_is_counted() {
        let on_disk = [PathBuf::from("/set/CLONE/data/Containers/A.app")];
        let found = contained(&BTreeMap::new(), Path::new("/set/CLONE"), &on_disk);
        assert_eq!(found.unlisted, 1);
    }

    #[test]
    fn a_booted_simulator_is_known_by_its_launchd() {
        let args = |plist: &str| vec!["launchd_sim".to_owned(), plist.to_owned()];
        let booted = "/Users/u/Library/Application Support/chasm/stable/device-set/\
                      AB-1/data/var/run/launchd_bootstrap.plist";
        assert_eq!(booted_by(&args(booted)).as_deref(), Some("AB-1"));
        assert_eq!(booted_by(&args("/tmp/launchd_bootstrap.plist")), None);
        assert_eq!(booted_by(&["zsh".to_owned(), booted.to_owned()]), None);
        assert_eq!(booted_by(&[]), None);
    }

    #[test]
    fn what_simctl_fails_with_is_told_apart() {
        let full = "An error was encountered processing the command (domain=NSPOSIXErrorDomain, \
                    code=28):\nNo space left on device";
        assert_eq!(classify(full, "be cloned"), SimError::DiskFull);
        assert_eq!(classify("Invalid device: AB-1", "boot"), SimError::Gone);
        let other = "An error was encountered processing the command (domain=X, code=405):\n\
                     Unable to clone a device in current state: Booted\n";
        assert_eq!(
            classify(other, "be cloned"),
            SimError::Failed(
                "the simulator couldn't be cloned: \
                 Unable to clone a device in current state: Booted"
                    .into()
            )
        );
    }

    #[test]
    fn runtimes_are_the_available_ios_ones_oldest_first() {
        let json = br#"{"runtimes":[
            {"name":"iOS 27.3","identifier":"r.27-3","version":"27.3","platform":"iOS","isAvailable":true,
             "supportedDeviceTypes":[{"name":"iPhone 17","identifier":"t.17","productFamily":"iPhone"}]},
            {"name":"watchOS 27.3","identifier":"w","version":"27.3","platform":"watchOS","isAvailable":true},
            {"name":"iOS 18.6","identifier":"r.18-6","version":"18.6","platform":"iOS","isAvailable":false},
            {"name":"iOS 26.10","identifier":"r.26-10","version":"26.10","platform":"iOS","isAvailable":true},
            {"name":"iOS 26.5","identifier":"r.26-5","version":"26.5","platform":"iOS","isAvailable":true}]}"#;
        let found = runtimes_in(json).unwrap();
        let names: Vec<_> = found.iter().map(|r| r.system.name.as_str()).collect();
        assert_eq!(names, ["iOS 26.5", "iOS 26.10", "iOS 27.3"]);
        assert_eq!(found[2].models[0].name, "iPhone 17");
    }

    #[test]
    fn a_library_is_settled_only_where_it_lists_each_photo() {
        let dir = tempfile::tempdir().unwrap();
        let sims = Simctl::new(dir.path().to_owned());
        let media = dir.path().join("A/data/Media");
        let begun = media.join("PhotoData/Caches/ClientServerTransactions/B");
        let photos = media.join("DCIM/100APPLE");
        fs::create_dir_all(&photos).unwrap();
        fs::create_dir_all(&begun).unwrap();
        let library = sims.library("A");
        let db = Connection::open(&library).unwrap();
        db.execute_batch(
            "CREATE TABLE ZASSET (ZDIRECTORY TEXT, ZFILENAME TEXT);
             CREATE TABLE ZGLOBALKEYVALUE (ZKEY TEXT, ZINTEGERVALUE INTEGER);
             INSERT INTO ZASSET VALUES ('DCIM/100APPLE', 'IMG_0001.HEIC');
             INSERT INTO ZGLOBALKEYVALUE VALUES ('ImportedFileSystemAssets', -1);",
        )
        .unwrap();
        for name in ["IMG_0001.HEIC", "IMG_0001.MOV", "IMG_0002.PNG"] {
            fs::write(photos.join(name), "").unwrap();
        }
        let settled = || {
            sims.settle_photos("A").unwrap();
            (scanned(&library), begun.exists())
        };
        assert_eq!(settled(), (Some(-1), true));
        fs::remove_file(photos.join("IMG_0002.PNG")).unwrap();
        assert_eq!(settled(), (Some(1), false));
        // Shut down in the middle of something since.
        fs::create_dir_all(&begun).unwrap();
        assert_eq!(settled(), (Some(1), false));
    }

    #[test]
    fn only_a_whole_id_is_one() {
        assert!(is_id("86385C2E-957D-477B-A749-391079DFB109"));
        for text in [
            "",
            ".",
            "86385C2E-957D-477B-A749-391079DFB10",
            "../../../../../../../../../../../../x",
        ] {
            assert!(!is_id(text), "{text:?}");
        }
    }

    #[cfg(target_os = "macos")]
    struct Quiet;
    #[cfg(target_os = "macos")]
    impl Watch for Quiet {
        fn stopped(&self) -> bool {
            false
        }
        fn says(&self, _: &str) {}
    }
    /// A simulator that goes once this is dropped.
    #[cfg(target_os = "macos")]
    struct Made<'a>(&'a Simctl, String);
    #[cfg(target_os = "macos")]
    impl Drop for Made<'_> {
        fn drop(&mut self) {
            let _ = self.0.shutdown(&self.1);
            let _ = self.0.delete(&self.1);
        }
    }

    /// On a real simulator, which it makes and deletes. Run it with the
    /// system's version in `CHASM_LIVE_IOS` and an app bundle that writes
    /// where it can in `CHASM_LIVE_APP`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "boots real simulators"]
    fn live_a_detached_clone_leaves_its_base_alone() {
        fn files(home: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
            let mut found = BTreeMap::new();
            let mut dirs = vec![home.to_owned()];
            while let Some(dir) = dirs.pop() {
                for entry in fs::read_dir(dir).unwrap().flatten() {
                    let about = entry.metadata().unwrap();
                    if about.is_dir() {
                        dirs.push(entry.path());
                    }
                    found.insert(entry.path(), (about.len(), about.modified().unwrap()));
                }
            }
            found
        }
        let ios = std::env::var("CHASM_LIVE_IOS").expect("such as 27.3");
        let app = PathBuf::from(std::env::var("CHASM_LIVE_APP").expect("an app bundle"));
        let limit = Duration::from_secs(900);
        let dir = tempfile::tempdir_in("/private/var/tmp").unwrap();
        let sims = Simctl::new(dir.path().join("set"));
        let system = format!(
            "com.apple.CoreSimulator.SimRuntime.iOS-{}",
            ios.replace('.', "-")
        );
        let model = "com.apple.CoreSimulator.SimDeviceType.iPhone-17";
        let name = |what: &str| format!("Chasm live test {what}");
        let base = Made(&sims, sims.create(&name("base"), model, &system).unwrap());
        sims.boot(&base.1, limit, &Quiet).unwrap();
        sims.configure(&base.1).unwrap();
        let bundle = sims.install(&base.1, &app).unwrap();
        sims.shutdown(&base.1).unwrap();

        // Open, so that detaching alone has to keep the clone away.
        let open = || detach::seal(&sims.device(&base.1), false).unwrap();
        let logs = logs(&base.1).unwrap();
        let all = || (files(&sims.device(&base.1)), files(&logs));

        let plain = Made(&sims, sims.clone_of(&base.1, &name("plain")).unwrap());
        assert!(fs::read_dir(sims.device(&base.1).join("data")).is_err());
        sims.boot(&plain.1, limit, &Quiet).unwrap();
        let found = sims.containment(&plain.1).unwrap();
        eprintln!("a plain clone: {found:#?}");
        assert!(!found.strays.is_empty() && !found.outside.is_empty());
        drop(plain);

        let clone = Made(&sims, sims.clone_of(&base.1, &name("clone")).unwrap());
        open();
        let begun = Instant::now();
        sims.detach(&clone.1, &base.1).unwrap();
        eprintln!("detached in {:?}", begun.elapsed());
        let before = all();
        let begun = Instant::now();
        sims.boot(&clone.1, limit, &Quiet).unwrap();
        eprintln!("booted in {:?}", begun.elapsed());
        let begun = Instant::now();
        let found = sims.containment(&clone.1).unwrap();
        eprintln!("checked in {:?}", begun.elapsed());
        assert_eq!((&found.outside[..], &found.strays[..]), (&[][..], &[][..]));
        sims.launch(&clone.1, &bundle, &[], &BTreeMap::new(), None)
            .unwrap();
        for url in ["https://example.com", "App-prefs:", "photos-redirect://"] {
            let _ = sims.run("open a page", ["openurl", &clone.1, url]);
            std::thread::sleep(Duration::from_secs(3));
        }
        let found = sims.containment(&clone.1).unwrap();
        assert_eq!((&found.outside[..], &found.strays[..]), (&[][..], &[][..]));
        assert!(before == all(), "the base changed");
    }

    #[cfg(target_os = "macos")]
    fn live_booted(sims: &Simctl) -> Made<'_> {
        let ios = std::env::var("CHASM_LIVE_IOS").expect("such as 27.3");
        let system = ios.replace('.', "-");
        let system = format!("com.apple.CoreSimulator.SimRuntime.iOS-{system}");
        let model = "com.apple.CoreSimulator.SimDeviceType.iPhone-17";
        let made = Made(
            sims,
            sims.create("Chasm live test", model, &system).unwrap(),
        );
        let limit = Duration::from_secs(900);
        sims.boot(&made.1, limit, &Quiet).unwrap();
        made
    }

    /// Run it with the system's version in `CHASM_LIVE_IOS`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "boots real simulators"]
    fn live_an_app_of_the_system_is_told_apart_on_two_simulators() {
        let dir = tempfile::tempdir_in("/private/var/tmp").unwrap();
        let sims = Simctl::new(dir.path().join("set"));
        let (one, other) = std::thread::scope(|scope| {
            let other = scope.spawn(|| live_booted(&sims));
            (live_booted(&sims), other.join().unwrap())
        });
        let safari = "com.apple.mobilesafari";
        let app = sims.system_app(&one.1, safari).unwrap().unwrap();
        let ran = [&one, &other].map(|on| {
            let none = BTreeMap::new();
            sims.launch(&on.1, safari, &[], &none, None).unwrap()
        });
        let runs = || [&one, &other].map(|on| sims.pid_at(&on.1, safari, &app));
        assert_eq!(runs(), ran.map(Some));
        sims.quit(&one.1, safari).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while runs()[0].is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(runs(), [None, Some(ran[1])]);
    }

    /// Run it with the system's version in `CHASM_LIVE_IOS` and a photo in
    /// `CHASM_LIVE_PHOTO`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "boots real simulators"]
    fn live_a_library_made_ready_lists_each_photo_once() {
        let dir = tempfile::tempdir_in("/private/var/tmp").unwrap();
        let sims = Simctl::new(dir.path().join("set"));
        let photo = PathBuf::from(std::env::var("CHASM_LIVE_PHOTO").expect("a photo"));
        let on = live_booted(&sims);
        let begun = Instant::now();
        sims.renew_photos(&on.1, &Quiet).unwrap();
        eprintln!("renewed in {:?}", begun.elapsed());
        sims.shutdown(&on.1).unwrap();
        sims.settle_photos(&on.1).unwrap();
        // Some that come with the system. A system that looks through its
        // files as it first boots has them twice by now.
        let samples: Vec<_> = (1..6).map(|n| format!("IMG_000{n}.JPG")).collect();
        let had = sims.photos(&on.1, &samples);
        assert!(had.is_some());
        let limit = Duration::from_secs(900);
        let mut names = Vec::new();
        for round in 0..2 {
            sims.boot(&on.1, limit, &Quiet).unwrap();
            for at in 0..3 {
                let name = format!("photo{round}{at}.{}", ext(&photo));
                fs::copy(&photo, dir.path().join(&name)).unwrap();
                sims.add_photos(&on.1, &[dir.path().join(&name)]).unwrap();
                names.push(name);
                // iOS looks through the files some seconds later.
                std::thread::sleep(Duration::from_secs(4));
            }
            sims.shutdown(&on.1).unwrap();
        }
        assert_eq!(sims.photos(&on.1, &samples), had);
        assert_eq!(sims.photos(&on.1, &names), Some(vec![1; names.len()]));
    }

    /// On one that is shut down as soon as it has booted, with its library as
    /// it came, half renewed or about to be scanned. Run it with
    /// the system's version in `CHASM_LIVE_IOS` and a photo in
    /// `CHASM_LIVE_PHOTO`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "boots real simulators"]
    fn live_photos_wait_for_a_library_that_is_still_to_be_scanned() {
        let dir = tempfile::tempdir_in("/private/var/tmp").unwrap();
        let sims = Simctl::new(dir.path().join("set"));
        let photo = PathBuf::from(std::env::var("CHASM_LIVE_PHOTO").expect("a photo"));
        let on = live_booted(&sims);
        sims.shutdown(&on.1).unwrap();
        eprintln!("the base says {:?}", scanned(&sims.library(&on.1)));
        let limit = Duration::from_secs(900);
        let mut names = Vec::new();
        for round in 0..2 {
            sims.settle_photos(&on.1).unwrap();
            sims.boot(&on.1, limit, &Quiet).unwrap();
            let begun = Instant::now();
            sims.await_photos(&on.1, &Quiet).unwrap();
            eprintln!("waited {:?}", begun.elapsed());
            for at in 0..3 {
                let name = format!("photo{round}{at}.{}", ext(&photo));
                fs::copy(&photo, dir.path().join(&name)).unwrap();
                sims.add_photos(&on.1, &[dir.path().join(&name)]).unwrap();
                names.push(name);
                // iOS would look through the files some seconds later.
                std::thread::sleep(Duration::from_secs(4));
            }
            sims.shutdown(&on.1).unwrap();
        }
        assert_eq!(sims.photos(&on.1, &names), Some(vec![1; names.len()]));
    }

    #[cfg(target_os = "macos")]
    fn ext(file: &Path) -> &str {
        file.extension().and_then(|e| e.to_str()).unwrap()
    }

    /// Run it with the system's version in `CHASM_LIVE_IOS` and a photo in
    /// `CHASM_LIVE_PHOTO`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "boots real simulators"]
    fn live_a_photo_beside_one_that_is_broken_is_soon_in_the_library() {
        let dir = tempfile::tempdir_in("/private/var/tmp").unwrap();
        let sims = Simctl::new(dir.path().join("set"));
        let photo = PathBuf::from(std::env::var("CHASM_LIVE_PHOTO").expect("a photo"));
        let on = live_booted(&sims);
        for round in 0..3 {
            let good = dir.path().join(format!("good{round}.jpg"));
            let broken = dir.path().join(format!("broken{round}.jpg"));
            fs::copy(&photo, &good).unwrap();
            fs::write(&broken, "no photo").unwrap();
            let names = [&good, &broken].map(|f| f.file_name().unwrap().to_string_lossy().into());
            let added = sims.add_photos(&on.1, &[good, broken]);
            let begun = Instant::now();
            eprintln!("round {round}: {added:?}");
            assert!(added.is_err());
            let came = || {
                sims.photos(&on.1, &names)
                    .is_some_and(|came| came == [1, 0])
            };
            while !came() && begun.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(20));
            }
            eprintln!("in the library after {:?}", begun.elapsed());
            assert!(came());
        }
    }
}
