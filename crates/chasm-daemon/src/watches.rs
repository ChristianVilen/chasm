//! Background watches: recurring checks of reviewed sources that report
//! matches into the chat that owns the watch.
//!
//! [`rule`] decides which items of a scan alert. [`store`] persists watches,
//! claims and findings. [`runner`] runs one check, [`observations`] turns
//! lookup output and model replies into validated scans, and [`sched`]
//! decides when checks run. [`carry`] takes findings to the owning agent
//! with the user's next prompt. [`pin`] resolves and checks the programs a
//! revision pins, and [`view`] reads watches and findings for clients.
pub(crate) mod carry;
pub(crate) mod observations;
pub(crate) mod pin;
pub(crate) mod rule;
pub(crate) mod runner;
pub(crate) mod sched;
pub(crate) mod store;
pub(crate) mod view;
