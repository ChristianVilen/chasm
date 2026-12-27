//! Whether the shell on the PTY waits at its prompt with nothing typed, as
//! far as its OSC 133 marks and the input sent to it tell.
//!
//! The marks alone don't say so: a shell sends them again when it redraws a
//! prompt that has a command after it, and one typed while a program ran
//! may be on the line when the next prompt comes. So what was typed counts
//! too, and where that can't tell, whether the cursor is still where the
//! prompt ended.

/// An OSC 133 mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// `A`: the prompt begins.
    Prompt,
    /// `B`: the prompt ended, and the line typed begins.
    Line,
    /// `C`: a command runs.
    Command,
    /// `D`: it ended.
    End,
}

impl Mark {
    pub fn of(kind: &[u8]) -> Option<Self> {
        match kind.first()? {
            b'A' => Some(Self::Prompt),
            b'B' => Some(Self::Line),
            b'C' => Some(Self::Command),
            b'D' => Some(Self::End),
            _ => None,
        }
    }
}

/// A place on the primary screen: the absolute line and the column.
pub type Place = (u64, usize);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    /// No mark came.
    #[default]
    Unmarked,
    Prompt,
    /// The line editor's, from this place on.
    Line(Place),
    /// Enter was sent, or a command ended.
    Busy,
    /// A command runs, until it ends.
    Runs,
}

/// How far the shell surely is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// At its prompt, with nothing typed.
    Prompt,
    /// At its prompt, with something typed.
    Typed,
    /// It never sent a mark.
    Unmarked,
    /// Elsewhere, or there is no telling.
    Elsewhere,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Prompt {
    phase: Phase,
    /// Something was typed at the prompt it is at.
    typed: bool,
    /// Something was typed since the last Enter at a prompt, which the
    /// program that ran may have left for the shell.
    ahead: bool,
    /// Enter was sent with something typed, which may have been for the
    /// line editor alone, such as a choice in a menu.
    unsure: bool,
}

impl Prompt {
    /// The shell sent `mark` with the cursor at `at`.
    pub fn mark(&mut self, mark: Mark, at: Place) {
        self.phase = match mark {
            // fish's `read` has a prompt of its own, with marks.
            Mark::Prompt | Mark::Line if self.phase == Phase::Runs => Phase::Runs,
            Mark::Prompt => Phase::Prompt,
            Mark::Line => Phase::Line(at),
            Mark::Command => {
                self.typed = false;
                self.unsure = false;
                Phase::Runs
            }
            Mark::End => Phase::Busy,
        };
    }

    /// `bytes` were typed.
    pub fn input(&mut self, bytes: &[u8]) {
        let enter = bytes.iter().position(|b| *b == b'\r');
        match (self.phase, enter) {
            (Phase::Prompt | Phase::Line(_), Some(at)) => {
                self.phase = Phase::Busy;
                self.unsure = self.typed || at > 0;
                self.typed = false;
                self.ahead = at + 1 < bytes.len();
            }
            (Phase::Prompt | Phase::Line(_), None) => self.typed = true,
            (Phase::Unmarked | Phase::Busy | Phase::Runs, _) => self.ahead = true,
        }
    }

    /// A command and Enter were sent to the empty line.
    pub fn ran(&mut self) {
        *self = Self {
            phase: Phase::Busy,
            ..Self::default()
        };
    }

    /// Where the shell is, the cursor being at `cursor` and the line editor
    /// taking pastes whole if `editing`.
    pub fn at(&self, cursor: Place, editing: bool) -> At {
        let sure = !self.ahead && !self.unsure;
        match self.phase {
            Phase::Unmarked => At::Unmarked,
            Phase::Prompt | Phase::Line(_) if self.typed => At::Typed,
            Phase::Line(at) if sure || at == cursor => At::Prompt,
            // fish marks only where the prompt begins.
            Phase::Prompt if sure && editing => At::Prompt,
            _ => At::Elsewhere,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: Place = (3, 2);
    const THERE: Place = (3, 9);

    /// A shell at its first prompt.
    fn at_prompt() -> Prompt {
        let mut prompt = Prompt::default();
        prompt.mark(Mark::Prompt, (3, 0));
        prompt.mark(Mark::Line, HERE);
        prompt
    }

    fn command(prompt: &mut Prompt) {
        prompt.mark(Mark::Command, (4, 0));
    }

    fn next(prompt: &mut Prompt) {
        prompt.mark(Mark::End, (5, 0));
        prompt.mark(Mark::Prompt, (5, 0));
        prompt.mark(Mark::Line, HERE);
    }

    #[test]
    fn a_shell_is_at_its_prompt_between_commands() {
        let mut prompt = Prompt::default();
        assert_eq!(prompt.at(HERE, true), At::Unmarked);
        prompt.mark(Mark::Prompt, (3, 0));
        assert_eq!(prompt.at(HERE, false), At::Elsewhere);
        prompt.mark(Mark::Line, HERE);
        assert_eq!(prompt.at(HERE, false), At::Prompt);
        // A job in the background may print.
        assert_eq!(prompt.at(THERE, false), At::Prompt);
        prompt.input(b"ls");
        assert_eq!(prompt.at(THERE, true), At::Typed);
        prompt.input(b"\r");
        assert_eq!(prompt.at(HERE, true), At::Elsewhere);
        command(&mut prompt);
        assert_eq!(prompt.at(HERE, true), At::Elsewhere);
        next(&mut prompt);
        assert_eq!(prompt.at(HERE, true), At::Prompt);
    }

    #[test]
    fn a_prompt_drawn_again_keeps_what_was_typed() {
        let mut prompt = at_prompt();
        prompt.input(b"rm -rf ");
        prompt.input(b"\x01");
        prompt.mark(Mark::Prompt, (3, 0));
        prompt.mark(Mark::Line, HERE);
        assert_eq!(prompt.at(HERE, true), At::Typed);
        // Enter may have gone to a menu.
        prompt.input(b"\t");
        prompt.input(b"\r");
        prompt.mark(Mark::Line, HERE);
        assert_eq!(prompt.at(THERE, true), At::Elsewhere);
    }

    #[test]
    fn what_was_typed_ahead_may_be_on_the_line() {
        let mut prompt = at_prompt();
        prompt.input(b"sudo ls\r");
        command(&mut prompt);
        prompt.input(b"secret\r");
        next(&mut prompt);
        assert_eq!(prompt.at(HERE, true), At::Prompt);
        assert_eq!(prompt.at(THERE, true), At::Elsewhere);
    }

    #[test]
    fn a_prompt_of_what_runs_isnt_the_shells() {
        let mut prompt = at_prompt();
        prompt.ran();
        command(&mut prompt);
        prompt.mark(Mark::Prompt, (5, 0));
        prompt.mark(Mark::Line, HERE);
        assert_eq!(prompt.at(HERE, true), At::Elsewhere);
        next(&mut prompt);
        assert_eq!(prompt.at(HERE, true), At::Prompt);
    }

    #[test]
    fn an_empty_line_entered_leads_to_an_empty_line() {
        let mut prompt = at_prompt();
        prompt.input(b"\r");
        assert_eq!(prompt.at(HERE, true), At::Elsewhere);
        prompt.mark(Mark::Prompt, (4, 0));
        prompt.mark(Mark::Line, HERE);
        assert_eq!(prompt.at(THERE, true), At::Prompt);
    }

    #[test]
    fn a_command_sent_isnt_followed_by_another_before_the_next_prompt() {
        let mut prompt = at_prompt();
        prompt.ran();
        assert_eq!(prompt.at(HERE, true), At::Elsewhere);
        command(&mut prompt);
        next(&mut prompt);
        assert_eq!(prompt.at(THERE, true), At::Prompt);
    }
}
