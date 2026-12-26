//! One simulated device and its state.

use std::ffi::CStr;
use std::path::Path;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;

use chasm_device_simulator::{screens, send};

use super::callback::callback;
use super::{Frameworks, Missing, Screen};

const STATE: &CStr = c"stateString";
const IO: &CStr = c"io";
const NOTIFY: &CStr = c"registerNotificationHandlerOnQueue:handler:";
const STOP_NOTIFYING: &CStr = c"unregisterNotificationHandler:error:";

pub const DEVICE_METHODS: [&CStr; 3] = [STATE, IO, NOTIFY];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceState {
    Booted,
    /// Shut down, or on the way there or back.
    Off,
}

/// A device of a device set.
pub struct Device {
    device: Retained<AnyObject>,
    registration: Option<u64>,
}

impl Device {
    /// The device with this UDID in the set at `device_set`, or in the
    /// user's default set. `Ok(None)` if the set has no such device.
    pub fn find(
        frameworks: Frameworks,
        developer_dir: &Path,
        device_set: Option<&Path>,
        udid: &str,
    ) -> Result<Option<Self>, Missing> {
        let device = frameworks
            .simulator
            .device(developer_dir, device_set, udid)?;
        Ok(device.map(|device| Self {
            device,
            registration: None,
        }))
    }

    pub fn state(&self) -> DeviceState {
        match send::text(&self.device, STATE).ok().flatten().as_deref() {
            Some("Booted") => DeviceState::Booted,
            _ => DeviceState::Off,
        }
    }

    /// Calls `changed` on `queue` whenever CoreSimulator says anything about
    /// the device: its state, its progress in booting, its set. The state is
    /// to be read again, since a notification may describe an older one.
    pub fn watch(&mut self, queue: &DispatchQueue, changed: impl Fn() + Send + 'static) {
        let handler = callback(changed);
        // SAFETY: the method takes a queue and a block, keeps both, and returns an integer.
        self.registration = unsafe {
            send::call(
                &self.device,
                NOTIFY,
                [
                    std::ptr::from_ref(queue).cast(),
                    RcBlock::as_ptr(&handler).cast(),
                ],
            )
        }
        .ok();
    }

    /// The device's built-in screens, by ID. Empty while it has none.
    pub fn screens(&self) -> Result<Vec<Screen>, Missing> {
        let mut screens = Vec::new();
        for descriptor in screens::descriptors(&self.device) {
            screens.extend(Screen::built_in(descriptor)?);
        }
        screens.sort_by_key(Screen::id);
        Ok(screens)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if let Some(registration) = self.registration {
            let none = std::ptr::null::<()>();
            // SAFETY: takes the integer registering returned and an error
            // that may be null.
            let _ = unsafe {
                send::call::<(), 2>(
                    &self.device,
                    STOP_NOTIFYING,
                    [std::ptr::without_provenance(registration as usize), none],
                )
            };
        }
    }
}
