//! The screens of a device, as SimulatorKit describes them.

use std::ffi::CStr;
use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;

use crate::{Error, list, send};

const IO: &CStr = c"io";
const UPDATE_PORTS: &CStr = c"updateIOPorts";
const PORTS: &CStr = c"deviceIOPorts";
const PORT_ID: &CStr = c"portIdentifier";
const DESCRIPTOR: &CStr = c"descriptor";
pub const PROPERTIES: &CStr = c"screenProperties";
const TYPE: &CStr = c"screenType";
const ORIENTATION: &CStr = c"uiOrientation";

const DISPLAY_PORT: &str = "com.apple.framebuffer.display";

/// `screenType` of a built-in screen. Others are external displays, CarPlay
/// and the like.
const BUILT_IN: u64 = 0;

/// Where Xcode keeps SimulatorKit, relative to its developer directory:
/// since Xcode 27, and before.
const SIMULATOR_KIT: [&str; 2] = [
    "../SharedFrameworks/SimulatorKit.framework/SimulatorKit",
    "Library/PrivateFrameworks/SimulatorKit.framework/SimulatorKit",
];

/// Loads SimulatorKit, whose classes the descriptors are proxies of, or says
/// why it doesn't load.
pub fn load_kit(developer_dir: &Path) -> Result<(), String> {
    let mut places = SIMULATOR_KIT.iter().map(|place| developer_dir.join(place));
    match places.find(|path| path.exists()) {
        Some(path) => crate::open(&path),
        None => Err("not in this Xcode".to_owned()),
    }
}

/// The descriptors of a `SimDevice`'s screens. Empty while it has none, as
/// for a moment in its first boot. Takes about 5 ms.
pub fn descriptors(device: &AnyObject) -> Vec<Retained<AnyObject>> {
    let Ok(Some(io)) = send::object(device, IO) else {
        return Vec::new();
    };
    // SAFETY: takes nothing and returns nothing.
    let _ = unsafe { send::call::<(), 0>(&io, UPDATE_PORTS, []) };
    let ports = send::object(&io, PORTS).ok().flatten().map(list);
    let is_display = |port: &AnyObject| {
        send::text(port, PORT_ID).ok().flatten().as_deref() == Some(DISPLAY_PORT)
    };
    (ports.unwrap_or_default().iter())
        .filter(|port| is_display(port))
        .filter_map(|port| send::object(port, DESCRIPTOR).ok().flatten())
        .collect()
}

/// Whether a screen's properties are those of a built-in one.
pub fn is_built_in(properties: &AnyObject) -> Result<bool, Error> {
    // SAFETY: its type in SimulatorKit's `SimScreenProperties`.
    unsafe { send::call::<u64, 0>(properties, TYPE, []) }.map(|kind| kind == BUILT_IN)
}

/// How the interface is turned on a screen, as `UIInterfaceOrientation`
/// numbers it, or 0 while the screen hasn't said. A descriptor that is kept
/// goes on telling the current one.
pub fn orientation(descriptor: &AnyObject) -> Option<u32> {
    let properties = send::object(descriptor, PROPERTIES).ok().flatten()?;
    // SAFETY: its type in SimulatorKit's `SimScreenProperties`.
    unsafe { send::call::<u32, 0>(&properties, ORIENTATION, []) }.ok()
}
