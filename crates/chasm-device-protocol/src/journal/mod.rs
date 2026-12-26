//! The journal: everything that happened on a device during a run, in
//! order.
//!
//! # Files
//!
//! A run's journal is the directory [`crate::run::JOURNAL_DIR`]. It holds
//! *segments*, files named by a rising number ([`segment`]). A segment is a
//! sequence of records, each a CBOR [`Record`] in a checksummed frame of
//! [`chasm_shim_protocol::framing`]. Its first record is a [`Header`],
//! which says where the segment starts and who had control then, so that a
//! segment is readable without the ones before it.
//!
//! The shim appends to the last segment and starts another when that is
//! full, and always when it starts itself. Nothing is ever changed: to stay
//! within its size cap the journal loses its oldest segments whole.
//!
//! # Order and time
//!
//! Every record has a number, one more than the record before it, and a
//! time in nanoseconds on one monotonic clock that keeps counting while the
//! machine sleeps. Times never go back within a run, so a time can be
//! looked up by bisection. [`Header::wall_ms`] ties the clock to the time
//! of day. The clock belongs to one boot of the machine, and so does a run.
//!
//! The order is the device's: input is recorded in the order the device got
//! it.
//!
//! # Damage
//!
//! A crash can cut the last record short. A reader takes that as the end,
//! and the next shim cuts it off before it starts a new segment. Damage
//! elsewhere costs the rest of its segment, which a reader reports as a
//! [`Gap`].
//!
//! # Secrets
//!
//! Text entered into a secure field is never in the journal, nor how long
//! it was: [`Entry::SecureInput`] stands for any amount of it.

mod reader;
mod record;
pub mod segment;

pub use reader::{Chunk, Cursor, Gap, GapReason, Item, JournalReader};
pub use record::*;
