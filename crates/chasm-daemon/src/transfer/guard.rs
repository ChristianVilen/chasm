//! Per-daemon concurrency guard for transfer operations.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Per-daemon registry serializing concurrent operations on the same
/// `transfer_id` and propagating cancellation flags to active setup runners.
#[derive(Default)]
pub(crate) struct TransferGuard {
    entries: Mutex<HashMap<String, Arc<TransferEntry>>>,
}

pub(super) struct TransferEntry {
    pub(super) exec: Mutex<()>,
    pub(super) stop: Arc<AtomicBool>,
}

impl TransferGuard {
    pub(super) fn entry(&self, transfer_id: &str) -> Arc<TransferEntry> {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(transfer_id.to_owned())
            .or_insert_with(|| {
                Arc::new(TransferEntry {
                    exec: Mutex::new(()),
                    stop: Arc::new(AtomicBool::new(false)),
                })
            })
            .clone()
    }

    pub(crate) fn signal_cancel(&self, transfer_id: &str) {
        let map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get(transfer_id) {
            entry.stop.store(true, Ordering::Release);
        }
    }

    pub(super) fn remove_if_idle(&self, transfer_id: &str) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get(transfer_id)
            && Arc::strong_count(entry) == 2
        {
            map.remove(transfer_id);
        }
    }
}
