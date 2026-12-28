//! The fingers on a device's screen, told one by one, as the one gesture of
//! one or two fingers that its digitizer takes.

use chasm_device_input::geometry::{Edge, Point};
use chasm_device_input::input::Contacts;
use chasm_device_protocol::TouchPhase;

/// Where the gesture goes.
pub(crate) trait Digitizer {
    type Error;
    fn down(&mut self, contacts: Contacts, edge: Option<Edge>) -> Result<(), Self::Error>;
    fn move_to(&mut self, contacts: Contacts) -> Result<(), Self::Error>;
    /// Lifts all fingers where they are.
    fn up(&mut self) -> Result<(), Self::Error>;
    /// Why a finger can't be put down.
    fn refused(why: &str) -> Self::Error;
    /// The gesture of a finger is over.
    fn lost() -> Self::Error;
}

/// The digitizer doesn't tell its two fingers apart: once the first of two
/// is gone, the other's place is where the first one jumped to, and what was
/// pinched jumps with it. So a finger that is lifted stays down for the
/// device until the other one is lifted too, and both go at once, or moves.
pub(crate) struct Fingers<D> {
    pub digitizer: D,
    /// Those that the device knows of, in its order.
    down: Vec<Finger>,
}

struct Finger {
    name: u8,
    at: Point,
    /// Whoever moves it has lifted it.
    lifted: bool,
}

impl<D: Digitizer> Fingers<D> {
    pub fn new(digitizer: D) -> Self {
        Self {
            digitizer,
            down: Vec::new(),
        }
    }

    /// Forgets those of a device that went off.
    pub fn forget(&mut self) {
        self.down.clear();
    }

    pub fn touch(
        &mut self,
        name: u8,
        phase: TouchPhase,
        at: Point,
        edge: Option<Edge>,
    ) -> Result<(), D::Error> {
        let known = self.down.iter().position(|f| f.name == name && !f.lifted);
        match (phase, known) {
            (TouchPhase::Down, None) => self.put_down(name, at, edge),
            // That it was lifted never came.
            (TouchPhase::Down, Some(_)) => {
                self.down.clear();
                let _ = self.digitizer.up();
                self.put_down(name, at, edge)
            }
            (TouchPhase::Move, Some(i)) => {
                self.down[i].at = at;
                if let Some(other) = self.down.iter().position(|f| f.lifted) {
                    self.down.remove(other);
                    if other == 0 {
                        // The device would take it for the one that is gone.
                        let lifted = self.digitizer.up();
                        let begun = lifted.and_then(|()| self.begin(None));
                        if begun.is_err() {
                            self.down.clear();
                        }
                        return begun;
                    }
                }
                self.go_on()
            }
            (TouchPhase::Up | TouchPhase::Cancel, Some(i)) => {
                let moved = self.down[i].at != at;
                self.down[i].at = at;
                self.down[i].lifted = true;
                let moved = if moved { self.go_on() } else { Ok(()) };
                if self.down.iter().any(|f| !f.lifted) {
                    return moved;
                }
                self.down.clear();
                moved.and(self.digitizer.up())
            }
            // Its gesture was lost before.
            (_, None) => Err(D::lost()),
        }
    }

    fn put_down(&mut self, name: u8, at: Point, edge: Option<Edge>) -> Result<(), D::Error> {
        let finger = Finger {
            name,
            at,
            lifted: false,
        };
        if let Some(again) = self.down.iter().position(|f| f.lifted) {
            let was = std::mem::replace(&mut self.down[again], finger);
            let done = self.go_on();
            if done.is_err() {
                self.down[again] = was;
            }
            return done;
        }
        if self.down.len() == 2 {
            return Err(D::refused("a third finger"));
        }
        self.down.push(finger);
        let done = match self.down.len() {
            1 => self.begin(edge),
            _ => self.go_on(),
        };
        if done.is_err() {
            self.down.pop();
        }
        done
    }

    fn begin(&mut self, edge: Option<Edge>) -> Result<(), D::Error> {
        match self.contacts() {
            Some(contacts) => self.digitizer.down(contacts, edge),
            None => Ok(()),
        }
    }

    fn go_on(&mut self) -> Result<(), D::Error> {
        match self.contacts() {
            Some(contacts) => self.digitizer.move_to(contacts),
            None => Ok(()),
        }
    }

    fn contacts(&self) -> Option<Contacts> {
        match &self.down[..] {
            [] => None,
            [a] => Some(Contacts::One(a.at)),
            [a, b, ..] => Some(Contacts::Two(a.at, b.at)),
        }
    }
}

#[cfg(test)]
mod tests {
    use Contacts::{One, Two};
    use TouchPhase::{Down, Move, Up};

    use super::*;

    #[derive(Debug, PartialEq)]
    enum Told {
        Down(Contacts),
        Move(Contacts),
        Up,
    }

    #[derive(Default)]
    struct Heard(Vec<Told>);

    impl Digitizer for Heard {
        type Error = String;
        fn down(&mut self, contacts: Contacts, _: Option<Edge>) -> Result<(), String> {
            self.0.push(Told::Down(contacts));
            Ok(())
        }
        fn move_to(&mut self, contacts: Contacts) -> Result<(), String> {
            self.0.push(Told::Move(contacts));
            Ok(())
        }
        fn up(&mut self) -> Result<(), String> {
            self.0.push(Told::Up);
            Ok(())
        }
        fn refused(why: &str) -> String {
            why.to_owned()
        }
        fn lost() -> String {
            "lost".to_owned()
        }
    }

    fn p(x: f64) -> Point {
        Point::new(x, 50.0)
    }

    fn told(touches: &[(u8, TouchPhase, f64)]) -> Vec<Told> {
        let mut fingers = Fingers::new(Heard::default());
        for (name, phase, x) in touches {
            fingers.touch(*name, *phase, p(*x), None).unwrap();
        }
        fingers.digitizer.0
    }

    /// The first two of what the device hears of a pinch.
    fn both_down() -> [Told; 2] {
        [Told::Down(One(p(40.0))), Told::Move(Two(p(40.0), p(60.0)))]
    }

    #[test]
    fn two_fingers_leave_at_once_from_where_they_are() {
        for (first, second) in [((0, 40.0), (1, 60.0)), ((1, 60.0), (0, 40.0))] {
            let heard = told(&[
                (0, Down, 40.0),
                (1, Down, 60.0),
                (first.0, Up, first.1),
                (second.0, Up, second.1),
            ]);
            let [down, joined] = both_down();
            assert_eq!(heard, [down, joined, Told::Up]);
        }
    }

    #[test]
    fn one_that_stays_goes_on_without_a_jump() {
        let begun = [(0, Down, 40.0), (1, Down, 60.0)];
        let [down, joined] = both_down();
        let heard = told(&[&begun[..], &[(1, Up, 60.0), (0, Move, 41.0)]].concat());
        assert_eq!(heard, [down, joined, Told::Move(One(p(41.0)))]);

        // The second one would be taken for the first.
        let [down, joined] = both_down();
        let heard = told(&[&begun[..], &[(0, Up, 40.0), (1, Move, 61.0)]].concat());
        assert_eq!(heard, [down, joined, Told::Up, Told::Down(One(p(61.0)))]);

        let [down, joined] = both_down();
        let heard = told(&[&begun[..], &[(1, Up, 60.0), (1, Down, 70.0)]].concat());
        assert_eq!(heard, [down, joined, Told::Move(Two(p(40.0), p(70.0)))]);
    }

    #[test]
    fn a_finger_that_is_not_down_is_refused() {
        let mut fingers = Fingers::new(Heard::default());
        assert!(fingers.touch(0, Move, p(1.0), None).is_err());
        fingers.touch(0, Down, p(1.0), None).unwrap();
        fingers.touch(1, Down, p(2.0), None).unwrap();
        assert!(fingers.touch(2, Down, p(3.0), None).is_err());
        fingers.touch(0, Up, p(1.0), None).unwrap();
        assert!(fingers.touch(0, Move, p(1.0), None).is_err());
        fingers.forget();
        assert!(fingers.touch(1, Up, p(2.0), None).is_err());
    }
}
