//! The private Apple API capture uses, all of it: CoreSimulator's
//! `SimServiceContext`, `SimDeviceSet` and `SimDevice`, and SimulatorKit's
//! screen descriptors.
//!
//! None of it is documented. Each class and selector is looked for before it
//! is used, and what is missing is named in a [`Missing`].

mod callback;
mod device;
mod screen;

use std::ffi::CStr;
use std::path::{Path, PathBuf};

use chasm_device_simulator::{CoreSimulator, Error, screens};

pub use device::{Device, DeviceState};
pub use screen::{Framebuffer, Screen, ScreenEvent};

/// What capture needs and didn't find.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Missing {
    #[error("no Xcode at {0}")]
    Xcode(PathBuf),
    #[error("{name} didn't load: {reason}")]
    Framework { name: &'static str, reason: String },
    #[error("{0} has no class {1}")]
    Class(&'static str, &'static str),
    #[error("{owner} has no method {method}")]
    Method { owner: String, method: &'static str },
    #[error("CoreSimulator isn't available: {0}")]
    Service(String),
    #[error("the framebuffer's pixel format is {0}, not BGRA")]
    PixelFormat(String),
    #[error("no Metal device")]
    Gpu,
    #[error("the conversion shader didn't load: {0}")]
    Shader(String),
    #[error("no hardware HEVC encoder (status {0})")]
    HevcEncoder(i32),
}

/// The loaded frameworks. They stay loaded until the process ends.
#[derive(Clone, Copy)]
pub struct Frameworks {
    simulator: CoreSimulator,
}

impl Frameworks {
    /// Loads both frameworks of the Xcode at `developer_dir` (the directory
    /// `xcode-select -p` prints) and checks for every class and selector that
    /// can be checked without a booted device.
    pub fn load(developer_dir: &Path) -> Result<Self, Missing> {
        if !developer_dir.is_dir() {
            return Err(Missing::Xcode(developer_dir.to_owned()));
        }
        let simulator = CoreSimulator::load()?;
        screens::load_kit(developer_dir).map_err(|reason| Missing::Framework {
            name: "SimulatorKit",
            reason,
        })?;
        simulator.check(&device::DEVICE_METHODS)?;
        Ok(Self { simulator })
    }
}

impl From<Error> for Missing {
    fn from(error: Error) -> Self {
        match error {
            Error::Framework(reason) => Missing::Framework {
                name: "CoreSimulator",
                reason,
            },
            Error::Class(class) => Missing::Class("CoreSimulator", class),
            // A proxy raises when its object lacks the method.
            Error::Method { class, method } | Error::Raised { class, method, .. } => {
                Missing::Method {
                    owner: class,
                    method,
                }
            }
            Error::Service(reason) => Missing::Service(reason),
        }
    }
}

fn name(selector: &'static CStr) -> &'static str {
    selector.to_str().unwrap_or("?")
}
