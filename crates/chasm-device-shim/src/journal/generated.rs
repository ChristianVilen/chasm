//! Generated records and secrets: no secret is written, not even in part,
//! and every record says what it said otherwise.
//!
//! Texts are plain words with secrets among them. The letters of the secrets
//! are in nothing else, so one of them in a record is a part of a secret.

use chasm_device_protocol::journal::*;
use chasm_device_protocol::*;
use proptest::prelude::*;

use super::tests::{open, records};
use super::*;
use crate::secrets::Certainty;

/// Words of the format, which may be secrets too.
const WORDS: [&str; 12] = [
    "User", "Agent", "Info", "Error", "Home", "Down", "Settled", "Input", "entry", "Lapsed",
    "session", "boot",
];
const CUTS: [usize; 2] = [MAX_DETAIL, 256 << 10];

/// Part of a text.
#[derive(Clone, Debug)]
enum Piece {
    Plain(String),
    /// One of the secrets, whole.
    Secret(prop::sample::Index),
    /// Two of them, the end of one being the start of the other as far as
    /// that can be.
    Joined(prop::sample::Index, prop::sample::Index),
    /// As much as brings the text just before where it is cut.
    ToCut(prop::sample::Index, usize),
}

fn text() -> impl Strategy<Value = Vec<Piece>> {
    let any = any::<prop::sample::Index>;
    let piece = prop_oneof![
        4 => "[ -~]{0,12}".prop_map(Piece::Plain),
        3 => any().prop_map(Piece::Secret),
        2 => (any(), any()).prop_map(|(a, b)| Piece::Joined(a, b)),
        1 => (any(), 0..16usize).prop_map(|(cut, before)| Piece::ToCut(cut, before)),
    ];
    prop::collection::vec(piece, 0..6)
}

fn joined(a: &str, b: &str) -> String {
    let shared = |n: &usize| a.is_char_boundary(a.len() - n) && b.starts_with(&a[a.len() - n..]);
    let most = (0..a.len().min(b.len())).rev().find(shared).unwrap_or(0);
    format!("{a}{}", &b[most..])
}

fn spell(pieces: &[Piece], secrets: &[String]) -> String {
    let mut text = String::new();
    for piece in pieces {
        match piece {
            Piece::Plain(plain) => text.push_str(plain),
            Piece::Secret(at) => text.push_str(at.get(secrets)),
            Piece::Joined(a, b) => text.push_str(&joined(a.get(secrets), b.get(secrets))),
            Piece::ToCut(cut, before) => {
                let to = cut.get(&CUTS) - before;
                text.push_str(&".".repeat(to.saturating_sub(text.len())));
            }
        }
    }
    text
}

/// Every kind of entry, with `t` in all its free text.
fn entries(t: &[String; 4]) -> Vec<Entry> {
    let some = |i: usize| Some(t[i].clone());
    let agent = Actor::Agent {
        session: "session".into(),
        turn: Some("User".into()),
    };
    let element = ElementRef {
        id: 7,
        class: "Home".into(),
        identifier: some(0),
        label: some(1),
    };
    let node = |traits| Node {
        element: element.clone(),
        kind: "Input".into(),
        value: some(2),
        placeholder: some(3),
        traits: Traits(traits),
        ..Node::default()
    };
    let selector = Selector {
        identifier: some(0),
        label: some(1),
        class: Some("Home".into()),
        text: some(2),
    };
    let started = |action| Entry::ActionStarted {
        id: 1,
        actor: agent.clone(),
        action,
        step: Some(2),
    };
    let step = |part| {
        Entry::Step(Step {
            id: 2,
            actor: agent.clone(),
            part,
        })
    };
    let began = |doing| step(StepPart::Began { doing });
    let finished = |stop| {
        let result = ActionResult {
            diff: TreeDiff {
                added: vec![node(0), node(Traits::SECURE)],
                removed: vec![node(0)],
                changed: vec![Change {
                    before: node(Traits::SECURE),
                    after: node(0),
                }],
                moved: vec![element.clone()],
                truncated: false,
            },
            noisy: vec![element.clone()],
            errors: t.to_vec(),
            times: vec![1; t.len()],
            ..ActionResult::stopped(stop, Delivered::Partly)
        };
        Entry::ActionFinished {
            id: 1,
            result: Box::new(result),
        }
    };
    let input = |event, error| Entry::Input {
        actor: Actor::User,
        action: None,
        event,
        error,
    };
    vec![
        Entry::Lost { count: 3 },
        Entry::Device(DeviceEntry {
            model: "Home".into(),
            system: "boot".into(),
            ..DeviceEntry::default()
        }),
        Entry::Control {
            from: Some(agent.clone()),
            to: Some(Actor::User),
            cause: ControlCause::Lapsed,
        },
        input(
            InputEvent::Text {
                text: t[0].as_str().into(),
            },
            some(1),
        ),
        input(
            InputEvent::Button {
                button: Button::Home,
                phase: Press::Down,
            },
            None,
        ),
        Entry::SecureInput {
            actor: agent.clone(),
            action: Some(1),
        },
        started(ActionNote::Tap {
            target: Some(Target::Element(element.clone())),
            twice: true,
        }),
        started(ActionNote::Pinch {
            target: Some(Target::Match(selector.clone())),
            scale: 2.0,
        }),
        started(ActionNote::Drag {
            from: Some(Target::Match(selector.clone())),
            to: Some(Target::Element(element.clone())),
        }),
        started(ActionNote::Type {
            target: Some(Target::Match(selector)),
        }),
        started(ActionNote::Wait {
            after: Some(Outside::OpenedUrl { url: t[0].clone() }),
        }),
        Entry::Aimed {
            action: 1,
            aim: Aim {
                element: Some(element.clone()),
                frame: Some(Rect::default()),
                at: Point::new(1., 2.),
                hold_ms: Some(500),
                second: Some(Point::new(3., 4.)),
            },
        },
        began(Doing::Tap {
            on: some(0),
            hold: true,
            twice: false,
        }),
        began(Doing::Drag {
            from: some(0),
            to: some(1),
        }),
        began(Doing::Pinch {
            on: some(2),
            out: true,
        }),
        began(Doing::Appearance {
            to: Appearance::Dark,
        }),
        began(Doing::TextSize { to: t[0].clone() }),
        began(Doing::Permission {
            service: t[1].clone(),
            app: t[2].clone(),
            to: Permission::ToAsk,
        }),
        began(Doing::Location { to: some(3) }),
        began(Doing::AddPhotos {
            photos: 2,
            videos: 1,
        }),
        began(Doing::Quit { app: t[3].clone() }),
        began(Doing::Type { into: some(1) }),
        began(Doing::Press { key: some(2) }),
        began(Doing::Scroll {
            to: Side::Down,
            until: some(3),
        }),
        began(Doing::Swipe {
            to: Side::Left,
            on: some(0),
        }),
        began(Doing::OpenUrl { url: t[1].clone() }),
        began(Doing::Launch { app: t[2].clone() }),
        step(StepPart::Awaits {
            expected: Expected {
                text: t[3].clone(),
                gone: true,
            },
        }),
        step(StepPart::Ended {
            met: Some(false),
            not_done: Some(format!("Nothing says {:?}. {}", t[0], t[1])),
            unsure: Some(t[1].clone()),
        }),
        finished(Stop::Settled),
        finished(Stop::TakenOver { by: Actor::User }),
        finished(Stop::Failed {
            error: t[0].clone(),
        }),
        finished(Stop::Stale {
            detail: t[1].clone(),
        }),
        finished(Stop::Unavailable { why: t[2].clone() }),
        Entry::Tree(Box::new(UiTree {
            app: Some("boot".into()),
            nodes: vec![node(0), node(Traits::SECURE)],
            ..UiTree::default()
        })),
        Entry::Log(LogLine {
            level: LogLevel::Error,
            process: "Agent".into(),
            subsystem: t[0].clone(),
            category: t[1].clone(),
            message: t[2].clone(),
        }),
        Entry::LogsDropped { count: 2 },
        Entry::Crash(Crash {
            process: "Agent".into(),
            bundle: Some("session".into()),
            reason: t[0].clone(),
            frames: vec![t[2].clone()],
            file: Some("Home".into()),
            report: t[1].clone(),
        }),
        Entry::Media(MediaEntry::Screenshot {
            file: "Home".into(),
        }),
        Entry::Paused { paused: false },
    ]
}

/// An entry without its free text and the lists that are cut with it.
fn shape(entry: &Entry) -> String {
    let mut entry = entry.clone();
    let bare = |e: &mut ElementRef| (e.identifier, e.label) = (None, None);
    let bare_node = |n: &mut Node| {
        bare(&mut n.element);
        (n.value, n.placeholder) = (None, None);
    };
    let bare_selector = |s: &mut Selector| (s.identifier, s.label, s.text) = (None, None, None);
    let bare_target = |t: &mut Option<Target>| match t {
        Some(Target::Element(e)) => bare(e),
        Some(Target::Match(s)) => bare_selector(s),
        _ => {}
    };
    match &mut entry {
        Entry::Input { event, error, .. } => {
            *error = None;
            if let InputEvent::Text { text } = event {
                text.0.clear();
            }
        }
        Entry::ActionStarted { action, .. } => match action {
            ActionNote::Tap { target, .. }
            | ActionNote::Pinch { target, .. }
            | ActionNote::Type { target } => bare_target(target),
            ActionNote::Drag { from, to } => [from, to].into_iter().for_each(bare_target),
            ActionNote::Wait {
                after: Some(Outside::OpenedUrl { url }),
            } => url.clear(),
            _ => {}
        },
        Entry::Aimed { aim, .. } => aim.element.iter_mut().for_each(bare),
        Entry::Step(step) => step.part.texts().for_each(String::clear),
        Entry::ActionFinished { result, .. } => {
            match &mut result.stop {
                Stop::Stale { detail: text }
                | Stop::Unavailable { why: text }
                | Stop::Failed { error: text } => text.clear(),
                _ => {}
            }
            let diff = &mut result.diff;
            diff.added.iter_mut().for_each(bare_node);
            diff.removed.iter_mut().for_each(bare_node);
            for change in &mut diff.changed {
                bare_node(&mut change.before);
                bare_node(&mut change.after);
            }
            diff.moved.iter_mut().for_each(bare);
            result.noisy.iter_mut().for_each(bare);
            result.errors.iter_mut().for_each(String::clear);
        }
        Entry::Tree(tree) => tree.nodes.iter_mut().for_each(bare_node),
        Entry::Log(line) => {
            for text in [&mut line.subsystem, &mut line.category, &mut line.message] {
                text.clear();
            }
        }
        Entry::Crash(crash) => {
            crash.reason.clear();
            crash.frames.iter_mut().for_each(String::clear);
            crash.report.clear();
        }
        _ => {}
    }
    format!("{entry:?}")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn no_part_of_a_secret_is_written_and_every_record_keeps_its_shape(
        secrets in prop::collection::vec("[λΨЖ]{2,8}", 1..6),
        sure in prop::collection::vec(any::<bool>(), 6),
        words in prop::sample::subsequence(WORDS.to_vec(), 0..=WORDS.len()),
        texts in prop::array::uniform4(text()),
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let (journal, _) = open(tmp.path());
        for (secret, sure) in secrets.iter().zip(&sure) {
            let certainty = if *sure { Certainty::Sure } else { Certainty::Possible };
            journal.secrets().learn(secret, certainty);
        }
        for word in &words {
            journal.secrets().learn(word, Certainty::Sure);
        }
        let given = entries(&texts.map(|t| spell(&t, &secrets)));
        for entry in &given {
            journal.append_input(entry.clone(), Privacy::Open).unwrap();
        }
        let read = records(tmp.path());
        // Not the file's bytes: a checksum can look like a letter.
        let written = serde_json::to_string(&read).unwrap();
        for letter in ['λ', 'Ψ', 'Ж'] {
            prop_assert!(!written.contains(letter));
        }
        prop_assert!(matches!(read[0].entry, Entry::Header(_)));
        // Another segment may have begun.
        let is_header = |r: &&Record| matches!(r.entry, Entry::Header(_));
        let read: Vec<_> = read.iter().filter(|r| !is_header(r)).collect();
        prop_assert_eq!(read.len(), given.len());
        for (given, read) in given.iter().zip(read) {
            prop_assert_eq!(shape(given), shape(&read.entry));
            prop_assert_eq!(read.kind, given.kind());
        }
        drop(journal);
        let (_, recovered) = open(tmp.path());
        prop_assert_eq!(recovered.at.control, Some(Actor::User));
        prop_assert_eq!(recovered.at.device.model, "Home");
    }
}
