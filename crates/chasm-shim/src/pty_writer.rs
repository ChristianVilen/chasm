//! The PTY shim's write queue: the bytes waiting for the PTY, bounded in
//! bytes so a program that stops reading its input can't make the shim
//! buffer without limit.
//!
//! Writes go out in the order they were accepted. A write is charged from
//! the moment it is accepted until the writer has finished with it, so the
//! one the writer is blocked on still counts. Input may use the budget up
//! to a reserve kept for the terminal's answers to the program's queries:
//! queueing never waits, so the thread reading the PTY's output never
//! stops because the program stopped reading.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

/// What a write is charged on top of its bytes, so that many tiny writes
/// are bounded too.
const ITEM_COST: usize = 64;

/// Who a write is for, which decides how much of the budget it may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Client input: up to the budget less the reserve.
    Input,
    /// Answers to the program's queries: the whole budget.
    Reply,
}

/// Why a write wasn't queued. Nothing of it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// Over budget until the program reads what is waiting.
    Full,
    /// Over budget even with nothing waiting.
    TooLarge,
    /// The PTY takes no more writes.
    Closed,
}

pub struct WriteQueue {
    inner: Mutex<Inner>,
    ready: Condvar,
    budget: usize,
    reserve: usize,
}

#[derive(Default)]
struct Inner {
    items: VecDeque<Box<[u8]>>,
    /// The cost of what is queued plus what the writer has taken and not
    /// yet finished.
    charged: usize,
    closed: bool,
    /// Input was turned away as [`Rejected::Full`], and the writer hasn't
    /// been told since that there is room.
    turned_away: bool,
}

fn cost(len: usize) -> usize {
    len + ITEM_COST
}

impl WriteQueue {
    /// A queue charging at most `budget`, of which input may use all but
    /// `reserve`.
    pub fn new(budget: usize, reserve: usize) -> Self {
        assert!(reserve < budget);
        Self {
            inner: Mutex::default(),
            ready: Condvar::new(),
            budget,
            reserve,
        }
    }

    /// Queues `bytes` after everything accepted before, or rejects all of
    /// them. Never waits. Empty writes are accepted and dropped.
    pub fn push(&self, bytes: Vec<u8>, class: Class) -> Result<(), Rejected> {
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            return Err(Rejected::Closed);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        let limit = match class {
            Class::Input => self.budget - self.reserve,
            Class::Reply => self.budget,
        };
        if cost(bytes.len()) > limit {
            return Err(Rejected::TooLarge);
        }
        let charged = inner.charged + cost(bytes.len());
        if charged > limit {
            inner.turned_away |= class == Class::Input;
            return Err(Rejected::Full);
        }
        inner.charged = charged;
        inner.items.push_back(bytes.into_boxed_slice());
        drop(inner);
        self.ready.notify_one();
        Ok(())
    }

    /// For the writer: the next write, waiting for one, or `None` once the
    /// queue is closed. The write stays charged until [`Self::done`].
    pub fn next(&self) -> Option<Box<[u8]>> {
        let mut inner = self.inner.lock().unwrap();
        loop {
            if inner.closed {
                return None;
            }
            if let Some(bytes) = inner.items.pop_front() {
                return Some(bytes);
            }
            inner = self.ready.wait(inner).unwrap();
        }
    }

    /// For the writer: it is finished with a write of `len` bytes. Returns
    /// whether input turned away before may be tried again: true once, when
    /// input could use half of its budget.
    pub fn done(&self, len: usize) -> bool {
        let mut inner = self.inner.lock().unwrap();
        inner.charged -= cost(len);
        inner.charged <= (self.budget - self.reserve) / 2 && std::mem::take(&mut inner.turned_away)
    }

    /// Takes no more writes and drops those waiting. A write the writer
    /// has taken stays charged until it is done.
    pub fn close(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.closed = true;
        let dropped: usize = inner.items.drain(..).map(|b| cost(b.len())).sum();
        inner.charged -= dropped;
        drop(inner);
        self.ready.notify_all();
    }

    #[cfg(test)]
    fn charged(&self) -> usize {
        self.inner.lock().unwrap().charged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charges_taken_writes_until_done_and_keeps_a_reserve_for_replies() {
        let q = WriteQueue::new(cost(10) + cost(4), cost(4));
        assert_eq!(
            q.push(b"01234567890".to_vec(), Class::Input),
            Err(Rejected::TooLarge)
        );
        q.push(b"0123456789".to_vec(), Class::Input).unwrap();
        // Taken but not written: still charged.
        let taken = q.next().unwrap();
        assert_eq!(&*taken, b"0123456789");
        assert_eq!(q.push(b"a".to_vec(), Class::Input), Err(Rejected::Full));
        // The reserve still takes a reply.
        q.push(b"rep".to_vec(), Class::Reply).unwrap();
        assert_eq!(q.push(b"r".to_vec(), Class::Reply), Err(Rejected::Full));
        assert!(!q.done(taken.len()));
        assert_eq!(q.charged(), cost(3));
        // Now there is room for the input turned away, which is said once.
        let taken = q.next().unwrap();
        assert!(q.done(taken.len()));
        q.push(b"a".to_vec(), Class::Input).unwrap();
        let taken = q.next().unwrap();
        assert!(!q.done(taken.len()));
    }

    #[test]
    fn writes_go_out_in_the_order_accepted() {
        let q = WriteQueue::new(1000, 100);
        q.push(b"a".to_vec(), Class::Input).unwrap();
        q.push(b"rep".to_vec(), Class::Reply).unwrap();
        q.push(Vec::new(), Class::Input).unwrap();
        q.push(b"b".to_vec(), Class::Input).unwrap();
        for want in [&b"a"[..], b"rep", b"b"] {
            let bytes = q.next().unwrap();
            assert_eq!(&*bytes, want);
            q.done(bytes.len());
        }
        assert_eq!(q.charged(), 0);
    }

    #[test]
    fn closing_drops_waiting_writes_and_refuses_more() {
        let q = WriteQueue::new(1000, 100);
        q.push(b"taken".to_vec(), Class::Input).unwrap();
        q.push(b"waiting".to_vec(), Class::Input).unwrap();
        let taken = q.next().unwrap();
        q.close();
        assert_eq!(q.charged(), cost(taken.len()));
        q.done(taken.len());
        assert_eq!(q.charged(), 0);
        assert_eq!(q.next(), None);
        assert_eq!(q.push(b"x".to_vec(), Class::Reply), Err(Rejected::Closed));
    }
}
