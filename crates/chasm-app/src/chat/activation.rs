//! Which mounted chat owns input. The host decides a chat's [`Mode`]; the
//! chat only follows it, so two chats on screen never both take the
//! composer's focus or both mark their sessions seen.

use chasm_model::{TurnId, TurnState};

/// What a mounted chat lets the user do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// The selected chat, in view: an editable composer, request controls,
    /// and seen marks while its window is key.
    Active,
    /// The selected chat while a popup or sheet over it owns input: shown
    /// as it was, with nothing it can act on and no seen marks.
    Suspended,
    /// A chat that isn't selected: its transcript, and a way to ask for
    /// focus.
    #[default]
    ReadOnly,
}

impl Mode {
    /// The mode of a chat that is `selected` and in view, with an overlay
    /// that owns input or not.
    pub fn of(selected: bool, overlay: bool) -> Self {
        match (selected, overlay) {
            (false, _) => Self::ReadOnly,
            (true, true) => Self::Suspended,
            (true, false) => Self::Active,
        }
    }

    /// Whether a change from `self` to `next` saves the draft now: the
    /// composer stops being the one typed into.
    pub fn flushes_to(self, next: Self) -> bool {
        self == Self::Active && next != Self::Active
    }

    /// The turn to mark seen: the latest one, once over, while the chat is
    /// active in the key window.
    pub fn seen_turn(
        self,
        window_key: bool,
        turn: &TurnState,
        last_turn: Option<TurnId>,
    ) -> Option<TurnId> {
        match (turn, last_turn) {
            (TurnState::Idle {}, Some(seen)) if self == Self::Active && window_key => Some(seen),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Mode; 3] = [Mode::Active, Mode::Suspended, Mode::ReadOnly];

    fn idle() -> TurnState {
        TurnState::Idle {}
    }

    fn turn(n: u32) -> TurnId {
        TurnId {
            run: chasm_model::RunSeq(1),
            n,
        }
    }

    fn running(turn: TurnId) -> TurnState {
        TurnState::Running {
            turn,
            cause: chasm_model::TurnCause::Prompt {
                action: None,
                message: None,
            },
            since_ms: 0,
            work: chasm_model::WorkClock::start(0),
        }
    }

    #[test]
    fn only_selected_without_overlay_is_active() {
        assert_eq!(Mode::of(true, false), Mode::Active);
        assert_eq!(Mode::of(true, true), Mode::Suspended);
        assert_eq!(Mode::of(false, false), Mode::ReadOnly);
        assert_eq!(Mode::of(false, true), Mode::ReadOnly);
    }

    #[test]
    fn constructed_read_only_by_default() {
        assert_eq!(Mode::default(), Mode::ReadOnly);
    }

    #[test]
    fn flushes_once_on_leaving_active() {
        for from in ALL {
            for to in ALL {
                let expected = from == Mode::Active && to != Mode::Active;
                assert_eq!(from.flushes_to(to), expected, "{from:?} -> {to:?}");
            }
        }
    }

    #[test]
    fn seen_only_when_active_in_key_window_and_idle() {
        let seen = turn(3);
        assert_eq!(
            Mode::Active.seen_turn(true, &idle(), Some(seen)),
            Some(seen)
        );
        assert_eq!(Mode::Active.seen_turn(false, &idle(), Some(seen)), None);
        assert_eq!(Mode::Suspended.seen_turn(true, &idle(), Some(seen)), None);
        assert_eq!(Mode::ReadOnly.seen_turn(true, &idle(), Some(seen)), None);
        assert_eq!(
            Mode::Active.seen_turn(true, &running(turn(4)), Some(seen)),
            None
        );
        assert_eq!(Mode::Active.seen_turn(true, &idle(), None), None);
    }

    #[test]
    fn turn_over_behind_a_popup_is_seen_once_it_closes() {
        let seen = turn(7);
        // The popup opens over a running turn, which ends behind it.
        let mut mode = Mode::of(true, true);
        assert_eq!(mode.seen_turn(true, &idle(), Some(seen)), None);
        // Closing it makes the chat active again.
        mode = Mode::of(true, false);
        assert_eq!(mode.seen_turn(true, &idle(), Some(seen)), Some(seen));
    }
}
