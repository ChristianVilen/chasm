//! Owned rights to Mach ports.

use std::ffi::{CStr, CString};

use mach2::bootstrap::{bootstrap_check_in, bootstrap_look_up, bootstrap_strerror};
use mach2::kern_return::{KERN_SUCCESS, kern_return_t};
use mach2::mach_port::{
    mach_port_allocate, mach_port_deallocate, mach_port_insert_right, mach_port_mod_refs,
};
use mach2::message::MACH_MSG_TYPE_MAKE_SEND;
use mach2::port::{MACH_PORT_NULL, MACH_PORT_RIGHT_RECEIVE, mach_port_t};
use mach2::traps::mach_task_self;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PortError {
    #[error("{0:?} is not a service name")]
    Name(String),
    #[error("Mach service {name}: {message}")]
    Bootstrap { name: String, message: String },
    #[error("no Mach port to be had (error {0})")]
    Kernel(kern_return_t),
}

/// A reference to a port's send right, released on drop.
#[derive(Debug)]
pub struct SendRight(mach_port_t);

impl SendRight {
    /// # Safety
    ///
    /// The caller gives up one reference to a send right (or to the dead name
    /// it became) that `name` holds in this task.
    pub unsafe fn from_raw(name: mach_port_t) -> Option<Self> {
        // `MACH_PORT_DEAD` is what a right to a dead port arrives as.
        (name != MACH_PORT_NULL && name != u32::MAX).then_some(Self(name))
    }

    pub fn raw(&self) -> mach_port_t {
        self.0
    }

    /// The port a service of this login session listens on.
    pub fn look_up(service: &str) -> Result<Self, PortError> {
        let name = service_name(service)?;
        let mut port = MACH_PORT_NULL;
        // SAFETY: valid pointers for the call; a success gives a reference.
        let status = unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &mut port) };
        if status != KERN_SUCCESS {
            return Err(bootstrap_error(service, status));
        }
        // SAFETY: the reference just received.
        unsafe { Self::from_raw(port) }.ok_or(PortError::Kernel(status))
    }
}

impl Drop for SendRight {
    fn drop(&mut self) {
        // SAFETY: gives back the reference this value owns.
        unsafe { mach_port_deallocate(mach_task_self(), self.0) };
    }
}

/// A port messages are read from. Dropping it kills the port.
#[derive(Debug)]
pub struct ReceiveRight(mach_port_t);

impl ReceiveRight {
    pub fn new() -> Result<Self, PortError> {
        let mut port = MACH_PORT_NULL;
        // SAFETY: a valid pointer for the call.
        let status =
            unsafe { mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &mut port) };
        if status != KERN_SUCCESS {
            return Err(PortError::Kernel(status));
        }
        Ok(Self(port))
    }

    /// Registers `service` in this login session for as long as the right
    /// lives. No launchd plist has to declare the name, and only one process
    /// can hold it.
    pub fn check_in(service: &str) -> Result<Self, PortError> {
        let name = service_name(service)?;
        let mut port = MACH_PORT_NULL;
        // SAFETY: valid pointers for the call; a success gives the right.
        let status = unsafe { bootstrap_check_in(bootstrap_port, name.as_ptr(), &mut port) };
        if status != KERN_SUCCESS {
            return Err(bootstrap_error(service, status));
        }
        Ok(Self(port))
    }

    pub fn raw(&self) -> mach_port_t {
        self.0
    }

    pub fn send_right(&self) -> Result<SendRight, PortError> {
        // SAFETY: this task holds the receive right; a success adds a send
        // right under the same name.
        let status = unsafe {
            mach_port_insert_right(mach_task_self(), self.0, self.0, MACH_MSG_TYPE_MAKE_SEND)
        };
        if status != KERN_SUCCESS {
            return Err(PortError::Kernel(status));
        }
        Ok(SendRight(self.0))
    }
}

impl Drop for ReceiveRight {
    fn drop(&mut self) {
        // SAFETY: gives back the right this value owns.
        unsafe { mach_port_mod_refs(mach_task_self(), self.0, MACH_PORT_RIGHT_RECEIVE, -1) };
    }
}

fn service_name(service: &str) -> Result<CString, PortError> {
    // launchd's limit, with the terminating NUL.
    const MAX: usize = 128;
    CString::new(service)
        .ok()
        .filter(|name| (1..MAX).contains(&name.as_bytes().len()))
        .ok_or_else(|| PortError::Name(service.to_owned()))
}

fn bootstrap_error(service: &str, status: kern_return_t) -> PortError {
    // SAFETY: returns a static string for any status.
    let message = unsafe { CStr::from_ptr(bootstrap_strerror(status)) };
    PortError::Bootstrap {
        name: service.to_owned(),
        message: message.to_string_lossy().into_owned(),
    }
}

unsafe extern "C" {
    static bootstrap_port: mach_port_t;
}
