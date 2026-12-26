//! Turning a device whose runtime has no motion state, with the message that
//! Simulator.app has long sent to SpringBoard's "Purple" port.
//!
//! The layout is adapted from Meta's idb (SimulatorPurpleHID.swift), MIT
//! licence, Copyright (c) Meta Platforms, Inc. and affiliates.

use super::core_simulator::SimDevice;
use super::error::{Result, SimulatorError};
use crate::input::Orientation;

const PORT: &str = "PurpleWorkspacePort";
/// SpringBoard answers in milliseconds; a full queue must not block forever.
const SEND_LIMIT_MS: u32 = 2000;

unsafe extern "C" {
    fn mach_msg(
        message: *mut u32,
        option: i32,
        send_size: u32,
        receive_size: u32,
        receive_name: u32,
        timeout: u32,
        notify: u32,
    ) -> i32;
    static mach_task_self_: u32;
    fn mach_port_deallocate(task: u32, name: u32) -> i32;
}

/// Whether the device has the port. Messages to it are never answered.
pub(crate) fn probe(device: &SimDevice) -> Result<()> {
    let port = device.lookup(PORT)?;
    // SAFETY: the port right is this function's to release.
    unsafe { mach_port_deallocate(mach_task_self_, port) };
    Ok(())
}

pub(crate) fn rotate(device: &SimDevice, orientation: Orientation) -> Result<()> {
    const MACH_SEND_MSG: i32 = 1;
    const MACH_SEND_TIMEOUT: i32 = 0x10;
    let port = device.lookup(PORT)?;
    let mut message = orientation_message(orientation, port);
    // SAFETY: the buffer is a whole, aligned message of the size its header
    // gives, and the port right is this function's to release.
    let status = unsafe {
        let status = mach_msg(
            message.as_mut_ptr(),
            MACH_SEND_MSG | MACH_SEND_TIMEOUT,
            SIZE,
            0,
            0,
            SEND_LIMIT_MS,
            0,
        );
        mach_port_deallocate(mach_task_self_, port);
        status
    };
    match status {
        0 => Ok(()),
        code => Err(SimulatorError::Refused(format!(
            "{PORT}: Mach error {code:#x}"
        ))),
    }
}

/// The bytes sent. The buffer is longer, as the event's fixed part is.
const SIZE: u32 = 108;

/// A `GSEvent` for a changed device orientation, as 32-bit words.
fn orientation_message(orientation: Orientation, port: u32) -> [u32; 28] {
    const COPY_SEND: u32 = 0x13;
    const MESSAGE_ID: u32 = 0x7b;
    const ORIENTATION_CHANGED: u32 = 50;
    const FROM_HOST: u32 = 0x2_0000;
    let mut words = [0; 28];
    words[0] = COPY_SEND;
    words[1] = SIZE;
    words[2] = port;
    words[5] = MESSAGE_ID;
    words[0x18 / 4] = ORIENTATION_CHANGED | FROM_HOST;
    // The size of the record that follows, then the record.
    words[0x48 / 4] = 4;
    words[0x4c / 4] = match orientation {
        Orientation::Portrait => 1,
        Orientation::PortraitUpsideDown => 2,
        Orientation::LandscapeLeft => 3,
        Orientation::LandscapeRight => 4,
    };
    words
}
