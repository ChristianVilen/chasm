//! Which of a device's built-in screens is in use.
//!
//! A foldable has two, and SimulatorKit reports both as powered at all times.
//! The device keeps the one that isn't in use entirely black, so the pictures
//! themselves are the only evidence of which it is.

/// The screen to show, given which screens have anything but black on them.
/// `current` stays while it is lit, or while nothing is: an app that is all
/// black says nothing about the fold.
pub fn choose(current: usize, lit: impl IntoIterator<Item = bool>) -> usize {
    let mut other = None;
    for (index, lit) in lit.into_iter().enumerate() {
        if lit && index == current {
            return current;
        }
        if lit && other.is_none() {
            other = Some(index);
        }
    }
    other.unwrap_or(current)
}

/// Whether BGRA rows hold any pixel that isn't black, whatever its alpha.
pub fn any_lit<'a>(rows: impl IntoIterator<Item = &'a [u8]>) -> bool {
    rows.into_iter()
        .any(|row| row.as_chunks::<4>().0.iter().any(|p| p[..3] != [0, 0, 0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_lit_screen_and_stays_when_there_is_no_evidence() {
        assert_eq!(choose(0, [true, false]), 0);
        assert_eq!(choose(0, [false, true]), 1);
        assert_eq!(choose(1, [true, false]), 0);
        // Both are lit for a moment while the device unfolds.
        assert_eq!(choose(1, [true, true]), 1);
        assert_eq!(choose(1, [false, false]), 1);
    }

    #[test]
    fn opaque_black_is_not_lit() {
        assert!(!any_lit([&[0, 0, 0, 255, 0, 0, 0, 0][..]]));
        assert!(any_lit([&[0, 0, 0, 255][..], &[0, 0, 1, 255][..]]));
    }
}
