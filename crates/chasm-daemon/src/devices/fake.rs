//! Simulators that don't exist, for tests and demos. They follow the rules
//! of the real ones that matter to chasmd: a booted simulator can't be
//! cloned, a clone's apps keep to the disk of what it was cloned from until
//! it is detached, and what a caller didn't wait for happens all the same.
//!
//! With a file to keep them in they outlive the process, as the real ones
//! do.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use chasm_device_protocol::AppOutput;
use chasm_protocol::{
    DEVICE_SERVICES, DEVICE_TEXT_SIZE, DeviceAppearance, DeviceData, DeviceLocation,
    DevicePermission, DevicePermissionIs,
};
use chasm_run::sample::Pressure;
use serde::{Deserialize, Serialize};

use super::memory::Room;
use super::sim::{Containment, Kind, Power, Runtime, Sim, SimError, Simulators, Watch};
use super::slim::Profile;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct FakeSim {
    pub name: String,
    pub udid: String,
    /// The number of its boot, while it is booted.
    pub boot: Option<u64>,
    /// Installed apps, with the simulator whose disk each keeps its data on.
    pub apps: BTreeMap<String, String>,
    /// The profile it boots with.
    #[serde(default)]
    pub services: String,
    /// What its apps wrote on its disk.
    pub written: Vec<String>,
    /// The one it is a copy of, until all of it is copied.
    #[serde(default)]
    pub copied_from: Option<String>,
    #[serde(default)]
    pub dark: bool,
    #[serde(default)]
    pub text_size: Option<String>,
    /// Forgotten as it shuts down.
    #[serde(default)]
    pub location: Option<DeviceLocation>,
    /// What each app may do, by the service and the app.
    #[serde(default)]
    pub permissions: BTreeMap<String, DevicePermission>,
    /// The apps that were ended since they were launched.
    #[serde(default)]
    pub ended: BTreeSet<String>,
    #[serde(default)]
    pub photos: Vec<String>,
    /// Set by an import, for the library to be found unreadable once.
    #[serde(default)]
    pub library_busy: bool,
}

type Then = Arc<dyn Fn(&Fake) -> Result<(), SimError> + Send + Sync>;

/// What happens to the next call of an operation.
#[derive(Clone)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum Fault {
    /// It fails with nothing done.
    Fail(SimError),
    /// It does its work, then this decides what the caller is told.
    After(Then),
    /// It never ends, until it is told to stop or runs out of time.
    Hang,
}

#[derive(Default, Serialize, Deserialize)]
struct World {
    sims: Vec<FakeSim>,
    made: u64,
    boots: u64,
    /// Booted simulators outside the set.
    elsewhere: Vec<String>,
    #[serde(skip)]
    faults: HashMap<&'static str, Vec<Fault>>,
    /// The operations that fail each time, and how.
    #[serde(skip)]
    failing: HashMap<&'static str, SimError>,
    #[serde(skip)]
    calls: Vec<String>,
    #[serde(skip)]
    crashed: Option<SystemTime>,
    #[serde(skip)]
    pressure: Option<Pressure>,
    #[serde(skip)]
    room: Option<Room>,
    /// What each booted simulator takes.
    #[serde(skip)]
    each: u64,
    #[serde(skip)]
    free: Option<u64>,
    /// Clones keep to their base's disk whatever is done.
    #[serde(skip)]
    leaky: bool,
    /// The most that were booted at once in the set.
    #[serde(skip)]
    most: usize,
    /// The copy being made goes on after its call has returned, until it is
    /// told to end.
    #[serde(skip)]
    lingers: bool,
    /// The simulators that an earlier chasmd's photos still go to.
    #[serde(skip)]
    adding: BTreeSet<String>,
    /// What was done to a simulator being copied.
    #[serde(skip)]
    broken: Vec<String>,
}

pub(crate) struct Fake {
    set: PathBuf,
    /// How long a boot takes.
    boot_time: Duration,
    keep: Option<PathBuf>,
    world: Mutex<World>,
}

impl Fake {
    #[cfg(test)]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            set: "/fake/device-set".into(),
            boot_time: Duration::ZERO,
            keep: None,
            world: Mutex::default(),
        })
    }

    /// Those kept in a file in `dir`, which take a moment to boot.
    pub fn kept_in(dir: &Path) -> Self {
        let keep = dir.join("fake-devices.json");
        let world = (fs::read(&keep).ok()).and_then(|t| serde_json::from_slice(&t).ok());
        Self {
            set: dir.join("device-set"),
            boot_time: crate::test_time::or_env(
                "CHASM_TEST_DEVICE_BOOT_MS",
                Duration::from_secs(2),
            ),
            keep: Some(keep),
            world: Mutex::new(world.unwrap_or_default()),
        }
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self) {
        if let Some(keep) = &self.keep
            && let Ok(text) = serde_json::to_vec(&*self.world())
        {
            let _ = fs::write(keep, text);
        }
    }

    /// Notes the call and what is to go wrong with it. `Ok` holds what
    /// decides the answer once the work is done.
    fn call(&self, op: &'static str, of: &str) -> Result<Option<Then>, SimError> {
        let fault = {
            let mut w = self.world();
            w.calls.push(format!("{op} {of}"));
            let faults = w.faults.entry(op).or_default();
            let next = (!faults.is_empty()).then(|| faults.remove(0));
            next.or_else(|| w.failing.get(op).cloned().map(Fault::Fail))
        };
        match fault {
            None => Ok(None),
            Some(Fault::Fail(e)) => Err(e),
            Some(Fault::After(then)) => Ok(Some(then)),
            Some(Fault::Hang) => Err(SimError::TimedOut(op)),
        }
    }

    fn told(&self, then: Option<Then>) -> Result<(), SimError> {
        self.save();
        then.map_or(Ok(()), |then| then(self))
    }

    fn with<T>(&self, udid: &str, f: impl FnOnce(&mut FakeSim) -> T) -> Result<T, SimError> {
        let mut w = self.world();
        let sim = w.sims.iter_mut().find(|s| s.udid == udid);
        sim.map(f).ok_or(SimError::Gone)
    }

    /// Notes `op` on a simulator that has to be left alone, as it or a copy
    /// of it is being made.
    fn touches(&self, op: &str, udid: &str) {
        let mut w = self.world();
        let is = |s: &FakeSim| {
            let from = s.copied_from.as_deref();
            from == Some(udid) || (from.is_some() && s.udid == udid)
        };
        if w.sims.iter().any(is) {
            w.broken.push(format!("{op} {udid}"));
        }
    }

    fn add(&self, mut sim: FakeSim) -> String {
        let mut w = self.world();
        w.made += 1;
        sim.udid = format!("FAKE-{}", w.made);
        w.sims.push(sim);
        w.sims.last().expect("just added").udid.clone()
    }
}

#[cfg(test)]
impl Fake {
    pub fn fault(&self, op: &'static str, fault: Fault) {
        self.world().faults.entry(op).or_default().push(fault);
    }

    /// `op` fails with nothing done until it [`works`](Self::works) again.
    pub fn fails(&self, op: &'static str, why: SimError) {
        self.world().failing.insert(op, why);
    }

    pub fn works(&self, op: &'static str) {
        self.world().failing.remove(op);
    }

    pub fn after(
        &self,
        op: &'static str,
        then: impl Fn(&Fake) -> Result<(), SimError> + Send + Sync + 'static,
    ) {
        self.fault(op, Fault::After(Arc::new(then)));
    }

    pub fn sims(&self) -> Vec<FakeSim> {
        self.world().sims.clone()
    }

    pub fn broken(&self) -> Vec<String> {
        self.world().broken.clone()
    }

    /// The copy that is being made goes on after its call has returned, until
    /// [`Self::end_copies`].
    pub fn linger(&self) {
        self.world().lingers = true;
    }

    pub fn end_copies(&self) {
        let mut w = self.world();
        w.sims.iter_mut().for_each(|s| s.copied_from = None);
    }

    pub fn calls(&self) -> Vec<String> {
        self.world().calls.clone()
    }

    pub fn most_booted(&self) -> usize {
        self.world().most
    }

    /// Someone else makes a simulator in Chasm's set.
    pub fn stranger(&self, name: &str) -> String {
        self.add(FakeSim {
            name: name.into(),
            ..FakeSim::default()
        })
    }

    pub fn boot_elsewhere(&self, udids: &[&str]) {
        self.world().elsewhere = udids.iter().map(|u| u.to_string()).collect();
    }

    /// Photos of an earlier chasmd go to it, or no longer do.
    #[cfg(test)]
    pub fn keeps_adding(&self, udid: &str, still: bool) {
        let mut w = self.world();
        match still {
            true => w.adding.insert(udid.to_owned()),
            false => w.adding.remove(udid),
        };
    }

    pub fn delete_outside(&self, udid: &str) {
        self.world().sims.retain(|s| s.udid != udid);
    }

    pub fn shut_down_outside(&self, udid: &str) {
        self.with(udid, |s| s.boot = None).unwrap();
    }

    /// Shut down and booted again behind chasmd's back.
    pub fn reboot_outside(&self, udid: &str) {
        let boot = {
            let mut w = self.world();
            w.boots += 1;
            w.boots
        };
        self.with(udid, |s| s.boot = Some(boot)).unwrap();
    }

    /// Every simulator on the machine stops, with a report or without.
    pub fn crash(&self, reported: bool) {
        let mut w = self.world();
        w.elsewhere.clear();
        w.sims.iter_mut().for_each(|s| s.boot = None);
        if reported {
            w.crashed = Some(SystemTime::now());
        }
    }

    pub fn set_pressure(&self, pressure: Pressure) {
        self.world().pressure = Some(pressure);
    }

    /// The machine has `total` bytes of memory, of which `used` are taken
    /// without the set's simulators, and each of those takes `each`.
    pub fn set_memory(&self, total: u64, used: u64, each: u64) {
        let mut w = self.world();
        w.room = Some(Room { total, used });
        w.each = each;
    }

    pub fn set_free(&self, bytes: u64) {
        self.world().free = Some(bytes);
    }

    /// Takes a photo out of the libraries, as if it hadn't come in.
    pub fn lose_photo(&self, name: &str) {
        let mut w = self.world();
        (w.sims.iter_mut()).for_each(|s| s.photos.retain(|p| p != name));
    }

    /// A photo comes into the library of each that is booted.
    pub fn get_photo(&self, name: &str) {
        let mut w = self.world();
        let on = w.sims.iter_mut().filter(|s| s.boot.is_some());
        on.for_each(|s| s.photos.push(name.to_owned()));
    }

    pub fn set_leaky(&self) {
        self.world().leaky = true;
    }

    /// The app writes to where the system says its data is.
    pub fn app_writes(&self, udid: &str, bundle: &str, what: &str) {
        let home = self.with(udid, |s| s.apps[bundle].clone()).unwrap();
        self.with(&home, |s| s.written.push(what.into())).unwrap();
    }
}

impl Simulators for Fake {
    fn set(&self) -> &Path {
        &self.set
    }

    fn runtimes(&self) -> Result<Vec<Runtime>, SimError> {
        self.call("runtimes", "")?;
        let kind = |name: &str| Kind {
            name: name.into(),
            id: format!("id.{}", name.replace(' ', "-")),
        };
        let runtime = |system, models: &[&str]| Runtime {
            system: kind(system),
            models: models.iter().copied().map(kind).collect(),
        };
        Ok(vec![
            runtime("iOS 26.5", &["iPhone 17", "iPhone 16", "iPad Air"]),
            runtime("iOS 27.3", &["iPhone 18 Pro", "iPhone 18", "iPhone 17"]),
        ])
    }

    fn list(&self) -> Result<Vec<Sim>, SimError> {
        let then = self.call("list", "")?;
        let sims = (self.world().sims.iter())
            .filter(|s| s.copied_from.is_none())
            .map(|s| Sim {
                udid: s.udid.clone(),
                name: s.name.clone(),
                power: match s.boot {
                    Some(_) => Power::On,
                    None => Power::Off,
                },
            })
            .collect();
        then.map_or(Ok(()), |then| then(self))?;
        Ok(sims)
    }

    fn booted(&self) -> Result<HashMap<String, u64>, SimError> {
        self.call("booted", "")?;
        let w = self.world();
        let own = w
            .sims
            .iter()
            .filter_map(|s| Some((s.udid.clone(), s.boot?)));
        let others = w.elsewhere.iter().map(|u| (u.clone(), 1));
        Ok(own.chain(others).collect())
    }

    fn service_crashed_since(&self, time: SystemTime) -> bool {
        self.world().crashed.is_some_and(|at| at >= time)
    }

    fn create(&self, name: &str, _model: &str, _system: &str) -> Result<String, SimError> {
        let then = self.call("create", name)?;
        let udid = self.add(FakeSim {
            name: name.into(),
            ..FakeSim::default()
        });
        self.told(then).map(|()| udid)
    }

    fn clone_of(&self, udid: &str, name: &str) -> Result<String, SimError> {
        let then = self.call("clone", udid)?;
        let base = self.with(udid, |s| s.clone())?;
        if base.boot.is_some() {
            return Err(SimError::Failed("it is booted".into()));
        }
        let clone = self.add(FakeSim {
            name: name.into(),
            boot: None,
            copied_from: Some(udid.to_owned()),
            ..base.clone()
        });
        let told = self.told(then);
        if !std::mem::take(&mut self.world().lingers) {
            self.with(&clone, |s| s.copied_from = None)?;
        }
        told.map(|()| clone)
    }

    fn is_copying(&self) -> bool {
        let w = self.world();
        w.sims.iter().any(|s| s.copied_from.is_some())
    }

    fn boot(&self, udid: &str, limit: Duration, watch: &dyn Watch) -> Result<(), SimError> {
        let begun = Instant::now();
        let hang = {
            let mut w = self.world();
            let faults = w.faults.entry("boot").or_default();
            let hang = matches!(faults.first(), Some(Fault::Hang));
            if hang {
                faults.remove(0);
            }
            hang
        };
        let then = self.call("boot", udid)?;
        self.touches("boot", udid);
        watch.says("Waiting on System App");
        while hang || begun.elapsed() < self.boot_time {
            if watch.stopped() {
                return Err(SimError::Stopped);
            }
            if begun.elapsed() >= limit {
                return Err(SimError::TimedOut("boot"));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let boot = {
            let mut w = self.world();
            w.boots += 1;
            w.boots
        };
        self.with(udid, |s| s.boot.get_or_insert(boot).to_owned())?;
        let mut w = self.world();
        let on = w.sims.iter().filter(|s| s.boot.is_some()).count();
        w.most = w.most.max(on);
        drop(w);
        self.told(then)
    }

    fn shutdown(&self, udid: &str) -> Result<(), SimError> {
        let then = self.call("shutdown", udid)?;
        self.with(udid, |s| (s.boot, s.location) = (None, None))?;
        self.told(then)
    }

    fn delete(&self, udid: &str) -> Result<(), SimError> {
        let then = self.call("delete", udid)?;
        self.touches("delete", udid);
        if self.with(udid, |s| s.boot)?.is_some() {
            return Err(SimError::Failed("it is booted".into()));
        }
        self.world().sims.retain(|s| s.udid != udid);
        self.told(then)
    }

    fn detach(&self, udid: &str, _from: &str) -> Result<(), SimError> {
        let then = self.call("detach", udid)?;
        if !self.world().leaky {
            self.with(udid, |s| {
                s.apps.values_mut().for_each(|home| *home = udid.to_owned());
            })?;
        }
        self.told(then)
    }

    fn configure(&self, udid: &str) -> Result<(), SimError> {
        let then = self.call("configure", udid)?;
        self.told(then)
    }

    fn containment(&self, udid: &str) -> Result<Containment, SimError> {
        self.call("containment", udid)?;
        self.with(udid, |s| Containment {
            outside: (s.apps.iter())
                .filter(|(_, home)| *home != udid)
                .map(|(app, home)| (app.clone(), home.clone()))
                .collect(),
            strays: Vec::new(),
            unlisted: 0,
        })
    }

    fn set_services(&self, udid: &str, profile: &Profile) -> Result<(), SimError> {
        let then = self.call("services", udid)?;
        let done = self.with(udid, |s| {
            s.services = profile.to_string();
            s.boot.is_none()
        })?;
        if !done {
            return Err(SimError::Failed("it is booted".into()));
        }
        self.told(then)
    }

    fn memory(&self, _udid: &str) -> Result<u64, SimError> {
        Ok(self.world().each)
    }

    fn bundle(&self, app: &Path) -> Result<String, SimError> {
        let name = app.file_stem().unwrap_or_default().to_string_lossy();
        Ok(format!("test.{name}"))
    }

    fn install(&self, udid: &str, app: &Path) -> Result<String, SimError> {
        let then = self.call("install", udid)?;
        let bundle = self.bundle(app)?;
        self.with(udid, |s| s.apps.insert(bundle.clone(), udid.to_owned()))?;
        self.told(then).map(|()| bundle)
    }

    fn launch(
        &self,
        udid: &str,
        bundle: &str,
        _args: &[String],
        _env: &BTreeMap<String, String>,
        _output: Option<&AppOutput>,
    ) -> Result<u32, SimError> {
        let then = self.call("launch", udid)?;
        if !self.with(udid, |s| s.apps.contains_key(bundle))? {
            return Err(SimError::Failed(format!("no app {bundle} is installed")));
        }
        self.with(udid, |s| s.ended.remove(bundle))?;
        self.told(then).map(|()| 4242)
    }

    fn apps(&self, udid: &str) -> Vec<String> {
        let apps = self.with(udid, |s| s.apps.keys().cloned().collect());
        apps.unwrap_or_default()
    }

    fn app(&self, udid: &str, bundle: &str) -> Option<PathBuf> {
        let has = self.with(udid, |s| s.apps.contains_key(bundle)).ok()?;
        let name = bundle.strip_prefix("test.")?;
        has.then(|| PathBuf::from(format!("/build/{name}.app")))
    }

    fn pid_at(&self, udid: &str, bundle: &str, _app: &Path) -> Option<u32> {
        let ended = self.with(udid, |s| s.ended.contains(bundle));
        (ended == Ok(false)).then_some(1)
    }

    fn system_app(&self, _udid: &str, _bundle: &str) -> Result<Option<PathBuf>, SimError> {
        Ok(None)
    }

    fn name(&self, _udid: &str) -> Option<String> {
        None
    }

    fn open_url(&self, udid: &str, _url: &str) -> Result<(), SimError> {
        let then = self.call("openurl", udid)?;
        self.told(then)
    }

    fn appearance(&self, udid: &str) -> Result<DeviceAppearance, SimError> {
        self.call("appearance", udid)?;
        self.with(udid, |s| match s.dark {
            true => DeviceAppearance::Dark,
            false => DeviceAppearance::Light,
        })
    }

    fn set_appearance(&self, udid: &str, to: DeviceAppearance) -> Result<(), SimError> {
        let then = self.call("set-appearance", udid)?;
        self.with(udid, |s| s.dark = to == DeviceAppearance::Dark)?;
        self.told(then)
    }

    fn text_size(&self, udid: &str) -> Result<String, SimError> {
        self.call("text-size", udid)?;
        let size = self.with(udid, |s| s.text_size.clone())?;
        Ok(size.unwrap_or_else(|| DEVICE_TEXT_SIZE.to_owned()))
    }

    fn set_text_size(&self, udid: &str, to: &str) -> Result<(), SimError> {
        let then = self.call("set-text-size", udid)?;
        self.with(udid, |s| s.text_size = Some(to.to_owned()))?;
        self.told(then)
    }

    fn set_location(&self, udid: &str, to: Option<DeviceLocation>) -> Result<(), SimError> {
        let then = self.call("set-location", udid)?;
        self.with(udid, |s| s.location = to)?;
        self.told(then)
    }

    /// An app that is denied something is ended.
    fn set_permission(
        &self,
        udid: &str,
        service: &str,
        bundle: &str,
        to: DevicePermission,
    ) -> Result<(), SimError> {
        let then = self.call("set-permission", udid)?;
        self.with(udid, |s| {
            s.permissions.insert(format!("{service} {bundle}"), to);
            if to == DevicePermission::Deny {
                s.ended.insert(bundle.to_owned());
            }
        })?;
        self.told(then)
    }

    fn permissions(&self, udid: &str, bundle: &str) -> Vec<(&'static str, DevicePermissionIs)> {
        let is = |s: &mut FakeSim, service: &str| match s
            .permissions
            .get(&format!("{service} {bundle}"))
        {
            Some(DevicePermission::Allow) => DevicePermissionIs::Allowed,
            Some(DevicePermission::Deny) => DevicePermissionIs::Denied,
            Some(DevicePermission::Ask) | None => DevicePermissionIs::NotAsked,
        };
        let each = |s: &mut FakeSim| {
            let services = DEVICE_SERVICES.iter().filter(|(name, _)| *name != "all");
            services.map(|(name, _)| (*name, is(s, name))).collect()
        };
        self.with(udid, each).unwrap_or_default()
    }

    fn declares(&self, _app: &Path, keys: &[&str]) -> bool {
        !keys.contains(&"NSMotionUsageDescription")
    }

    fn opens(&self, app: &Path, scheme: &str) -> bool {
        let name = app.file_stem().unwrap_or_default();
        name.eq_ignore_ascii_case(scheme)
    }

    fn await_photos(&self, udid: &str, _: &dyn Watch) -> Result<(), SimError> {
        let then = self.call("await-photos", udid)?;
        self.told(then)
    }

    fn add_photos(&self, udid: &str, files: &[PathBuf]) -> Result<(), SimError> {
        let then = self.call("add-photos", udid)?;
        // One whose name says so isn't taken, as one that can't be decoded.
        let names = files.iter().filter_map(|f| f.file_name());
        let names = names.map(|name| name.to_string_lossy().into_owned());
        let taken: Vec<_> = names.filter(|name| !name.contains("broken")).collect();
        self.with(udid, |s| {
            s.photos.extend(taken);
            s.library_busy = true;
        })?;
        self.told(then)
    }

    fn is_adding(&self, udid: &str) -> bool {
        self.world().adding.contains(udid)
    }

    fn photos(&self, udid: &str, names: &[String]) -> Option<Vec<u64>> {
        self.call("photos", udid)
            .and_then(|then| self.told(then))
            .ok()?;
        let has = |s: &FakeSim, name| s.photos.iter().filter(|p| *p == name).count() as u64;
        let each = |s: &mut FakeSim| {
            let busy = std::mem::take(&mut s.library_busy);
            (!busy).then(|| names.iter().map(|name| has(s, name)).collect())
        };
        self.with(udid, each).ok().flatten()
    }

    fn quit(&self, udid: &str, bundle: &str) -> Result<(), SimError> {
        let then = self.call("quit", udid)?;
        self.with(udid, |s| s.ended.insert(bundle.to_owned()))?;
        self.told(then)
    }

    fn data(&self, udid: &str, bundle: &str) -> Result<Option<DeviceData>, SimError> {
        self.call("data", udid)?;
        let has = self.with(udid, |s| s.apps.contains_key(bundle))?;
        Ok(has.then(|| DeviceData {
            folder: format!("/fake/{udid}/data/{bundle}"),
            defaults: format!("defaults write {bundle}"),
            groups: BTreeMap::from([(
                "group.test".to_owned(),
                format!("/fake/{udid}/groups/test"),
            )]),
            running: false,
        }))
    }

    fn reset_app(&self, udid: &str, bundle: &str) -> Result<(), SimError> {
        let then = self.call("reset", udid)?;
        let had = self.with(udid, |s| {
            s.written.clear();
            s.apps.contains_key(bundle)
        })?;
        if !had {
            return Err(SimError::Failed(format!("no app {bundle} is installed")));
        }
        self.told(then)
    }

    fn put_back(&self, _udid: &str) {}

    fn free_bytes(&self) -> Option<u64> {
        Some(self.world().free.unwrap_or(1 << 40))
    }

    fn pressure(&self) -> Option<Pressure> {
        Some(self.world().pressure.unwrap_or(Pressure::Normal))
    }

    fn room(&self) -> Option<Room> {
        let w = self.world();
        let on = w.sims.iter().filter(|s| s.boot.is_some()).count() as u64;
        let mut room = w.room?;
        room.used += on * w.each;
        Some(room)
    }

    fn host(&self) -> String {
        "26.7.3".into()
    }
}
