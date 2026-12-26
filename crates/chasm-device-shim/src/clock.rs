//! Time, as the device's backend has it.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Tells whoever waits or works on an action to stop. Once set it stays
/// set.
#[derive(Debug, Default)]
pub struct Halt {
    set: Mutex<bool>,
    changed: Condvar,
}

impl Halt {
    pub fn set(&self) {
        *lock(&self.set) = true;
        self.changed.notify_all();
    }

    pub fn is_set(&self) -> bool {
        *lock(&self.set)
    }

    /// Waits until it is set, for `duration` at most.
    pub fn wait(&self, duration: Duration) {
        let _ = self
            .changed
            .wait_timeout_while(lock(&self.set), duration, |set| !*set);
    }
}

/// The run's clock. The journal, the videos and settling all use it.
pub trait Clock: Send + Sync {
    /// Nanoseconds since some fixed moment of this boot. Never goes back,
    /// and goes on while the machine sleeps.
    fn now_ns(&self) -> u64;

    /// Milliseconds since the Unix epoch.
    fn wall_ms(&self) -> u64;

    /// Waits for `duration`, or until `halt` is set.
    fn wait(&self, duration: Duration, halt: &Halt);
}

/// Locks `mutex`, whatever a thread that panicked with it left: the shim
/// keeps serving the device.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_halt_ends_a_wait() {
        let halt = Halt::default();
        halt.set();
        // Would outlast the test's time limit.
        halt.wait(Duration::from_secs(3600));
        assert!(halt.is_set());
    }
}
