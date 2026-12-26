//! CoreSimulator, the private framework `simctl` is built on, for the crates
//! that capture a simulator and that control it: loading it, finding a
//! device, and calling its methods so that neither one that another Xcode
//! lacks nor an exception ends the process.
#![cfg(target_os = "macos")]

pub mod screens;
pub mod send;

use std::ffi::{CStr, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::{NSArray, NSString};

use send::Failure;

const FRAMEWORK: &str =
    "/Library/Developer/PrivateFrameworks/CoreSimulator.framework/CoreSimulator";

const CONTEXT: &CStr = c"sharedServiceContextForDeveloperDir:error:";
const DEFAULT_SET: &CStr = c"defaultDeviceSetWithError:";
const SET_AT: &CStr = c"deviceSetWithPath:error:";
const DEVICES: &CStr = c"devices";
const UDID: &CStr = c"UDID";

/// Why CoreSimulator didn't do something.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("CoreSimulator didn't load: {0}")]
    Framework(String),
    #[error("CoreSimulator has no class {0}")]
    Class(&'static str),
    #[error("{class} has no method {method}")]
    Method { class: String, method: &'static str },
    #[error("{class} raised an exception in {method}: {reason}")]
    Raised {
        class: String,
        method: &'static str,
        reason: String,
    },
    #[error("CoreSimulator isn't available: {0}")]
    Service(String),
}

/// The loaded framework. It stays loaded until the process ends.
#[derive(Clone, Copy)]
pub struct CoreSimulator {
    context: &'static AnyClass,
}

impl CoreSimulator {
    pub fn load() -> Result<Self, Error> {
        open(Path::new(FRAMEWORK)).map_err(Error::Framework)?;
        let context = class(c"SimServiceContext")?;
        Ok(Self { context })
    }

    /// Looks for the methods that finding a device takes, and for
    /// `of_device`, which are called on one, without having any.
    pub fn check(self, of_device: &[&'static CStr]) -> Result<(), Error> {
        let missing = |class: &AnyClass, method: &'static CStr| Error::Method {
            class: class.name().to_string_lossy().into_owned(),
            method: method.to_str().unwrap_or("?"),
        };
        if !send::responds(self.context.as_ref(), CONTEXT) {
            return Err(missing(self.context, CONTEXT));
        }
        let device = class(c"SimDevice")?;
        let needed = [
            (self.context, &[DEFAULT_SET, SET_AT][..]),
            (class(c"SimDeviceSet")?, &[DEVICES]),
            (device, &[UDID]),
            (device, of_device),
        ];
        for (class, methods) in needed {
            if let Some(method) = methods.iter().find(|m| !send::class_has(class, m)) {
                return Err(missing(class, method));
            }
        }
        Ok(())
    }

    /// The `SimDevice` with this UDID in the set at `set`, or in the user's
    /// default set, as the Xcode at `developer_dir` has it. `None` if the set
    /// has no such device.
    pub fn device(
        self,
        developer_dir: &Path,
        set: Option<&Path>,
        udid: &str,
    ) -> Result<Option<Retained<AnyObject>>, Error> {
        let string = |path: &Path| NSString::from_str(&path.to_string_lossy());
        autoreleasepool(|_| {
            let developer = string(developer_dir);
            let failure = Failure::default();
            let arguments = [Retained::as_ptr(&developer).cast(), failure.place()];
            // SAFETY: the method takes a path and a place for an error.
            let context =
                unsafe { send::call_for_object(self.context.as_ref(), CONTEXT, arguments) }?
                    .ok_or_else(|| Error::Service(failure.reason()))?;
            let failure = Failure::default();
            // SAFETY: one takes a path and a place for an error, the other
            // only that.
            let set = unsafe {
                match set.map(string) {
                    Some(path) => {
                        let arguments = [Retained::as_ptr(&path).cast(), failure.place()];
                        send::call_for_object(&context, SET_AT, arguments)
                    }
                    None => send::call_for_object(&context, DEFAULT_SET, [failure.place()]),
                }
            }?
            .ok_or_else(|| Error::Service(failure.reason()))?;
            let devices = send::object(&set, DEVICES)?;
            find(devices.map(list).unwrap_or_default(), udid)
        })
    }
}

/// One that doesn't tell its UDID matters only if no other is the device.
fn find(
    devices: Vec<Retained<AnyObject>>,
    udid: &str,
) -> Result<Option<Retained<AnyObject>>, Error> {
    let mut silent = None;
    for device in devices {
        let id = send::object(&device, UDID)
            .and_then(|id| id.map_or(Ok(None), |id| send::text(&id, c"UUIDString")));
        match id {
            Ok(Some(id)) if id.eq_ignore_ascii_case(udid) => return Ok(Some(device)),
            Ok(_) => {}
            Err(error) => silent = Some(error),
        }
    }
    silent.map_or(Ok(None), Err)
}

/// What an `NSArray` holds, and nothing for another object.
pub fn list(array: Retained<AnyObject>) -> Vec<Retained<AnyObject>> {
    let array = array.downcast::<NSArray>();
    array.map(|array| array.to_vec()).unwrap_or_default()
}

fn class(name: &'static CStr) -> Result<&'static AnyClass, Error> {
    AnyClass::get(name).ok_or(Error::Class(name.to_str().unwrap_or("?")))
}

/// Loads a framework's binary, or says why it doesn't load.
pub fn open(path: &Path) -> Result<(), String> {
    let path = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: a valid path. Loading runs the framework's initialisers, as
    // linking to it would.
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW) };
    if !handle.is_null() {
        return Ok(());
    }
    // SAFETY: after a failed `dlopen`, a string that is valid until the next
    // call on this thread.
    let reason = unsafe {
        let text = libc::dlerror();
        if text.is_null() {
            return Err("no reason given".to_owned());
        }
        CStr::from_ptr(text).to_string_lossy().into_owned()
    };
    // The first line says what is wrong, the others where dyld looked.
    Err(reason.lines().next().unwrap_or_default().to_owned())
}

/// The developer directory `xcrun` would use, or `None` if no Xcode is
/// selected.
pub fn developer_dir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(dir) = std::env::var_os("DEVELOPER_DIR") {
            return Some(dir.into());
        }
        let output = Command::new("/usr/bin/xcode-select")
            .arg("-p")
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        let dir = String::from_utf8(output.stdout).ok()?;
        Some(PathBuf::from(dir.trim_end()))
    })
    .as_deref()
}
