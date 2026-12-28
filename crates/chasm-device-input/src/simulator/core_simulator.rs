//! CoreSimulator, the framework `simctl` is built on: finding a device,
//! looking up its services and starting processes in it.

use std::collections::HashSet;
use std::ffi::{CString, c_void};
use std::os::fd::{AsRawFd, BorrowedFd};
use std::path::{Path, PathBuf};

use block2::RcBlock;
use chasm_device_simulator::send::{self, Failure};
use chasm_device_simulator::{CoreSimulator, Error, screens};
use objc2::msg_send;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_foundation::{NSBundle, NSDictionary, NSNumber, NSSize, NSString};

use super::error::{Result, SimulatorError};
use crate::geometry::Size;

/// Whether a device runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Off,
    Booting,
    /// Its launchd runs. What can be done with it follows within seconds.
    On,
    ShuttingDown,
}

impl Power {
    /// From `SimDevice.state`.
    fn of(state: u64) -> Self {
        match state {
            2 => Power::Booting,
            3 => Power::On,
            4 => Power::ShuttingDown,
            _ => Power::Off,
        }
    }
}

/// A simulator device.
#[derive(Debug)]
pub(crate) struct SimDevice {
    device: Retained<AnyObject>,
    udid: String,
}

// SAFETY: SimDevice does its work on queues of its own and simctl, Xcode and
// idb use one from several threads.
unsafe impl Send for SimDevice {}
// SAFETY: as above.
unsafe impl Sync for SimDevice {}

/// A built-in screen of a device.
#[derive(Debug)]
pub(crate) struct Display(Retained<AnyObject>);

// SAFETY: a proxy that asks SimulatorKit, which does its work on queues of its
// own.
unsafe impl Send for Display {}
// SAFETY: as above.
unsafe impl Sync for Display {}

impl Display {
    /// How the interface is turned on it, as `UIInterfaceOrientation` numbers
    /// it.
    pub(crate) fn orientation(&self) -> Option<u32> {
        screens::orientation(&self.0)
    }
}

/// The developer directory `xcrun` would use.
pub fn developer_dir() -> Result<&'static Path> {
    chasm_device_simulator::developer_dir()
        .ok_or_else(|| SimulatorError::Unavailable("a selected Xcode".into()))
}

/// The apps and extensions that a device runs, as they are at one moment.
#[derive(Debug)]
pub struct Programs {
    /// The device's `launchd`, which starts all others.
    parent: i32,
    /// All that it had started, other processes included.
    before: HashSet<i32>,
}

impl Programs {
    /// Those of the device that runs `process`, an app.
    pub fn beside(process: i32) -> Option<Self> {
        // SAFETY: it is plain numbers, for which zeros are valid.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of_val(&info) as i32;
        let into = (&raw mut info).cast();
        // SAFETY: `info` is valid for writes of its size.
        let read = unsafe { libc::proc_pidinfo(process, libc::PROC_PIDTBSDINFO, 0, into, size) };
        let parent = i32::try_from(info.pbi_ppid).ok()?;
        (read == size && parent > 1).then(|| Self {
            parent,
            before: started_by(parent),
        })
    }

    /// Whether the device has started an app or an extension since, and still
    /// runs it.
    pub fn has_new(&self) -> bool {
        let is_program = |process: &i32| {
            executable(*process).is_some_and(|path| {
                let bundle = path.parent().and_then(Path::extension);
                bundle.is_some_and(|e| e == "app" || e == "appex")
            })
        };
        (started_by(self.parent).difference(&self.before)).any(is_program)
    }
}

/// The processes that `parent` has started and that still run.
fn started_by(parent: i32) -> HashSet<i32> {
    let mut found = vec![0i32; 4096];
    let size = size_of_val(found.as_slice()) as i32;
    // SAFETY: `found` is valid for writes of its size.
    let count = unsafe { libc::proc_listchildpids(parent, found.as_mut_ptr().cast(), size) };
    found.truncate(usize::try_from(count).unwrap_or(0));
    found.into_iter().filter(|p| *p > 0).collect()
}

fn executable(process: i32) -> Option<PathBuf> {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `path` is valid for writes of its length.
    let len = unsafe { libc::proc_pidpath(process, path.as_mut_ptr().cast(), path.len() as u32) };
    let path = std::str::from_utf8(path.get(..usize::try_from(len).ok()?)?).ok()?;
    (!path.is_empty()).then(|| path.into())
}

/// The identifier of the bundle whose executable `process` runs.
pub(crate) fn app(process: i32) -> Option<String> {
    let path = executable(process)?;
    let bundle = path.parent()?.to_str()?;
    autoreleasepool(|_| {
        let bundle = NSBundle::bundleWithPath(&NSString::from_str(bundle))?;
        Some(bundle.bundleIdentifier()?.to_string())
    })
}

impl From<Error> for SimulatorError {
    fn from(error: Error) -> Self {
        SimulatorError::Unavailable(match error {
            Error::Framework(_) => "CoreSimulator.framework".into(),
            Error::Class(class) => format!("CoreSimulator's {class}"),
            Error::Method { class, method } => format!("{class}'s {method}"),
            Error::Service(reason) => reason,
            // It is there, and may work the next time.
            Error::Raised { method, reason, .. } => {
                return SimulatorError::Refused(format!("{method}: {reason}"));
            }
        })
    }
}

impl SimDevice {
    /// Finds a device in the set at `set`, or in the user's default set.
    pub(crate) fn find(udid: &str, set: Option<&Path>) -> Result<Self> {
        let simulator = CoreSimulator::load()?;
        let device = simulator
            .device(developer_dir()?, set, udid)?
            .ok_or_else(|| SimulatorError::NoSuchDevice(udid.to_owned()))?;
        let found = Self {
            device,
            udid: udid.to_ascii_uppercase(),
        };
        // Nothing can be done with a device that doesn't tell.
        found.state()?;
        Ok(found)
    }

    pub(crate) fn udid(&self) -> &str {
        &self.udid
    }

    pub(crate) fn power(&self) -> Power {
        self.state().unwrap_or(Power::Off)
    }

    fn state(&self) -> Result<Power> {
        // SAFETY: `state` is SimDevice's, with this type.
        Ok(Power::of(unsafe {
            send::call(&self.device, c"state", [])
        }?))
    }

    /// The device's type, a `SimDeviceType`.
    fn kind(&self) -> Result<Retained<AnyObject>> {
        let kind = send::object(&self.device, c"deviceType")?;
        kind.ok_or_else(|| SimulatorError::Unavailable("the device's type".into()))
    }

    /// The names of its model and its system, empty if they aren't known.
    pub(crate) fn names(&self) -> (String, String) {
        // SimDeviceType and SimRuntime have it.
        let name = |of: Option<Retained<AnyObject>>| {
            of.and_then(|of| send::text(&of, c"name").ok().flatten())
                .unwrap_or_default()
        };
        let system = send::object(&self.device, c"runtime").ok().flatten();
        (name(self.kind().ok()), name(system))
    }

    pub(crate) fn require_booted(&self) -> Result<()> {
        let power = self.state()?;
        if power == Power::On {
            return Ok(());
        }
        let word = send::text(&self.device, c"stateString").ok().flatten();
        Err(SimulatorError::NotBooted {
            state: word.unwrap_or_else(|| format!("{power:?}")),
        })
    }

    /// The built-in screen of a device that has one. `None` for one with more,
    /// and while it isn't there.
    pub(crate) fn only_display(&self) -> Option<Display> {
        screens::load_kit(developer_dir().ok()?).ok()?;
        let is_built_in = |screen: &Retained<AnyObject>| {
            let properties = send::object(screen, screens::PROPERTIES).ok().flatten();
            properties.is_some_and(|p| screens::is_built_in(&p) == Ok(true))
        };
        let mut built_in = (screens::descriptors(&self.device).into_iter()).filter(is_built_in);
        let only = built_in.next()?;
        built_in.next().is_none().then_some(Display(only))
    }

    /// The main screen in points and its scale, as the device type has them.
    pub(crate) fn main_screen(&self) -> Result<(Size, f64)> {
        let kind = self.kind()?;
        // SAFETY: these are SimDeviceType's, with these types.
        let (pixels, scale) = unsafe {
            let pixels: NSSize = send::call(&kind, c"mainScreenSize", [])?;
            let scale: f32 = send::call(&kind, c"mainScreenScale", [])?;
            (pixels, f64::from(scale))
        };
        let size = Size {
            width: pixels.width / scale,
            height: pixels.height / scale,
        };
        Ok((size, scale))
    }

    /// A send right to a service in the device's bootstrap namespace, which
    /// the caller owns.
    pub(crate) fn lookup(&self, service: &str) -> Result<u32> {
        self.require_booted()?;
        let name = NSString::from_str(service);
        let failure = Failure::default();
        let arguments = [Retained::as_ptr(&name).cast(), failure.place()];
        // SAFETY: `lookup:error:` is SimDevice's, with these types.
        let port: u32 = unsafe { send::call(&self.device, c"lookup:error:", arguments) }?;
        if port == 0 {
            return Err(SimulatorError::Unavailable(format!(
                "{service}: {}",
                failure.reason()
            )));
        }
        Ok(port)
    }

    /// Starts the executable at `path` inside the device, with `stdio` as its
    /// stdin and stdout.
    pub(crate) fn spawn(&self, path: &Path, stdio: BorrowedFd<'_>) -> Result<()> {
        self.require_booted()?;
        let path = NSString::from_str(&path.to_string_lossy());
        let fd = NSNumber::new_i32(stdio.as_raw_fd());
        let options = NSDictionary::from_slices(
            &[
                &*NSString::from_str("stdin"),
                &*NSString::from_str("stdout"),
            ],
            &[&*fd, &*fd],
        );
        // CoreSimulator requires a handler. The socket's end says the same.
        let ended = RcBlock::new(|_status: i32| {});
        let failure = Failure::default();
        // SAFETY: the selector is SimDevice's, with these types. A null queue
        // stands for the default one.
        let pid: i32 = unsafe {
            send::call(
                &self.device,
                c"spawnWithPath:options:terminationQueue:terminationHandler:error:",
                [
                    Retained::as_ptr(&path).cast(),
                    Retained::as_ptr(&options).cast(),
                    std::ptr::null(),
                    RcBlock::as_ptr(&ended).cast(),
                    failure.place(),
                ],
            )
        }?;
        if pid <= 0 {
            return Err(SimulatorError::Refused(format!(
                "starting the helper: {}",
                failure.reason()
            )));
        }
        Ok(())
    }
}

/// The version of the CoreDevice framework, which its services require in a
/// request.
pub(crate) fn core_device_version() -> Result<String> {
    let path = NSString::from_str("/Library/Developer/PrivateFrameworks/CoreDevice.framework");
    let key = NSString::from_str("CFBundleVersion");
    autoreleasepool(|_| {
        let version = NSBundle::bundleWithPath(&path)?.objectForInfoDictionaryKey(&key)?;
        Some(version.downcast::<NSString>().ok()?.to_string())
    })
    .ok_or_else(|| SimulatorError::Unavailable("CoreDevice.framework".into()))
}

/// Serializes a property list the way IOKit's `IOCFUnserialize` reads it.
pub(crate) fn io_serialize(plist: &NSDictionary<NSString, AnyObject>) -> Option<Vec<u8>> {
    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOCFSerialize(object: *const c_void, options: usize) -> *mut AnyObject;
    }
    /// The binary format, which is the one the guest reads.
    const BINARY: usize = 1;
    // SAFETY: NSDictionary is toll-free bridged and the function returns an
    // owned CFData or null.
    let data =
        unsafe { Retained::from_raw(IOCFSerialize(std::ptr::from_ref(plist).cast(), BINARY))? };
    // SAFETY: CFData is toll-free bridged to NSData; the bytes live as long as
    // `data`.
    unsafe {
        let length: usize = msg_send![&*data, length];
        let bytes: *const c_void = msg_send![&*data, bytes];
        Some(std::slice::from_raw_parts(bytes.cast::<u8>(), length).to_vec())
    }
}

/// The address of a function in any loaded library.
pub(crate) fn symbol(name: &str) -> Result<*mut c_void> {
    let c_name = CString::new(name).expect("symbol names have no NUL");
    // SAFETY: a plain lookup.
    let address = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c_name.as_ptr()) };
    if address.is_null() {
        return Err(SimulatorError::Unavailable(name.to_owned()));
    }
    Ok(address)
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd;

    use objc2::runtime::AnyClass;

    use super::*;

    /// As if everything of `SimDevice`'s had another name.
    #[test]
    fn a_device_without_the_methods_ends_nothing() {
        ends_nothing(Retained::into_super(Retained::into_super(
            NSString::from_str("no device"),
        )));
    }

    /// As CoreSimulator's proxies are when what they stand for is gone: it
    /// raises an exception for every message, even for the question whether
    /// it has a method.
    #[test]
    fn a_device_that_raises_ends_nothing() {
        let class = AnyClass::get(c"NSProxy").unwrap();
        // SAFETY: a plain allocation, which the caller owns.
        let proxy = unsafe {
            let proxy: *mut AnyObject = msg_send![class, alloc];
            Retained::from_raw(proxy).unwrap()
        };
        ends_nothing(proxy);
    }

    #[test]
    fn an_exception_isnt_a_missing_service() {
        let raised = Error::Raised {
            class: "SimDevice".into(),
            method: "lookup:error:",
            reason: "why".into(),
        };
        let refused = SimulatorError::Refused("lookup:error:: why".into());
        assert_eq!(SimulatorError::from(raised), refused);
    }

    fn ends_nothing(device: Retained<AnyObject>) {
        let device = SimDevice {
            device,
            udid: "U".into(),
        };
        let unavailable =
            |result: Result<()>| matches!(result, Err(SimulatorError::Unavailable(_)));
        assert_eq!(device.power(), Power::Off);
        assert_eq!(device.names(), (String::new(), String::new()));
        assert!(unavailable(device.main_screen().map(drop)));
        assert!(unavailable(device.require_booted()));
        assert!(unavailable(device.lookup("service").map(drop)));
        assert!(unavailable(
            device.spawn(Path::new("/none"), std::io::stdin().as_fd())
        ));
    }
}
