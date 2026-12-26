//! Which connection speaks for chasmd. A chasmd that restarts raises its
//! epoch, so its new connection shuts out one the old process left behind.

/// Connection IDs and the controller fencing rule.
#[derive(Debug, Default)]
pub struct Fence {
    /// Highest controller epoch accepted.
    pub epoch: u64,
    pub controller: Option<u64>,
    next_conn: u64,
}

/// A controller's epoch is below `accepted`, the highest seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StaleEpoch {
    pub accepted: u64,
}

impl Fence {
    /// Assigns an ID to a new connection. A controller with an epoch at
    /// least the highest seen takes over; the ID of the controller it fences
    /// is returned with the new ID, and the caller tells it so and closes
    /// it. An equal epoch is accepted so the same chasmd can reconnect;
    /// chasmd raises its epoch on every start. A shim serves one run and
    /// refuses a `Hello` for another, so an equal epoch can't come from
    /// chasmd attaching to a different run.
    pub fn admit(
        &mut self,
        controller: bool,
        epoch: u64,
    ) -> Result<(u64, Option<u64>), StaleEpoch> {
        let mut fenced = None;
        if controller {
            if epoch < self.epoch {
                return Err(StaleEpoch {
                    accepted: self.epoch,
                });
            }
            fenced = self.controller.take();
            self.epoch = epoch;
        }
        self.next_conn += 1;
        let id = self.next_conn;
        if controller {
            self.controller = Some(id);
        }
        Ok((id, fenced))
    }

    /// Forgets `id` as the controller, if it is.
    pub fn release(&mut self, id: u64) {
        if self.controller == Some(id) {
            self.controller = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_controller_yields_to_its_epoch_or_a_higher_one() {
        let mut fence = Fence::default();
        assert_eq!(fence.admit(true, 5), Ok((1, None)));
        assert_eq!(fence.admit(false, 0), Ok((2, None)));
        assert_eq!(fence.admit(true, 5), Ok((3, Some(1))));
        assert_eq!(fence.admit(true, 4), Err(StaleEpoch { accepted: 5 }));
        assert_eq!(fence.controller, Some(3));
        fence.release(1);
        assert_eq!(fence.controller, Some(3));
        fence.release(3);
        assert_eq!(fence.controller, None);
        assert_eq!(fence.admit(true, 4), Err(StaleEpoch { accepted: 5 }));
    }
}
