//! The pieces a status bar item is made of, which a chat shows too, and what
//! both say of the bar.

pub mod pieces;
pub mod preview;

/// What a full disk means for the user.
pub const DISK_FULL: &str = "The disk is full. Agents wait until there is space to save \
     their work, then go on.";

/// How long after chasmd did what it was asked the config may still say
/// otherwise.
pub const SETTLE: std::time::Duration = std::time::Duration::from_secs(3);
