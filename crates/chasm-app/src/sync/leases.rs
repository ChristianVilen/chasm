//! Reference-counted topic subscriptions with a linger time, without GPUI.
//!
//! Holders of the same [`Topic`] share one subscription. When the last
//! holder lets go, the subscription lingers for [`LINGER`] so a view that
//! comes back soon finds it warm; a new holder within that time takes it
//! back, and only then does it end.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chasm_client::TopicHandle;
use chasm_protocol::Topic;

/// How long a subscription outlives its last holder.
pub const LINGER: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
pub struct Leases {
    entries: HashMap<Topic, Entry>,
}

#[derive(Debug)]
struct Entry {
    handle: TopicHandle,
    holders: usize,
    /// When an unheld subscription ends.
    expires: Option<Instant>,
}

impl Leases {
    /// Adds a holder of `topic` and returns its handle; `subscribe` is
    /// called only when no subscription of it is live or lingering.
    pub fn acquire(
        &mut self,
        topic: &Topic,
        subscribe: impl FnOnce() -> TopicHandle,
    ) -> TopicHandle {
        let entry = self.entries.entry(topic.clone()).or_insert_with(|| Entry {
            handle: subscribe(),
            holders: 0,
            expires: None,
        });
        entry.holders += 1;
        entry.expires = None;
        entry.handle
    }

    /// Removes a holder of `topic`. The last one leaves the subscription
    /// lingering until `now + LINGER`, which is returned.
    pub fn release(&mut self, topic: &Topic, now: Instant) -> Option<Instant> {
        let entry = self.entries.get_mut(topic)?;
        debug_assert!(entry.holders > 0, "released more often than acquired");
        entry.holders = entry.holders.saturating_sub(1);
        if entry.holders > 0 {
            return None;
        }
        let expires = now + LINGER;
        entry.expires = Some(expires);
        Some(expires)
    }

    /// When the next lingering subscription ends.
    pub fn next_expiry(&self) -> Option<Instant> {
        self.entries.values().filter_map(|e| e.expires).min()
    }

    /// Ends the subscriptions whose linger is over at `now`, returning
    /// their handles to unsubscribe.
    pub fn expire(&mut self, now: Instant) -> Vec<TopicHandle> {
        let mut ended = Vec::new();
        self.entries.retain(|_, e| {
            let over = e.expires.is_some_and(|t| t <= now);
            if over {
                ended.push(e.handle);
            }
            !over
        });
        ended
    }

    #[cfg(test)]
    pub fn holders(&self, topic: &Topic) -> usize {
        self.entries.get(topic).map_or(0, |e| e.holders)
    }

    /// The handle of a live or lingering subscription of `topic`.
    #[cfg(test)]
    pub fn handle(&self, topic: &Topic) -> Option<TopicHandle> {
        self.entries.get(topic).map(|e| e.handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counter() -> impl FnMut() -> TopicHandle {
        let mut next = 0;
        move || {
            next += 1;
            TopicHandle(next)
        }
    }

    #[test]
    fn holders_share_one_subscription() {
        let mut leases = Leases::default();
        let mut subscribe = counter();
        let topic = Topic::Index {};
        let a = leases.acquire(&topic, &mut subscribe);
        let b = leases.acquire(&topic, &mut subscribe);
        assert_eq!(a, b);
        assert_eq!(leases.holders(&topic), 2);
        let other = leases.acquire(&Topic::Workspace {}, &mut subscribe);
        assert_ne!(a, other);
    }

    #[test]
    fn only_the_last_release_lingers_and_then_ends() {
        let mut leases = Leases::default();
        let topic = Topic::Index {};
        let handle = leases.acquire(&topic, counter());
        leases.acquire(&topic, || unreachable!());
        let t0 = Instant::now();
        assert_eq!(leases.release(&topic, t0), None);
        assert_eq!(leases.next_expiry(), None);
        assert_eq!(leases.release(&topic, t0), Some(t0 + LINGER));
        assert_eq!(leases.next_expiry(), Some(t0 + LINGER));
        assert!(
            leases
                .expire(t0 + LINGER - Duration::from_millis(1))
                .is_empty()
        );
        assert_eq!(leases.handle(&topic), Some(handle));
        assert_eq!(leases.expire(t0 + LINGER), vec![handle]);
        assert_eq!(leases.handle(&topic), None);
        assert_eq!(leases.next_expiry(), None);
    }

    #[test]
    fn reacquiring_while_lingering_keeps_the_subscription() {
        let mut leases = Leases::default();
        let topic = Topic::Workspace {};
        let handle = leases.acquire(&topic, counter());
        let t0 = Instant::now();
        leases.release(&topic, t0);
        let again = leases.acquire(&topic, || unreachable!("still lingering"));
        assert_eq!(again, handle);
        assert_eq!(leases.next_expiry(), None);
        assert!(leases.expire(t0 + LINGER * 2).is_empty());
        assert_eq!(leases.holders(&topic), 1);
    }

    #[test]
    fn after_expiry_a_holder_subscribes_again() {
        let mut leases = Leases::default();
        let mut subscribe = counter();
        let topic = Topic::Index {};
        let first = leases.acquire(&topic, &mut subscribe);
        let t0 = Instant::now();
        leases.release(&topic, t0);
        leases.expire(t0 + LINGER);
        let second = leases.acquire(&topic, &mut subscribe);
        assert_ne!(first, second);
    }

    #[test]
    fn expiry_is_per_topic() {
        let mut leases = Leases::default();
        let mut subscribe = counter();
        let (a, b) = (Topic::Index {}, Topic::Workspace {});
        let ha = leases.acquire(&a, &mut subscribe);
        let hb = leases.acquire(&b, &mut subscribe);
        let t0 = Instant::now();
        leases.release(&a, t0);
        leases.release(&b, t0 + Duration::from_secs(2));
        assert_eq!(leases.next_expiry(), Some(t0 + LINGER));
        assert_eq!(leases.expire(t0 + LINGER), vec![ha]);
        assert_eq!(
            leases.next_expiry(),
            Some(t0 + Duration::from_secs(2) + LINGER)
        );
        assert_eq!(leases.expire(t0 + LINGER * 2), vec![hb]);
    }
}
