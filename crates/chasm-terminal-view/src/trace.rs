//! Timing lines on stderr for `scripts/term-gui-bench`, printed only when
//! [`ENV`] is `1`. Each line is `chasm-term: <event> t=<µs> view=<id> ...`,
//! `t` counting from the first line, so a script can pair a key with the
//! paint that first shows its echo.

use std::sync::OnceLock;
use std::time::Instant;

use gpui::EntityId;

/// Turns the lines on when `1`.
pub const ENV: &str = "CHASM_TERMINAL_TRACE";

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os(ENV).is_some_and(|v| v == "1"))
}

/// Microseconds since the first call.
pub(crate) fn now_us() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Prints `event` with `fields` for `view`, if tracing is on.
pub(crate) fn line(event: &str, view: EntityId, fields: std::fmt::Arguments) {
    if enabled() {
        eprintln!("chasm-term: {event} t={} view={view} {fields}", now_us());
    }
}
