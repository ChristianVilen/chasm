//! Waits that integration tests shorten, so they don't sit out windows
//! meant for people.

use std::time::Duration;

/// `default`, unless the environment variable `var` holds a positive
/// number of milliseconds to use instead.
pub(crate) fn or_env(var: &str, default: Duration) -> Duration {
    std::env::var(var)
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map_or(default, Duration::from_millis)
}
