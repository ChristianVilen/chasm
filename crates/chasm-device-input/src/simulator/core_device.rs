//! Questions to the device's CoreDevice services, one action and one reply.
//!
//! The requests are adapted from Meta's idb (FBSimulatorControl/CoreDevice),
//! MIT licence, Copyright (c) Meta Platforms, Inc. and affiliates.

use std::time::Duration;

use objc2_foundation::NSUUID;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::core_simulator::{SimDevice, core_device_version};
use super::error::{Result, SimulatorError};
use super::xpc::{Connection, Xpc};

pub(crate) const REPLY_LIMIT: Duration = Duration::from_secs(5);

/// A connection to one CoreDevice service of one device.
#[derive(Debug)]
pub(crate) struct CoreDevice {
    connection: Connection,
    udid: String,
    version: String,
}

impl CoreDevice {
    pub(crate) fn connect(device: &SimDevice, service: &'static str) -> Result<Self> {
        Ok(Self {
            version: core_device_version()?,
            connection: Connection::open(device, service)?,
            udid: device.udid().to_owned(),
        })
    }

    pub(crate) fn is_valid(&self) -> bool {
        self.connection.is_valid()
    }

    pub(crate) fn perform<T: DeserializeOwned>(&self, action: &str, limit: Duration) -> Result<T> {
        let reply = self.connection.request(&self.request(action)?, limit)?;
        output(action, reply)
    }

    fn request(&self, action: &str) -> Result<Xpc> {
        let components = self
            .version
            .split('.')
            .map(|part| part.parse().map(Xpc::Uint))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| SimulatorError::Malformed(format!("CoreDevice {}", self.version)))?;
        let count = components.len() as i64;
        let version = Xpc::Dict(vec![
            ("components", Xpc::Array(components)),
            ("originalComponentsCount", Xpc::Int(count)),
            ("stringValue", self.version.as_str().into()),
        ]);
        let invocation = NSUUID::new().UUIDString().to_string();
        Ok(Xpc::Dict(vec![
            ("CoreDevice.actionIdentifier", action.into()),
            ("CoreDevice.deviceIdentifier", self.udid.as_str().into()),
            (
                "CoreDevice.invocationIdentifier",
                invocation.as_str().into(),
            ),
            ("CoreDevice.CoreDeviceDDIProtocolVersion", Xpc::Int(1)),
            ("CoreDevice.coreDeviceVersion", version),
            ("CoreDevice.input", Xpc::Dict(vec![])),
        ]))
    }
}

pub(crate) fn output<T: DeserializeOwned>(action: &str, mut reply: Value) -> Result<T> {
    if let Some(error) = reply.get("CoreDevice.error") {
        return Err(SimulatorError::Refused(format!("{action}: {error}")));
    }
    serde_json::from_value(reply["CoreDevice.output"].take())
        .map_err(|e| SimulatorError::Malformed(format!("{action}: {e}")))
}

/// Whether the runtime keeps the device's motion state. It is then turned
/// through that, and the older orientation message may leave its screen as it
/// was.
pub(crate) fn has_motion_state(device: &SimDevice) -> Result<bool> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Motion {
        #[serde(default)]
        device_motion_state: bool,
    }
    let service = CoreDevice::connect(device, "com.apple.coredevice.feature.monitormotion");
    let service = match service {
        // Runtimes from before the service have no motion state either.
        Err(SimulatorError::Unavailable(_)) => return Ok(false),
        other => other?,
    };
    let motion: Motion = service.perform(
        "com.apple.coredevice.action.querymotioncapabilities",
        REPLY_LIMIT,
    )?;
    Ok(motion.device_motion_state)
}
