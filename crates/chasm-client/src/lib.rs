//! The client side of the chasmd socket protocol ([`chasm_protocol`]), for
//! the app and tools. No GPUI.
//!
//! - [`ClientCore`] is the connection state machine without I/O: `Hello`,
//!   resubscribing every topic on each connection, pending actions resent
//!   by ID until acknowledged.
//! - [`Client`] drives it over chasmd's socket on a background thread,
//!   reconnecting with backoff and starting chasmd when its lock is free.
//! - [`Store`] keeps the subscribed topics' views from the client's events,
//!   checking `seq`, `base_len` and pages; a [`Desync`] means resubscribe.
//!
//! - [`ctl`] sends `chasm ctl`'s requests one at a time and waits for each
//!   answer.
//! - [`terminal::Viewer`] attaches to a terminal run's PTY shim directly,
//!   separately from the chasmd connection.
//! - [`tunnel::PortForwarder`] opens a server's ports on this machine's
//!   loopback, over an SSH process of its own.
//! - [`send_file::send_file`] copies a file to a server, likewise, and
//!   [`read_file`] reads a file or a folder's list of files there.
//!
//! A consumer loop:
//!
//! ```no_run
//! # use chasm_client::*;
//! # fn demo(client: Client, events: Events) {
//! let mut store = Store::new();
//! let topic = chasm_protocol::Topic::Index {};
//! let handle = client.subscribe(topic.clone());
//! store.track(handle, topic);
//! while let Some(event) = events.recv() {
//!     if let Err(desync) = store.apply(event) {
//!         client.resync(desync.handle, desync.sub);
//!     }
//! }
//! # }
//! ```

pub mod bridge;
mod conn;
mod core;
pub mod ctl;
pub mod read_file;
pub mod send_file;
pub mod ssh;
mod store;
pub mod terminal;
pub mod tunnel;

pub use conn::{
    BACKOFF_MAX, BACKOFF_MIN, CRASH_LIMIT, CRASH_WINDOW, ChannelConnector, Client, Connector,
    EVENT_CAPACITY, Events, Replace, STARTING_RETRY, Upgrade, greet, replace_older_build,
    shutdown_older,
};
pub use core::{
    ClientCore, Config, ConnState, Effects, Event, IdentityMismatch, Incompatible, JobsWatch,
    RESYNC_HEALTHY, RESYNC_MAX, RESYNC_MIN, Showing, TopicHandle,
};
pub use store::{
    Applied, Desync, DesyncKind, Store, TimelineView, TopicState, View, WorkspaceView,
};

use chasm_model::ActionId;

/// A fresh action ID.
pub fn new_action_id() -> ActionId {
    ActionId(chasm_core::clock::ulid())
}
