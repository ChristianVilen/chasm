//! Steps: what somebody does to a device by one command, for people to
//! follow, live and looking back.
//!
//! An [`crate::Action`] says what the device is given. A step says what that
//! is for, and how it came out by the lights of whoever asked for it. It may
//! take several actions, as scrolling until something shows does, or none,
//! as when what was to be tapped isn't there.

use serde::{Deserialize, Serialize};

use crate::{Actor, ElementRef, Point, Rect, clip, is_default};

/// Something to know of a step. Those of one step have its `id`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub id: u128,
    pub actor: Actor,
    pub part: StepPart,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StepPart {
    /// It begins. The actions it takes come after, with its `id` as
    /// [`crate::Act::step`].
    Began { doing: Doing },
    /// All is done but for what it is to lead to, which is waited for. It
    /// isn't told before, when what is typed isn't yet known as a secret.
    Awaits { expected: Expected },
    /// It is over.
    Ended {
        /// Whether what was expected came, if anything was.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        met: Option<bool>,
        /// Why it couldn't be done, if it couldn't.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        not_done: Option<String>,
        /// What isn't as it was to be, or isn't known to be, although it was
        /// done, such as `Only 1 of 2 photos came into the library`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unsure: Option<String>,
    },
}

/// What a step does. Names are as whoever asked for it put them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Doing {
    Tap {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
        /// The finger stays down for longer than in a plain tap.
        #[serde(default, skip_serializing_if = "is_default")]
        hold: bool,
        /// A double tap.
        #[serde(default, skip_serializing_if = "is_default")]
        twice: bool,
    },
    Drag {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    Pinch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
        /// The fingers part, which makes things larger.
        #[serde(default, skip_serializing_if = "is_default")]
        out: bool,
    },
    /// What is typed is in the [`crate::journal::Entry::Input`] of its
    /// action, if it may be known.
    Type {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        into: Option<String>,
    },
    Press {
        /// Absent for a key that enters text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    Scroll {
        /// Where the content to see lies.
        to: Side,
        /// What it goes on until.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
    },
    Swipe {
        /// Where the finger goes.
        to: Side,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<String>,
    },
    Back {},
    Rotate {},
    OpenUrl {
        url: String,
    },
    Launch {
        /// The app's name.
        app: String,
    },
    Wait {},
    Appearance {
        to: Appearance,
    },
    TextSize {
        /// The system's name of it.
        to: String,
    },
    Permission {
        /// What it is for, by the system's name.
        service: String,
        /// The app's name.
        app: String,
        to: Permission,
    },
    Location {
        /// The place, or none for one that isn't pretended anymore.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    AddPhotos {
        #[serde(default, skip_serializing_if = "is_default")]
        photos: u32,
        #[serde(default, skip_serializing_if = "is_default")]
        videos: u32,
    },
    Quit {
        /// The app's name.
        app: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Permission {
    Allowed,
    Denied,
    /// The app is to ask for it, as if it never had.
    ToAsk,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Up,
    Down,
    Left,
    Right,
}

/// What the screen is to say, or to say no more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expected {
    pub text: String,
    #[serde(default, skip_serializing_if = "is_default")]
    pub gone: bool,
}

impl StepPart {
    /// Every text in it.
    pub fn texts(&mut self) -> impl Iterator<Item = &mut String> {
        let mut second = None;
        let text = match self {
            StepPart::Began { doing } => match doing {
                Doing::Drag { from, to } => {
                    second = to.as_mut();
                    from.as_mut()
                }
                Doing::Permission {
                    service,
                    app,
                    to: _,
                } => {
                    second = Some(app);
                    Some(service)
                }
                Doing::Tap { on: text, .. }
                | Doing::Type { into: text }
                | Doing::Press { key: text }
                | Doing::Scroll { until: text, .. }
                | Doing::Swipe { on: text, .. }
                | Doing::Pinch { on: text, .. }
                | Doing::Location { to: text } => text.as_mut(),
                Doing::OpenUrl { url: text }
                | Doing::Launch { app: text }
                | Doing::TextSize { to: text }
                | Doing::Quit { app: text } => Some(text),
                Doing::Back {}
                | Doing::Rotate {}
                | Doing::Wait {}
                | Doing::Appearance { .. }
                | Doing::AddPhotos { .. } => None,
            },
            StepPart::Awaits { expected } => Some(&mut expected.text),
            StepPart::Ended {
                met: _,
                not_done,
                unsure,
            } => {
                second = unsure.as_mut();
                not_done.as_mut()
            }
        };
        text.into_iter().chain(second)
    }

    pub fn clip(&mut self) {
        self.texts().for_each(clip);
    }
}

/// Where an action's finger is about to go. It is recorded once the target
/// is found, just before the device gets the first touch.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Aim {
    /// Absent if it is aimed at a place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element: Option<ElementRef>,
    /// The part of the element that shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<Rect>,
    pub at: Point,
    /// How long the finger is to rest there, if that is longer than in a
    /// plain tap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_ms: Option<u32>,
    /// Where the second finger of a pinch is about to go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second: Option<Point>,
}
