//! What a device can do right now, found out by using it.

use std::fmt;

/// Something that can work or be missing independently of the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Capability {
    /// Touches, buttons and key presses.
    Input,
    /// The size and rotation of the screen in use.
    Screen,
    Rotation,
    /// The UI tree, and setting a field's value.
    Tree,
    /// Typing text that has no keys.
    Text,
}

impl Capability {
    pub const ALL: [Capability; 5] = [
        Capability::Input,
        Capability::Screen,
        Capability::Rotation,
        Capability::Tree,
        Capability::Text,
    ];
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Capability::Input => "input",
            Capability::Screen => "screen",
            Capability::Rotation => "rotation",
            Capability::Tree => "tree",
            Capability::Text => "text",
        })
    }
}

/// The answer for one [`Capability`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    /// A round trip through it worked.
    Available,
    /// What is missing or failed, by name.
    Unavailable(String),
}

/// The answers for all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities(pub Vec<(Capability, Availability)>);

impl Capabilities {
    pub fn get(&self, capability: Capability) -> Option<&Availability> {
        self.0
            .iter()
            .find(|(c, _)| *c == capability)
            .map(|(_, a)| a)
    }

    pub fn has(&self, capability: Capability) -> bool {
        self.get(capability) == Some(&Availability::Available)
    }
}
