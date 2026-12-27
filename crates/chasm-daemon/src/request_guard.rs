//! Runs the attempts at one request, such as a file transfer or a remote
//! launch, one at a time, and tells the running one of a cancellation.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The requests with an attempt running or waiting, by their ID.
pub(crate) struct RequestGuard<K> {
    entries: Mutex<HashMap<K, Arc<Entry>>>,
}

#[derive(Default)]
struct Entry {
    exec: Mutex<()>,
    stop: Arc<AtomicBool>,
}

impl<K> Default for RequestGuard<K> {
    fn default() -> Self {
        Self {
            entries: Mutex::default(),
        }
    }
}

impl<K: Eq + Hash + Clone> RequestGuard<K> {
    /// Runs `attempt` once no other attempt at request `id` runs, with the
    /// flag [`signal_cancel`](Self::signal_cancel) sets.
    pub(crate) fn run<T>(&self, id: &K, attempt: impl FnOnce(&Arc<AtomicBool>) -> T) -> T {
        let place = Place {
            guard: self,
            id,
            entry: self.lock().entry(id.clone()).or_default().clone(),
        };
        // Declared after the place, so released before it is given up.
        let _running = (place.entry.exec.lock()).unwrap_or_else(PoisonError::into_inner);
        attempt(&place.entry.stop)
    }

    pub(crate) fn signal_cancel(&self, id: &K) {
        if let Some(entry) = self.lock().get(id) {
            entry.stop.store(true, Ordering::Release);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<K, Arc<Entry>>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// An attempt's place among those at its request, given up on drop, so also
/// when the attempt panics.
struct Place<'a, K: Eq + Hash + Clone> {
    guard: &'a RequestGuard<K>,
    id: &'a K,
    entry: Arc<Entry>,
}

impl<K: Eq + Hash + Clone> Drop for Place<'_, K> {
    fn drop(&mut self) {
        let mut entries = self.guard.lock();
        // Held by the map and this place alone.
        if Arc::strong_count(&self.entry) == 2 {
            entries.remove(self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::*;

    #[test]
    fn a_request_is_forgotten_once_its_attempt_ends_or_panics() {
        let guard = RequestGuard::default();
        assert_eq!(guard.run(&"a", |_| 1), 1);
        assert!(guard.lock().is_empty());
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            guard.run(&"a", |_| panic!("the attempt fails"));
        }));
        assert!(panicked.is_err());
        assert!(guard.lock().is_empty());
        assert_eq!(guard.run(&"a", |_| 2), 2);
    }

    #[test]
    fn a_cancellation_reaches_the_running_attempt() {
        let guard = RequestGuard::default();
        guard.run(&"a", |stop| {
            guard.signal_cancel(&"b");
            assert!(!stop.load(Ordering::Acquire));
            guard.signal_cancel(&"a");
            assert!(stop.load(Ordering::Acquire));
        });
    }
}
