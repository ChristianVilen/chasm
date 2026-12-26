//! What is typed and pasted into a terminal, from when the viewer accepts
//! it until the shim has it.
//!
//! With a shim that takes numbered input (`Features::NUMBERED_INPUT`), an
//! event stays here until the shim acknowledges its number. When the
//! connection drops, what isn't acknowledged goes to the front of the queue
//! again, and what is typed meanwhile joins at the back. The next connection
//! first asks what the shim took, so everything reaches the program once and
//! in order. The queue is bounded: once it turns something away it takes
//! nothing more until it is empty, so that only the end of what was typed
//! can be missing.
//!
//! Mouse and focus events mean something only as they happen. They aren't
//! numbered, go to the connection they were made for in order with the rest,
//! and are dropped with it. A button the program saw pressed is released by
//! numbered input, so none stays held.
//!
//! An older shim gets each event at most once, on the connection it was
//! typed on, or on the first one if there was none yet.

use std::collections::VecDeque;

use chasm_shim_protocol::{
    Button, Features, InputEvent, Key, KeyKind, MAX_INPUT_TEXT, Mods, MouseKind, Request,
};

use super::{MAX_INPUT_BYTES, MAX_INPUT_EVENTS, SendError};

#[derive(Debug)]
struct Queued {
    /// Its number; none for what is dropped with its connection.
    seq: Option<u64>,
    event: InputEvent,
}

#[derive(Debug)]
pub(super) struct Input {
    /// Names this viewer, and those that take over from it, to the shim.
    viewer: u128,
    /// Whether the run's shim takes numbered input; `None` before the
    /// first connection to it.
    numbered: Option<bool>,
    /// The shim has answered for this viewer, so it knows it.
    known: bool,
    /// The number the next event gets.
    next: u64,
    /// Sent on this connection and not acknowledged, oldest first.
    sent: VecDeque<Queued>,
    waiting: VecDeque<Queued>,
    /// The cost of both.
    bytes: usize,
    /// Something was turned away since the queue was last empty.
    full: bool,
    /// The connection takes input: it is up, and the shim said how far it
    /// got.
    open: bool,
    /// The buttons the program saw pressed, and where.
    pressed: Vec<(Button, u16, u16)>,
}

impl Input {
    pub fn new() -> Self {
        Self {
            viewer: ulid::Ulid::generate().0,
            numbered: None,
            known: false,
            next: 1,
            sent: VecDeque::new(),
            waiting: VecDeque::new(),
            bytes: 0,
            full: false,
            open: false,
            pressed: Vec::new(),
        }
    }

    /// Whether what is typed without a connection waits for the next.
    pub fn outlives_connections(&self) -> bool {
        self.numbered != Some(false)
    }

    /// Whether nothing is waiting or unacknowledged.
    pub fn is_empty(&self) -> bool {
        self.sent.is_empty() && self.waiting.is_empty()
    }

    /// Queues `event`; `connected` says whether there is a connection.
    pub fn push(&mut self, event: InputEvent, connected: bool) -> Result<(), SendError> {
        match event {
            InputEvent::Mouse { .. } => {
                self.mouse(event, connected);
                return Ok(());
            }
            InputEvent::Focus(_) | InputEvent::Theme { .. } => {
                if connected {
                    self.queue(event, false);
                }
                return Ok(());
            }
            InputEvent::Key { .. } | InputEvent::Paste(_) | InputEvent::ImeCommit { .. } => {}
        }
        let bytes = input_bytes(&event);
        if bytes - FIXED > MAX_INPUT_TEXT {
            return Err(SendError::TooLarge);
        }
        self.full |= self.sent.len() + self.waiting.len() >= MAX_INPUT_EVENTS
            || self.bytes + bytes > MAX_INPUT_BYTES;
        if self.full {
            return Err(SendError::Full);
        }
        self.queue(event, true);
        Ok(())
    }

    /// Queues a mouse event for the connection there is. A release goes
    /// through whenever its press did; the others leave most of the queue
    /// to typing.
    fn mouse(&mut self, event: InputEvent, connected: bool) {
        let InputEvent::Mouse {
            col,
            row,
            button,
            kind,
            ..
        } = &event
        else {
            return;
        };
        let held = self.pressed.iter().position(|(b, ..)| b == button);
        if *kind == MouseKind::Release {
            if let Some(i) = held {
                self.pressed.swap_remove(i);
                self.queue(event, true);
            }
            return;
        }
        if !connected || self.waiting.len() >= MAX_INPUT_EVENTS / 4 {
            return;
        }
        let holds = matches!(button, Button::Left | Button::Middle | Button::Right);
        if holds && *kind == MouseKind::Press && held.is_none() {
            self.pressed.push((*button, *col, *row));
        }
        self.queue(event, false);
    }

    /// Queues a focus report, in place of one still waiting at the end.
    pub fn focus(&mut self, focused: bool) {
        let report = InputEvent::Focus(focused);
        match self.waiting.back_mut() {
            Some(Queued {
                event: last @ InputEvent::Focus(_),
                ..
            }) => *last = report,
            _ => self.queue(report, false),
        }
    }

    fn queue(&mut self, event: InputEvent, numbered: bool) {
        self.bytes += input_bytes(&event);
        let seq = (numbered && self.outlives_connections()).then(|| {
            self.next += 1;
            self.next - 1
        });
        self.waiting.push_back(Queued { seq, event });
    }

    /// A connection to the shim is up. One that takes numbered input is
    /// first to be sent what [`Self::resume`] returns.
    pub fn connected(&mut self, features: Features) {
        let numbered = features.contains(Features::NUMBERED_INPUT);
        self.numbered = Some(numbered);
        self.open = !numbered;
        if !numbered {
            // Typed before the first connection.
            let waiting = std::mem::take(&mut self.waiting);
            self.waiting = (waiting.into_iter())
                .flat_map(|q| fit(q.event, features))
                .map(|event| Queued { seq: None, event })
                .collect();
            self.recount();
        }
    }

    /// What names this viewer to a shim that takes numbered input.
    pub fn resume(&self) -> Option<Request> {
        let viewer = self.viewer;
        (self.numbered == Some(true)).then_some(Request::ResumeInput { viewer })
    }

    /// The shim said what it last took of this viewer.
    pub fn resumed(&mut self, taken: Option<u64>) {
        if taken.is_none() && self.known {
            // It forgot this viewer, so what it took of the queue can't be
            // known.
            self.clear();
            self.next = 1;
        }
        self.known = true;
        self.open = true;
        self.taken(taken.unwrap_or(0));
    }

    /// The shim has every event up to `seq`.
    pub fn taken(&mut self, seq: u64) {
        let has = |q: &Queued| q.seq.is_some_and(|n| n <= seq);
        while self.sent.front().is_some_and(has) {
            self.sent.pop_front();
        }
        // Those to be sent again that the shim got meanwhile.
        if self.waiting.front().is_some_and(has) {
            self.waiting.retain(|q| !has(q));
        }
        self.recount();
    }

    /// Everything sent and not acknowledged is to be sent again.
    pub fn send_again(&mut self) {
        while let Some(queued) = self.sent.pop_back() {
            self.waiting.push_front(queued);
        }
    }

    /// The next request for the connection's writer.
    pub fn next(&mut self) -> Option<Request> {
        if !self.open {
            return None;
        }
        let Queued { seq, event } = self.waiting.pop_front()?;
        let Some(seq) = seq else {
            self.bytes -= input_bytes(&event);
            self.full &= !self.is_empty();
            return Some(Request::Input(event));
        };
        self.sent.push_back(Queued {
            seq: Some(seq),
            event: event.clone(),
        });
        Some(Request::NumberedInput { seq, input: event })
    }

    /// The connection ended.
    pub fn disconnected(&mut self) {
        self.open = false;
        if self.numbered != Some(true) {
            if self.numbered.is_some() {
                self.clear();
            }
            return;
        }
        self.send_again();
        self.waiting.retain(|q| q.seq.is_some());
        for (button, col, row) in std::mem::take(&mut self.pressed) {
            let release = InputEvent::Mouse {
                col,
                row,
                button,
                kind: MouseKind::Release,
                mods: Mods::default(),
            };
            self.queue(release, true);
        }
        self.recount();
    }

    /// Drops everything: there is no program to give it to.
    pub fn clear(&mut self) {
        self.sent.clear();
        self.waiting.clear();
        self.pressed.clear();
        self.recount();
    }

    fn recount(&mut self) {
        let all = self.sent.iter().chain(&self.waiting);
        self.bytes = all.map(|q| input_bytes(&q.event)).sum();
        self.full &= !self.is_empty();
    }
}

const FIXED: usize = 16;

/// What an input event costs the queue: its text, plus a fixed amount.
pub fn input_bytes(event: &InputEvent) -> usize {
    FIXED
        + match event {
            InputEvent::Key { key, text, .. } => {
                let key_len = match key {
                    Key::Char(s) => s.len(),
                    _ => 0,
                };
                key_len + text.as_ref().map_or(0, String::len)
            }
            InputEvent::Paste(text) | InputEvent::ImeCommit { text } => text.len(),
            InputEvent::Mouse { .. } | InputEvent::Focus(_) | InputEvent::Theme { .. } => 0,
        }
}

/// `event` as a shim with `features` takes it: without key events, a
/// repeat is a press and a release isn't sent; without IME commits, a
/// commit is typed as one key per character.
pub fn fit(event: InputEvent, features: Features) -> Vec<InputEvent> {
    match event {
        InputEvent::Key { kind, .. }
            if kind != KeyKind::Press && !features.contains(Features::KEY_EVENTS) =>
        {
            let mut event = event;
            match &mut event {
                InputEvent::Key { kind, .. } if *kind == KeyKind::Repeat => {
                    *kind = KeyKind::Press;
                    vec![event]
                }
                _ => vec![],
            }
        }
        InputEvent::ImeCommit { text } if !features.contains(Features::IME_COMMIT) => text
            .chars()
            .map(|c| InputEvent::key(Key::Char(c.into()), Mods::default(), Some(c.into())))
            .collect(),
        event => vec![event],
    }
}
