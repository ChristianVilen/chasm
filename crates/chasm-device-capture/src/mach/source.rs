//! Dispatch sources over Mach ports, which keep the right they watch until
//! dispatch has stopped using it.

use std::sync::Arc;

use block2::RcBlock;
use dispatch2::{
    _dispatch_source_type_mach_recv, _dispatch_source_type_mach_send, DispatchObject as _,
    DispatchQueue, DispatchRetained, DispatchSource,
};

use super::{ReceiveRight, SendRight};

/// `DISPATCH_MACH_SEND_DEAD`.
const SEND_DEAD: usize = 1;

struct Source(DispatchRetained<DispatchSource>);

// SAFETY: dispatch sources may be used and released on any thread.
unsafe impl Send for Source {}

impl Source {
    /// # Safety
    ///
    /// `kind` is one of dispatch's own source types and `port` is a right of
    /// `right`, of the sort that type watches.
    unsafe fn new<R: Send + Sync + 'static>(
        kind: *const dispatch2::dispatch_source_type_s,
        port: u32,
        mask: usize,
        right: Arc<R>,
        queue: &DispatchQueue,
        handler: impl Fn() + Send + 'static,
    ) -> Self {
        // SAFETY: by this function's contract. The cancel handler holds the
        // right, as dispatch requires, until the source is done with it.
        let source = unsafe {
            let source = DispatchSource::new(kind.cast_mut(), port as usize, mask, Some(queue));
            let handler = RcBlock::new(handler);
            source.set_event_handler_with_block(RcBlock::as_ptr(&handler));
            let right = std::cell::Cell::new(Some(right));
            let cancelled = RcBlock::new(move || drop(right.take()));
            source.set_cancel_handler_with_block(RcBlock::as_ptr(&cancelled));
            source
        };
        source.activate();
        Self(source)
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Calls its handler while messages wait on a port.
pub struct ReceiveSource {
    _source: Source,
    port: Arc<ReceiveRight>,
}

impl ReceiveSource {
    pub fn new(
        port: ReceiveRight,
        queue: &DispatchQueue,
        handler: impl Fn() + Send + 'static,
    ) -> Self {
        let port = Arc::new(port);
        // SAFETY: a receive source on a receive right.
        let source = unsafe {
            Source::new(
                &raw const _dispatch_source_type_mach_recv,
                port.raw(),
                0,
                port.clone(),
                queue,
                handler,
            )
        };
        Self {
            _source: source,
            port,
        }
    }

    pub fn port(&self) -> &ReceiveRight {
        &self.port
    }
}

/// Calls its handler once the receiver of a send right is gone.
pub struct DeadNameSource {
    _source: Source,
    port: Arc<SendRight>,
}

impl DeadNameSource {
    pub fn new(
        port: SendRight,
        queue: &DispatchQueue,
        handler: impl Fn() + Send + 'static,
    ) -> Self {
        let port = Arc::new(port);
        // SAFETY: a send source on a send right.
        let source = unsafe {
            Source::new(
                &raw const _dispatch_source_type_mach_send,
                port.raw(),
                SEND_DEAD,
                port.clone(),
                queue,
                handler,
            )
        };
        Self {
            _source: source,
            port,
        }
    }

    pub fn port(&self) -> &SendRight {
        &self.port
    }
}
