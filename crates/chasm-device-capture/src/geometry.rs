//! Which way up a screen is and how large its picture is.

/// How the interface is turned, as `UIInterfaceOrientation` numbers it.
///
/// A simulator's framebuffer keeps the screen's own (portrait) layout however
/// the interface is turned; every picture this crate hands out is upright.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Orientation {
    #[default]
    Portrait,
    PortraitUpsideDown,
    LandscapeRight,
    LandscapeLeft,
}

impl Orientation {
    /// From the raw value. A screen that hasn't said yet reports 0, which
    /// counts as portrait, as does any value this build doesn't know.
    pub fn from_raw(raw: u32) -> Self {
        match raw {
            2 => Self::PortraitUpsideDown,
            3 => Self::LandscapeRight,
            4 => Self::LandscapeLeft,
            _ => Self::Portrait,
        }
    }

    pub fn raw(self) -> u32 {
        match self {
            Self::Portrait => 1,
            Self::PortraitUpsideDown => 2,
            Self::LandscapeRight => 3,
            Self::LandscapeLeft => 4,
        }
    }

    pub fn is_landscape(self) -> bool {
        matches!(self, Self::LandscapeRight | Self::LandscapeLeft)
    }

    /// The upright size of a framebuffer of `width` by `height`.
    pub fn upright(self, width: u32, height: u32) -> (u32, u32) {
        if self.is_landscape() {
            (height, width)
        } else {
            (width, height)
        }
    }
}

/// The screen being captured and its upright picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    /// SimulatorKit's screen ID. A foldable's two built-in screens differ
    /// here; it changes when the device is folded or unfolded.
    pub screen: u32,
    /// Upright size in the screen's own pixels.
    pub width: u32,
    pub height: u32,
    pub orientation: Orientation,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_values_round_trip_and_unknown_ones_are_portrait() {
        for raw in 1..=4 {
            assert_eq!(Orientation::from_raw(raw).raw(), raw);
        }
        assert_eq!(Orientation::from_raw(0), Orientation::Portrait);
        assert_eq!(Orientation::from_raw(9), Orientation::Portrait);
        assert_eq!(Orientation::LandscapeLeft.upright(10, 20), (20, 10));
        assert_eq!(Orientation::PortraitUpsideDown.upright(10, 20), (10, 20));
    }
}
