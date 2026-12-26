//! When the layer with a device's pictures is over the window.
//!
//! The window and the layer go on the glass by ways of their own. What the
//! window draws is there some refreshes after it was drawn, a change of the
//! layer sooner. Changed in one go they would be seen apart: the layer in its
//! new place over the window as it was, the last picture pulled into the
//! shape of the next, or an old picture of the window's where the layer was.
//!
//! So the layer never changes. It is only ever over a window that shows the
//! same picture in the same place already, and anything else takes it away,
//! once the window's own drawing of that is there. Until it is back, the
//! window draws the pictures.

use std::time::{Duration, Instant};

/// From when the window is drawn until a layer changed then is seen to change
/// with it. At 120 Hz what the window draws is on the glass 42 ms after the
/// refresh it was drawn at, as measured, and it takes the window server a
/// refresh or two to show a change of layers. Rather a refresh late than one
/// early: under the layer the window has a picture of long ago.
pub(super) const SEEN: Duration = Duration::from_millis(30);

/// Follows the window's drawing. `P` is all that the layer has to have in
/// common with it.
#[derive(Debug)]
pub(super) struct Over<P> {
    /// Where the window has the picture, and since when, while a layer could
    /// show it.
    drawn: Option<(P, Instant)>,
    up: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// The layer stays as it is, there or not.
    Stay,
    /// It goes over the window now.
    Up,
    /// It is to be gone [`SEEN`] from now, and shows no other picture until
    /// then.
    Leave,
}

impl<P> Default for Over<P> {
    fn default() -> Self {
        Self {
            drawn: None,
            up: false,
        }
    }
}

impl<P: PartialEq> Over<P> {
    /// The window is being drawn at `now` with the picture at `place`, or
    /// with something a layer can't show.
    pub fn drawn(&mut self, place: Option<P>, now: Instant) -> Step {
        if let (Some((before, since)), Some(place)) = (&self.drawn, &place)
            && before == place
        {
            if self.up || now.saturating_duration_since(*since) < SEEN {
                return Step::Stay;
            }
            self.up = true;
            return Step::Up;
        }
        self.drawn = place.map(|place| (place, now));
        match std::mem::take(&mut self.up) {
            true => Step::Leave,
            false => Step::Stay,
        }
    }

    /// There is no layer after all.
    #[cfg(target_os = "macos")]
    pub fn failed(&mut self) {
        self.up = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_micros(8_333);

    /// Draws the window at each refresh from `from` on with what `places`
    /// has, and gives what the layer did, by the refresh it did it at.
    fn steps(over: &mut Over<&'static str>, places: &[Option<&'static str>]) -> Vec<(usize, Step)> {
        let start = Instant::now();
        (places.iter().enumerate())
            .map(|(n, place)| (n, over.drawn(*place, start + TICK * n as u32)))
            .filter(|(_, step)| *step != Step::Stay)
            .collect()
    }

    #[test]
    fn it_comes_once_the_window_shows_the_same() {
        let mut over = Over::default();
        assert_eq!(steps(&mut over, &[Some("beside"); 9]), [(4, Step::Up)]);
    }

    #[test]
    fn it_never_goes_from_one_place_to_another() {
        // Maximised, turned, or anything else that moves the picture.
        let mut places = vec![Some("beside"); 6];
        places.extend([Some("maximised"); 6]);
        assert_eq!(
            steps(&mut Over::default(), &places),
            [(4, Step::Up), (6, Step::Leave), (10, Step::Up)]
        );
    }

    #[test]
    fn it_stays_away_while_the_place_moves_on() {
        let places = [Some("a"), Some("b"), Some("c"), Some("d"), Some("e")];
        let places = places.map(|p| [p; 3]).concat();
        assert_eq!(steps(&mut Over::default(), &places), []);
    }

    #[test]
    fn what_goes_over_it_takes_it_away_once() {
        let mut places = vec![Some("beside"); 6];
        places.extend([None; 6]);
        places.extend([Some("beside"); 6]);
        assert_eq!(
            steps(&mut Over::default(), &places),
            [(4, Step::Up), (6, Step::Leave), (16, Step::Up)]
        );
    }
}
