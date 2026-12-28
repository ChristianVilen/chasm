//! What chasmd needs of the system's simulators, behind a trait so that
//! races and failures can be scripted ([`super::fake`]). The real one is
//! [`super::simctl`].

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chasm_device_protocol::AppOutput;
use chasm_protocol::{
    DeviceAppearance, DeviceData, DeviceLocation, DevicePermission, DevicePermissionIs,
    DeviceProblem,
};

use super::memory::Room;
use super::slim::Profile;

/// A simulator in Chasm's device set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Sim {
    pub udid: String,
    pub name: String,
    pub power: Power,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Power {
    Off,
    On,
    /// Being made, booting or shutting down.
    Changing,
}

/// A model of device or a version of the system, by its name and the ID
/// the system knows it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Kind {
    pub name: String,
    pub id: String,
}

/// A system version and the models it runs on, the newest last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Runtime {
    pub system: Kind,
    pub models: Vec<Kind>,
}

/// Why a simulator operation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SimError {
    /// No Xcode, or none with simulators.
    NoXcode(String),
    /// The simulator doesn't exist.
    Gone,
    DiskFull,
    /// It didn't finish in time.
    TimedOut(&'static str),
    /// [`Watch::stopped`] said to stop.
    Stopped,
    Failed(String),
    /// It can't be done, for a reason that is told in Chasm's own words.
    Refused(String),
    /// A part of it was done.
    Half(String),
}

impl SimError {
    pub fn problem(&self) -> DeviceProblem {
        let mut detail = String::new();
        let (message, hint) = match self {
            SimError::NoXcode(e) => {
                detail.clone_from(e);
                (
                    "Chasm needs Xcode for its devices".to_owned(),
                    "Install Xcode and open it once, then try again",
                )
            }
            SimError::Gone => (
                "the simulator was deleted outside Chasm".to_owned(),
                "Open the device again to get a new one",
            ),
            SimError::DiskFull => (
                "the disk is too full for another simulator".to_owned(),
                "Free some space, then open it again",
            ),
            SimError::TimedOut(what) => (
                // What is done to it is passive: `be cloned`.
                match what.strip_prefix("be ") {
                    Some(done) => format!("the simulator wasn't {done} in time"),
                    None => format!("the simulator didn't {what} in time"),
                },
                "The Mac may be too busy; try again when it is quieter",
            ),
            SimError::Stopped => ("stopped".to_owned(), ""),
            SimError::Failed(e) | SimError::Refused(e) | SimError::Half(e) => (e.clone(), ""),
        };
        DeviceProblem {
            message,
            hint: hint.to_owned(),
            detail,
            start_over: false,
        }
    }
}

/// Follows an operation that takes long.
pub(crate) trait Watch {
    /// Whether to give it up.
    fn stopped(&self) -> bool;
    /// What the system says it is doing.
    fn says(&self, what: &str);
}

/// What a booted simulator has to do with any other.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Containment {
    /// Apps whose bundle, data or shared data are outside the simulator's
    /// own directory, with where they are.
    pub outside: Vec<(String, String)>,
    /// Files of other simulators that its processes have open or that links
    /// on its disk lead to.
    pub strays: Vec<PathBuf>,
    /// Apps on the simulator's disk that the system doesn't list yet.
    pub unlisted: usize,
}

/// Simulators, all in the one device set that is Chasm's own. Nothing here
/// can name a simulator in another set.
pub(crate) trait Simulators: Send + Sync {
    /// The path of the device set, for people and tools.
    fn set(&self) -> &Path;
    /// The systems there are with the models each runs, oldest first.
    fn runtimes(&self) -> Result<Vec<Runtime>, SimError>;
    /// The simulators in the set.
    fn list(&self) -> Result<Vec<Sim>, SimError>;
    /// The IDs of the simulators booted on the machine, whatever set they
    /// are in, each with a number that differs from one boot to the next.
    fn booted(&self) -> Result<HashMap<String, u64>, SimError>;
    /// Whether the service every simulator depends on crashed after `time`.
    /// The report of a crash comes some seconds after it.
    fn service_crashed_since(&self, time: SystemTime) -> bool;

    fn create(&self, name: &str, model: &str, system: &str) -> Result<String, SimError>;
    /// Clones a simulator that is shut down. The clone's processes would
    /// follow paths into that one: [`detach`](Self::detach) it before it
    /// boots.
    fn clone_of(&self, udid: &str, name: &str) -> Result<String, SimError>;
    /// Whether any simulator in the set is being copied, asked for by this
    /// process or not. [`list`](Self::list) leaves the copy out until it is
    /// whole.
    fn is_copying(&self) -> bool;
    /// Boots it and waits until apps can run. Does nothing more for one
    /// that is booted.
    fn boot(&self, udid: &str, limit: Duration, watch: &dyn Watch) -> Result<(), SimError>;
    /// Does nothing for one that is shut down.
    fn shutdown(&self, udid: &str) -> Result<(), SimError>;
    fn delete(&self, udid: &str) -> Result<(), SimError>;

    /// Has a clone that never booted keep to its own disk, and not to that
    /// of `from`, which it was cloned from.
    fn detach(&self, udid: &str, from: &str) -> Result<(), SimError>;
    /// Sets a booted base up for use without a person: no introductions,
    /// and no questions over the app.
    fn configure(&self, udid: &str) -> Result<(), SimError>;
    /// Takes the widgets off the home screen of a simulator that is shut
    /// down and has been booted before. Without the services that draw them
    /// they are blank.
    fn remove_widgets(&self, _udid: &str) -> Result<(), SimError> {
        Ok(())
    }
    /// Has a booted one renew its photo library, which iOS otherwise does
    /// with the first photo.
    fn renew_photos(&self, _udid: &str, _watch: &dyn Watch) -> Result<(), SimError> {
        Ok(())
    }
    /// Keeps iOS from looking through the files of a renewed library, on one
    /// that is shut down. It does so once, at any time after, and then lists
    /// each photo that is there twice. Does nothing where that isn't to come,
    /// or where a photo isn't listed yet, which it would list.
    fn settle_photos(&self, _udid: &str) -> Result<(), SimError> {
        Ok(())
    }
    /// Waits until iOS has renewed the photo library of a booted one and
    /// looked through its files, and has it begin where it hasn't. Photos
    /// that are added before are listed twice.
    fn await_photos(&self, _udid: &str, _watch: &dyn Watch) -> Result<(), SimError> {
        Ok(())
    }
    fn containment(&self, udid: &str) -> Result<Containment, SimError>;
    /// Has one that is shut down run with the services of `profile` from
    /// its next boot.
    fn set_services(&self, udid: &str, profile: &Profile) -> Result<(), SimError>;
    /// The physical memory a booted one takes, in bytes.
    fn memory(&self, udid: &str) -> Result<u64, SimError>;

    /// The ID of an app bundle.
    fn bundle(&self, app: &Path) -> Result<String, SimError>;
    /// Installs an app bundle and returns its ID.
    fn install(&self, udid: &str, app: &Path) -> Result<String, SimError>;
    /// Launches an app, ending the one that runs, and returns its pid. It
    /// prints to `output`.
    fn launch(
        &self,
        udid: &str,
        bundle: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        output: Option<&AppOutput>,
    ) -> Result<u32, SimError>;
    /// The apps that were installed on it.
    fn apps(&self, udid: &str) -> Vec<String>;
    /// Where the bundle of an app that was installed on it is.
    fn app(&self, udid: &str, bundle: &str) -> Option<PathBuf>;
    /// The process of an app that was installed on it.
    fn pid(&self, udid: &str, bundle: &str) -> Option<u32> {
        self.pid_at(udid, bundle, &self.app(udid, bundle)?)
    }
    /// The process of an app whose bundle is at `app`.
    fn pid_at(&self, udid: &str, bundle: &str, app: &Path) -> Option<u32>;
    /// Where the bundle of an app is that came with the system.
    fn system_app(&self, udid: &str, bundle: &str) -> Result<Option<PathBuf>, SimError>;
    /// What the simulator is called.
    fn name(&self, udid: &str) -> Option<String>;
    /// Has the system open a URL, in the app it belongs to.
    fn open_url(&self, udid: &str, url: &str) -> Result<(), SimError>;
    /// Whether a booted one is light or dark.
    fn appearance(&self, udid: &str) -> Result<DeviceAppearance, SimError>;
    fn set_appearance(&self, udid: &str, to: DeviceAppearance) -> Result<(), SimError>;
    /// The size of a booted one's text, by the system's name of it.
    fn text_size(&self, udid: &str) -> Result<String, SimError>;
    /// Sets the size of text to one that is known to be a size.
    fn set_text_size(&self, udid: &str, to: &str) -> Result<(), SimError>;
    /// Sets where a booted one says it is, which it forgets as it shuts down.
    fn set_location(&self, udid: &str, to: Option<DeviceLocation>) -> Result<(), SimError>;
    /// Allows or denies an app a service that is known to be one. The app may
    /// be ended for it.
    fn set_permission(
        &self,
        udid: &str,
        service: &str,
        bundle: &str,
        to: DevicePermission,
    ) -> Result<(), SimError>;
    /// How each service stands for an app, as the simulator has it recorded:
    /// one for each there is, but for `all`.
    fn permissions(&self, udid: &str, bundle: &str) -> Vec<(&'static str, DevicePermissionIs)>;
    /// Whether the app at `app` has any of `keys` in its `Info.plist`.
    fn declares(&self, app: &Path, keys: &[&str]) -> bool;
    /// Whether the app at `app` opens links of `scheme`.
    fn opens(&self, app: &Path, scheme: &str) -> bool;
    fn add_photos(&self, udid: &str, files: &[PathBuf]) -> Result<(), SimError>;
    /// Whether photos are being added to it, asked for by this process or
    /// not: what an earlier chasmd began goes on without it.
    fn is_adding(&self, udid: &str) -> bool;
    /// How many photos and videos in the library came from files of each of
    /// these names, if it can be read. iOS adds some of its own after a first
    /// boot.
    fn photos(&self, udid: &str, names: &[String]) -> Option<Vec<u64>>;
    /// Ends an app. An error if it doesn't run.
    fn quit(&self, udid: &str, bundle: &str) -> Result<(), SimError>;
    /// Where an app keeps its data, if it is installed and has any. Not
    /// whether it runs.
    fn data(&self, udid: &str, bundle: &str) -> Result<Option<DeviceData>, SimError>;
    /// Installs an app the simulator has anew, without its data.
    fn reset_app(&self, udid: &str, bundle: &str) -> Result<(), SimError>;
    /// Installs the apps that a reset which was cut off left out.
    fn put_back(&self, udid: &str);

    /// Bytes free on the set's volume.
    fn free_bytes(&self) -> Option<u64>;
    fn pressure(&self) -> Option<chasm_run::sample::Pressure>;
    fn room(&self) -> Option<Room>;
    /// The machine's version of macOS, such as `26.7.3`.
    fn host(&self) -> String;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_took_too_long_is_told_in_a_sentence() {
        let told = |what| SimError::TimedOut(what).problem().message;
        assert_eq!(told("be cloned"), "the simulator wasn't cloned in time");
        assert_eq!(told("boot"), "the simulator didn't boot in time");
    }
}
