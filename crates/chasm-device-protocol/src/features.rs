//! What a connection's peers both know beyond the first version.

use serde::{Deserialize, Serialize};

use crate::{Action, Button, Doing, Event, InputEvent, Outside, Refusal, Request, StepPart};

/// Optional parts of the protocol, as a bit set. A client offers features
/// in `Hello` and the shim answers with those of them it uses on that
/// connection, which both sides then hold to. A bit a peer doesn't know is
/// preserved and never acknowledged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Features(pub u64);

impl Features {
    pub const EMPTY: Self = Self(0);
    /// [`Event::Frames`]: the client can receive the device's picture. Only
    /// a client that offers this learns the frame service's name.
    pub const FRAMES: Self = Self(1 << 0);
    /// A tap done twice, a drag that rests or goes to a share of a slider,
    /// and a pinch, as actions, and the steps that tell of a double tap, a drag or a pinch.
    pub const GESTURES: Self = Self(1 << 1);
    /// Steps that tell of the device's settings, of photos added to it and
    /// of an app that is quit.
    pub const SETTINGS: Self = Self(1 << 2);
    /// Every feature this build defines.
    pub const ALL: Self = Self::FRAMES.union(Self::GESTURES).union(Self::SETTINGS);

    pub const fn is_empty(&self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}

/// A message whose sending may depend on negotiated features. Matches are
/// exhaustive, so that a new variant has to state what it needs. A new
/// variant of an enum nested in a message ([`crate::Stop`],
/// [`crate::Power`], [`crate::InputEvent`] and the like) needs a feature
/// too, checked here on the messages that carry it. So does a new field that
/// changes what is done: a peer that doesn't know it would pass over it.
pub trait Gated {
    fn required_features(&self) -> Features;
}

impl Gated for Request {
    fn required_features(&self) -> Features {
        match self {
            Request::Input { event, .. } => match event {
                InputEvent::Button { button, .. } => needs(*button),
                InputEvent::Touch { .. }
                | InputEvent::Key { .. }
                | InputEvent::Text { .. }
                | InputEvent::Rotate { .. } => Features::EMPTY,
            },
            Request::Act(act) => match &act.action {
                Action::Button { button } => needs(*button),
                Action::Tap { twice: true, .. }
                | Action::Drag {
                    hold_ms: Some(_), ..
                }
                | Action::Drag {
                    rest_ms: Some(_), ..
                }
                | Action::Drag { share: Some(_), .. }
                | Action::Pinch { .. } => Features::GESTURES,
                Action::Tap { twice: false, .. }
                | Action::Drag {
                    hold_ms: None,
                    rest_ms: None,
                    share: None,
                    ..
                }
                | Action::Type { .. }
                | Action::Key { .. }
                | Action::Rotate { .. } => Features::EMPTY,
                Action::Wait { after } => match after {
                    None | Some(Outside::Launched { .. } | Outside::OpenedUrl { .. }) => {
                        Features::EMPTY
                    }
                },
            },
            Request::Step(step) => match &step.part {
                StepPart::Began { doing } => told_by(doing),
                StepPart::Awaits { .. } | StepPart::Ended { .. } => Features::EMPTY,
            },
            Request::Hello(_)
            | Request::Show { .. }
            | Request::CancelAct { .. }
            | Request::Release { .. }
            | Request::Tree { .. }
            | Request::Screenshot { .. }
            | Request::Tail { .. }
            | Request::Shutdown {}
            | Request::Pause { .. }
            | Request::Lock { .. }
            | Request::Copy { .. } => Features::EMPTY,
        }
    }
}

fn told_by(doing: &Doing) -> Features {
    match doing {
        Doing::Tap { twice: true, .. } | Doing::Drag { .. } | Doing::Pinch { .. } => {
            Features::GESTURES
        }
        Doing::Appearance { .. }
        | Doing::TextSize { .. }
        | Doing::Permission { .. }
        | Doing::Location { .. }
        | Doing::AddPhotos { .. }
        | Doing::Quit { .. } => Features::SETTINGS,
        Doing::Tap { twice: false, .. }
        | Doing::Type { .. }
        | Doing::Press { .. }
        | Doing::Scroll { .. }
        | Doing::Swipe { .. }
        | Doing::Back {}
        | Doing::Rotate {}
        | Doing::OpenUrl { .. }
        | Doing::Launch { .. }
        | Doing::Wait {} => Features::EMPTY,
    }
}

fn needs(button: Button) -> Features {
    match button {
        Button::Home
        | Button::Lock
        | Button::VolumeUp
        | Button::VolumeDown
        | Button::Action
        | Button::Keyboard => Features::EMPTY,
    }
}

impl Gated for Event {
    fn required_features(&self) -> Features {
        match self {
            Event::Frames { .. } => Features::FRAMES,
            Event::Refused { reason, .. } => match reason {
                Refusal::UnsupportedProtocol
                | Refusal::WrongChannel
                | Refusal::WrongRun
                | Refusal::StaleEpoch
                | Refusal::Fenced
                | Refusal::NotAllowed
                | Refusal::NotInControl
                | Refusal::Busy
                | Refusal::Unavailable
                | Refusal::Unsupported
                | Refusal::BadRequest => Features::EMPTY,
            },
            Event::Welcome(_)
            | Event::State(_)
            | Event::ActDone { .. }
            | Event::Tree { .. }
            | Event::Screenshot { .. }
            | Event::Copied { .. }
            | Event::Tailed(_)
            | Event::Ended { .. } => Features::EMPTY,
        }
    }
}
