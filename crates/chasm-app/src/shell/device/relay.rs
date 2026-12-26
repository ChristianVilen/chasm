//! What passes a device's pictures on to whoever shows them.
//!
//! The pane's window can draw them, on the main thread and with all else in
//! it, or a [glass](super::glass) can show them by itself. While one does,
//! the main thread hears only of what changes the pane.

/// The newest picture `P`, and who is to know of the next.
#[derive(Debug)]
pub(super) struct Relay<P, S> {
    newest: Option<(P, Shape)>,
    /// How the source was when the main thread last heard.
    state: Option<S>,
    /// Counts the pictures that came.
    count: u64,
    /// The shape of those that a glass shows, while one does.
    alone: Option<Shape>,
}

pub(super) type Shape = (u32, u32);

/// What is to be done about news from the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Arrival {
    /// The glass shows the newest picture.
    pub show: bool,
    /// The main thread has the pane to draw.
    pub tell: bool,
}

impl<P: Clone, S: PartialEq> Relay<P, S> {
    pub fn new() -> Self {
        Self {
            newest: None,
            state: None,
            count: 0,
            alone: None,
        }
    }

    /// Whether a glass shows the pictures from here on, and of what shape. It
    /// has room for no other.
    pub fn set_alone(&mut self, alone: Option<Shape>) {
        self.alone = alone;
    }

    /// The newest picture, if the glass can show it.
    pub fn for_glass(&self) -> Option<&P> {
        self.newest
            .as_ref()
            .filter(|(_, shape)| self.alone == Some(*shape))
            .map(|(p, _)| p)
    }

    /// There is news from the source, which is in `state`, on a thread of
    /// its own. `take` takes a new picture from it, which lets it make the
    /// next: so only while someone shows them.
    pub fn arrived(&mut self, state: S, take: impl FnOnce() -> Option<(P, Shape)>) -> Arrival {
        let news = self.state.as_ref() != Some(&state);
        self.state = Some(state);
        if self.alone.is_none() {
            return Arrival {
                show: false,
                tell: true,
            };
        }
        let Some((picture, shape)) = take() else {
            return Arrival {
                show: false,
                tell: news,
            };
        };
        // One of another shape needs the pane laid out for it first.
        self.put(picture, shape);
        let fits = self.for_glass().is_some();
        Arrival {
            show: fits,
            tell: news || !fits,
        }
    }

    pub fn put(&mut self, picture: P, shape: Shape) {
        self.count += 1;
        self.newest = Some((picture, shape));
    }

    pub fn clear(&mut self) {
        self.newest = None;
        self.state = None;
    }

    pub fn newest(&self) -> Option<&P> {
        self.newest.as_ref().map(|(picture, _)| picture)
    }

    pub fn size(&self) -> Option<Shape> {
        self.newest.as_ref().map(|(_, shape)| *shape)
    }

    pub fn count(&self) -> u64 {
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHONE: Shape = (1206, 2622);
    const TURNED: Shape = (2622, 1206);

    fn arrival(show: bool, tell: bool) -> Arrival {
        Arrival { show, tell }
    }

    #[test]
    fn pictures_on_the_glass_leave_the_main_thread_alone() {
        let mut relay = Relay::new();
        relay.put(0, PHONE);
        // The window draws them: it takes each as it does.
        let taken = relay.arrived("live", || panic!("taken before it is drawn"));
        assert_eq!(taken, arrival(false, true));

        relay.set_alone(Some(PHONE));
        for n in 1..100 {
            let got = relay.arrived("live", || Some((n, PHONE)));
            assert_eq!(got, arrival(true, false));
            assert_eq!(relay.newest(), Some(&n));
        }
        assert_eq!(relay.count(), 100);
    }

    #[test]
    fn the_main_thread_hears_what_changes_the_pane() {
        let mut relay = Relay::new();
        relay.put(0, PHONE);
        relay.set_alone(Some(PHONE));
        assert!(relay.arrived("live", || Some((1, PHONE))).tell);
        assert!(!relay.arrived("live", || Some((2, PHONE))).tell);
        // Turned: laid out anew before it is shown.
        let turned = relay.arrived("live", || Some((3, TURNED)));
        assert_eq!(turned, arrival(false, true));
        assert_eq!(relay.size(), Some(TURNED));
        // Nor any after it, however long that takes.
        let next = relay.arrived("live", || Some((4, TURNED)));
        assert_eq!(next, arrival(false, true));
        assert_eq!(relay.for_glass(), None);
        assert_eq!(relay.arrived("off", || None), arrival(false, true));
        assert_eq!(relay.arrived("off", || None), arrival(false, false));
    }
}
