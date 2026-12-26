//! What the pane says a device is at, from all it hears of it.

use chasm_device_protocol::journal::EndReason;
use chasm_device_protocol::{Availability, DeviceState, Power};
use gpui::SharedString;

use super::lease::{Card, Lease, NO_SCREEN, Offer};
use crate::fmt::capitalised;

/// How the connection to the shim is.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Connection {
    #[default]
    Connecting,
    Up,
    /// It was up before.
    Lost,
    Ended(EndReason),
    Unfit(SharedString),
}

/// How the device's picture is.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Picture {
    #[default]
    None,
    /// One is shown and its source is there for the next.
    Live,
    /// One is shown whose source is gone.
    Old,
    /// None can be had, and why. Only macOS has a source to refuse.
    Refused(SharedString),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Phase {
    /// There is no run to show.
    Held(Card),
    /// It is on the way to being shown and used, or to being off. Nothing it
    /// is at meanwhile is a state of its own.
    Coming(Card),
    Live,
    /// What is shown is the last picture there was; the device is looked for.
    Stale,
    Unavailable {
        message: SharedString,
        /// What a tool said of it, for whoever points at the message.
        detail: Option<SharedString>,
    },
    Ended {
        message: SharedString,
    },
}

impl Phase {
    pub fn of(
        lease: &Lease,
        connection: &Connection,
        state: Option<&DeviceState>,
        picture: &Picture,
        kind: &str,
    ) -> Self {
        match lease {
            Lease::Held(card) if !card.moves() => return Phase::Held(card.clone()),
            Lease::Held(card) | Lease::Early(_, card) => return Phase::Coming(card.clone()),
            Lease::Running(_) => {}
        }
        let coming = || Phase::Coming(Card::starting(kind, NO_SCREEN).offers([Offer::Cancel]));
        let seen = matches!(picture, Picture::Live | Picture::Old);
        match connection {
            Connection::Ended(EndReason::DeviceGone) => {
                return Phase::Ended {
                    message: "The device was deleted".into(),
                };
            }
            Connection::Ended(EndReason::Shutdown) => {
                return Phase::Ended {
                    message: "The device was closed".into(),
                };
            }
            Connection::Unfit(why) => {
                return Phase::Unavailable {
                    message: why.clone(),
                    detail: None,
                };
            }
            Connection::Lost if seen => return Phase::Stale,
            Connection::Lost => return coming(),
            Connection::Connecting => return coming(),
            Connection::Up => {}
        }
        let Some(state) = state else {
            return coming();
        };
        // chasmd is about to say that it can be used, or that it is checked
        // once more.
        if state.locked {
            return coming();
        }
        match state.power {
            Power::On => {}
            Power::Booting => return coming(),
            Power::Off => {
                return Phase::Unavailable {
                    message: "The device is turned off".into(),
                    detail: None,
                };
            }
            Power::ShuttingDown => {
                return Phase::Ended {
                    message: "The device is shutting down".into(),
                };
            }
        }
        match (picture, &state.capabilities.frames) {
            (Picture::Refused(why), _) => Phase::Unavailable {
                message: "The device's screen can't be shown".into(),
                detail: Some(capitalised(why).into()),
            },
            (_, Availability::Unavailable { why }) => Phase::Unavailable {
                message: "The device's screen can't be shown".into(),
                detail: (!why.is_empty()).then(|| capitalised(why).into()),
            },
            (Picture::Live, _) => Phase::Live,
            (Picture::Old, _) => Phase::Stale,
            (Picture::None, _) => coming(),
        }
    }

    pub fn is_live(&self) -> bool {
        *self == Phase::Live
    }
}

#[cfg(test)]
mod tests {
    use super::super::link::Target;
    use super::*;
    use chasm_device_protocol::Capabilities;

    fn on() -> DeviceState {
        DeviceState {
            power: Power::On,
            capabilities: Capabilities {
                frames: Availability::Available,
                ..Capabilities::default()
            },
            ..DeviceState::default()
        }
    }

    fn running() -> Lease {
        Lease::Running(Target {
            device_id: "d".into(),
            run_id: "r".into(),
        })
    }

    #[test]
    fn a_device_is_live_only_with_all_of_it_there() {
        let phase = |connection: &Connection, state: &DeviceState, picture: &Picture| {
            Phase::of(&running(), connection, Some(state), picture, "iPhone 18")
        };
        let (up, live) = (Connection::Up, Picture::Live);
        assert_eq!(phase(&up, &on(), &live), Phase::Live);
        assert_eq!(phase(&Connection::Lost, &on(), &live), Phase::Stale);
        assert_eq!(phase(&up, &on(), &Picture::Old), Phase::Stale);
        let booting =
            |phase| matches!(phase, Phase::Coming(card) if card.message == "Starting iPhone 18");
        assert!(booting(phase(&up, &on(), &Picture::None)));
        assert!(booting(phase(&Connection::Lost, &on(), &Picture::None)));
        assert!(booting(phase(&Connection::Connecting, &on(), &live)));
        for power in [Power::Off, Power::Booting, Power::ShuttingDown] {
            assert_ne!(
                phase(&up, &DeviceState { power, ..on() }, &live),
                Phase::Live
            );
        }
        let ended = phase(&Connection::Ended(EndReason::DeviceGone), &on(), &live);
        assert!(matches!(ended, Phase::Ended { .. }));
    }

    #[test]
    fn what_cannot_be_shown_says_why() {
        let blind = DeviceState {
            capabilities: Capabilities {
                frames: Availability::Unavailable {
                    why: "no frames in Xcode 40".into(),
                },
                ..Capabilities::default()
            },
            ..on()
        };
        let phase = Phase::of(
            &running(),
            &Connection::Up,
            Some(&blind),
            &Picture::None,
            "",
        );
        let Phase::Unavailable { detail, .. } = phase else {
            panic!("{phase:?}")
        };
        assert_eq!(detail.unwrap(), "No frames in Xcode 40");
    }

    /// Whatever the shim says of one that chasmd hasn't checked.
    #[test]
    fn nobody_uses_a_device_before_chasmd_lets_them() {
        let locked = DeviceState {
            locked: true,
            ..on()
        };
        let target = running().target().unwrap().clone();
        let early = Lease::Early(target, Card::busy("Starting"));
        for (lease, state) in [(early, on()), (running(), locked)] {
            for connection in [Connection::Up, Connection::Lost] {
                let phase = Phase::of(&lease, &connection, Some(&state), &Picture::Live, "");
                assert!(!phase.is_live(), "{phase:?}");
            }
        }
    }

    #[test]
    fn without_a_running_device_the_lease_says_it_all() {
        for (card, held) in [(Card::trouble("No"), true), (Card::busy("Starting"), false)] {
            let lease = Lease::Held(card.clone());
            let phase = Phase::of(&lease, &Connection::Up, Some(&on()), &Picture::Live, "");
            let expected = match held {
                true => Phase::Held(card),
                false => Phase::Coming(card),
            };
            assert_eq!(phase, expected);
        }
    }
}
