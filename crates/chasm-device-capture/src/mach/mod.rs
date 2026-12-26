//! The few Mach operations capture needs, with owned port rights.
//!
//! Pictures cross between processes as port rights to IOSurfaces, which only
//! a Mach message can carry.

mod message;
mod port;
mod source;

pub use message::{Received, SendError, receive, send};
pub use port::{PortError, ReceiveRight, SendRight};
pub use source::{DeadNameSource, ReceiveSource};
