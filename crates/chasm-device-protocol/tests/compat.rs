//! What builds of different ages say to each other.

use chasm_device_protocol::journal::{Cursor, EndReason, Entry, Kinds, Record};
use chasm_device_protocol::*;
use chasm_shim_protocol::{encode_msg, framing};
use ciborium::Value;
use serde::Serialize;

fn actor() -> Actor {
    Actor::Agent {
        session: "s".into(),
        turn: Some("t".into()),
    }
}

fn payload(message: &impl Serialize) -> Vec<u8> {
    encode_msg(message).unwrap()[framing::HEADER_LEN..].to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hello() -> Request {
    Request::Hello(Hello {
        protocol: 1,
        channel: "stable".into(),
        role: Role::Daemon,
        epoch: 3,
        device_id: "d".into(),
        run_id: "r".into(),
        features: Features::FRAMES,
    })
}

/// The bytes of the first version. A change here breaks running shims.
#[test]
fn the_first_version_is_frozen() {
    let touch = Request::Input {
        actor: Actor::User,
        event: InputEvent::Touch {
            finger: 1,
            phase: TouchPhase::Down,
            at: Point::new(1.5, 2.0),
            edge: None,
        },
    };
    let ended = Event::Ended {
        reason: EndReason::Shutdown,
    };
    let record = Record::new(7, 9, Entry::Lost { count: 2 });
    let text = |json: &str| json.to_owned();
    let shown = [
        diagnostic(&hello()),
        diagnostic(&touch),
        diagnostic(&Request::Shutdown {}),
        diagnostic(&ended),
        diagnostic(&record),
    ];
    assert_eq!(
        shown,
        [
            text(
                "{Hello: {protocol: 1, channel: stable, role: Daemon, epoch: 3, \
                 device_id: d, run_id: r, features: 1}}"
            ),
            text(
                "{Input: {actor: User, event: {Touch: {finger: 1, phase: Down, \
                 at: {x: 1.5, y: 2}}}}}"
            ),
            text("{Shutdown: {}}"),
            text("{Ended: {reason: Shutdown}}"),
            text("{seq: 7, t: 9, kind: 1, entry: {Lost: {count: 2}}}"),
        ]
    );
    assert_eq!(
        hex(&payload(&Request::Shutdown {})),
        "a16853687574646f776ea0"
    );
}

/// A message as text, by its encoded names and values.
fn diagnostic(message: &impl Serialize) -> String {
    fn show(value: &Value) -> String {
        match value {
            Value::Integer(i) => i128::from(*i).to_string(),
            Value::Float(f) => f.to_string(),
            Value::Text(text) => text.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Null => "null".to_owned(),
            Value::Array(items) => {
                let items: Vec<_> = items.iter().map(show).collect();
                format!("[{}]", items.join(", "))
            }
            Value::Map(entries) => {
                let entries: Vec<_> = entries
                    .iter()
                    .map(|(k, v)| format!("{}: {}", show(k), show(v)))
                    .collect();
                format!("{{{}}}", entries.join(", "))
            }
            other => format!("{other:?}"),
        }
    }
    show(&Value::serialized(message).unwrap())
}

/// Gives every struct in `value` a field from the future.
fn extend(value: &mut Value) {
    match value {
        Value::Map(entries) => {
            entries.iter_mut().for_each(|(_, v)| extend(v));
            // A map of one entry is an enum's variant.
            if entries.len() != 1 {
                entries.push((Value::Text("from_the_future".into()), Value::Bool(true)));
            }
        }
        Value::Array(items) => items.iter_mut().for_each(extend),
        _ => {}
    }
}

#[test]
fn fields_from_a_newer_build_are_passed_over() {
    let act = Request::Act(Box::new(Act {
        id: 1 << 100,
        actor: actor(),
        action: Action::Type {
            target: Some(Target::Element(ElementRef::default())),
            text: "x".into(),
            replace: true,
            secret: true,
        },
        expect: Some(Expectation::Appears(Selector::identifier("i"))),
        limit_ms: Some(1),
        step: Some(2),
    }));
    let step = Request::Step(Box::new(Step {
        id: 2,
        actor: actor(),
        part: StepPart::Ended {
            met: Some(true),
            not_done: None,
            unsure: None,
        },
    }));
    let mut state = DeviceState {
        control: Some(actor()),
        ..DeviceState::default()
    };
    state.capabilities.touch = Availability::Available;
    for request in [hello(), act, step] {
        let mut value = Value::serialized(&request).unwrap();
        extend(&mut value);
        assert_ne!(value, Value::serialized(&request).unwrap());
        let read: Request = framing::decode_msg(&payload(&value)).unwrap();
        assert_eq!(read, request);
    }
    let event = Event::State(Box::new(state));
    let mut value = Value::serialized(&event).unwrap();
    extend(&mut value);
    let read: Event = framing::decode_msg(&payload(&value)).unwrap();
    assert_eq!(read, event);
}

#[test]
fn what_an_older_build_leaves_out_has_a_meaning() {
    /// The least a peer of protocol 1 may send.
    #[derive(Serialize)]
    enum Old {
        State { power: Power },
    }
    let read: Event = framing::decode_msg(&payload(&Old::State { power: Power::On })).unwrap();
    let Event::State(state) = read else {
        panic!("{read:?}");
    };
    assert_eq!(state.power, Power::On);
    // Nothing is taken to work that wasn't said to.
    let Availability::Unavailable { why } = &state.capabilities.touch else {
        panic!("{state:?}");
    };
    assert_eq!(why, "not reported");
}

#[test]
fn a_record_from_a_newer_build_costs_only_itself() {
    #[derive(Serialize)]
    enum NewEntry {
        Folded { angle: u32 },
    }
    #[derive(Serialize)]
    struct NewRecord {
        seq: u64,
        t: u64,
        kind: u64,
        entry: NewEntry,
    }
    let mut frames = encode_msg(&NewRecord {
        seq: 1,
        t: 10,
        kind: 1 << 40,
        entry: NewEntry::Folded { angle: 90 },
    })
    .unwrap();
    let known = Record::new(2, 20, Entry::Lost { count: 1 });
    frames.extend(encode_msg(&known).unwrap());
    let chunk = journal::Chunk {
        frames,
        next_seq: 3,
        end: true,
        gap: None,
    };
    let records = chunk.records().unwrap();
    assert_eq!((records[0].seq, records[0].t), (1, 10));
    assert_eq!(records[0].kind, Kinds(1 << 40));
    assert_eq!(records[0].entry, Entry::Unknown);
    assert_eq!(records[1], known);
    // Whoever asks for everything gets it too.
    assert!(Kinds::default().intersects(records[0].kind));
}

#[test]
fn a_gated_message_needs_its_feature() {
    let frames = Event::Frames { service: None };
    let mut out = Vec::new();
    let refused = write_gated(&mut out, Features::EMPTY, &frames).unwrap_err();
    assert!(matches!(refused, Error::NotNegotiated(Features::FRAMES)));
    assert!(!refused.is_fatal() && out.is_empty());
    write_gated(&mut out, Features::FRAMES, &frames).unwrap();
    assert_eq!(read_msg(&mut out.as_slice()).unwrap(), Some(frames));
}

/// The largest tree and result there can be still fit in a message.
#[test]
fn the_largest_messages_fit() {
    let long = || Some("ü".repeat(10_000));
    let node = |id| Node {
        element: ElementRef {
            id,
            class: long().unwrap(),
            identifier: long(),
            label: long(),
        },
        kind: long().unwrap(),
        parent: Some(0),
        value: long(),
        placeholder: long(),
        frame: Rect {
            x: 0.1,
            y: 0.1,
            width: 0.1,
            height: 0.1,
        },
        traits: Traits(u32::MAX),
    };
    let mut small = node(0);
    small.element = ElementRef::default();
    (small.value, small.placeholder) = (None, None);
    for nodes in [(0..200).map(node).collect::<Vec<_>>(), vec![small; 100_000]] {
        let mut tree = UiTree {
            nodes: nodes.clone(),
            ..UiTree::default()
        };
        tree.bound();
        assert!(tree.truncated && !tree.nodes.is_empty());
        let mut out = Vec::new();
        let event = Event::Tree {
            req: 1,
            tree: Box::new(tree),
        };
        write_gated(&mut out, Features::EMPTY, &event).unwrap();

        let mut result = ActionResult {
            stop: Stop::Failed {
                error: long().unwrap(),
            },
            noisy: nodes.iter().map(|n| n.element.clone()).collect(),
            errors: vec![long().unwrap(); 1000],
            unseen: vec![
                Unseen {
                    why: long().unwrap(),
                    ..Unseen::default()
                };
                1000
            ],
            diff: TreeDiff {
                added: nodes.clone(),
                removed: nodes.clone(),
                changed: nodes
                    .iter()
                    .map(|n| Change {
                        before: n.clone(),
                        after: n.clone(),
                    })
                    .collect(),
                moved: nodes.iter().map(|n| n.element.clone()).collect(),
                truncated: false,
            },
            ..ActionResult::stopped(Stop::Settled, Delivered::All)
        };
        result.bound();
        assert!(result.diff.truncated);
        let mut out = Vec::new();
        let event = Event::ActDone {
            id: u128::MAX,
            result: Box::new(result),
        };
        write_gated(&mut out, Features::EMPTY, &event).unwrap();
        // With room for the record and chunk around it.
        assert!(out.len() < MAX_MESSAGE - (64 << 10), "{}", out.len());
    }
}

#[test]
fn typed_text_isnt_printed() {
    let request = Request::Input {
        actor: Actor::User,
        event: InputEvent::Text {
            text: "hunter2".into(),
        },
    };
    let service = FrameService {
        name: "secret-name".into(),
        version: 1,
    };
    let printed = format!("{request:?} {service:?} {:?}", Cursor::End);
    assert!(!printed.contains("hunter2") && !printed.contains("secret-name"));
}

fn act(action: Action) -> Request {
    Request::Act(Box::new(Act {
        id: 1,
        actor: Actor::User,
        action,
        expect: None,
        limit_ms: None,
        step: None,
    }))
}

fn began(doing: Doing) -> Step {
    Step {
        id: 2,
        actor: Actor::User,
        part: StepPart::Began { doing },
    }
}

fn at(x: f32) -> Target {
    Target::Point(Point::new(x, 0.0))
}

fn drag() -> Action {
    Action::Drag {
        from: at(1.0),
        to: at(2.0),
        duration_ms: None,
        edge: None,
        hold_ms: None,
        rest_ms: None,
        share: None,
    }
}

/// Each gesture beyond the first version, and how it is written.
fn gestures() -> Vec<(Action, &'static str)> {
    let drag = |change: fn(&mut Option<u32>, &mut Option<u32>, &mut Option<f32>)| {
        let mut drag = drag();
        if let Action::Drag {
            hold_ms,
            rest_ms,
            share,
            ..
        } = &mut drag
        {
            change(hold_ms, rest_ms, share);
        }
        drag
    };
    vec![
        (
            Action::Tap {
                target: at(1.0),
                hold_ms: None,
                twice: true,
            },
            "{Tap: {target: {Point: {x: 1, y: 0}}, twice: true}}",
        ),
        (
            drag(|hold, _, _| *hold = Some(500)),
            "{Drag: {from: {Point: {x: 1, y: 0}}, to: {Point: {x: 2, y: 0}}, hold_ms: 500}}",
        ),
        (
            drag(|_, rest, _| *rest = Some(120)),
            "{Drag: {from: {Point: {x: 1, y: 0}}, to: {Point: {x: 2, y: 0}}, rest_ms: 120}}",
        ),
        (
            drag(|_, _, share| *share = Some(0.75)),
            "{Drag: {from: {Point: {x: 1, y: 0}}, to: {Point: {x: 2, y: 0}}, share: 0.75}}",
        ),
        (
            Action::Pinch {
                target: at(1.0),
                scale: 2.5,
            },
            "{Pinch: {target: {Point: {x: 1, y: 0}}, scale: 2.5}}",
        ),
    ]
}

/// Each thing a step tells of beyond the first version.
fn doings() -> Vec<(Doing, Features, &'static str)> {
    let some = |text: &str| Some(text.to_owned());
    let (gestures, settings) = (Features::GESTURES, Features::SETTINGS);
    vec![
        (
            Doing::Tap {
                on: some("A"),
                hold: false,
                twice: true,
            },
            gestures,
            "{Tap: {on: A, twice: true}}",
        ),
        (
            Doing::Drag {
                from: some("A"),
                to: some("B"),
            },
            gestures,
            "{Drag: {from: A, to: B}}",
        ),
        (
            Doing::Pinch {
                on: some("A"),
                out: true,
            },
            gestures,
            "{Pinch: {on: A, out: true}}",
        ),
        (
            Doing::Appearance {
                to: Appearance::Dark,
            },
            settings,
            "{Appearance: {to: Dark}}",
        ),
        (
            Doing::TextSize { to: "large".into() },
            settings,
            "{TextSize: {to: large}}",
        ),
        (
            Doing::Permission {
                service: "photos".into(),
                app: "Todo".into(),
                to: Permission::ToAsk,
            },
            settings,
            "{Permission: {service: photos, app: Todo, to: ToAsk}}",
        ),
        (
            Doing::Location { to: some("60,24") },
            settings,
            "{Location: {to: 60,24}}",
        ),
        (Doing::Location { to: None }, settings, "{Location: {}}"),
        (
            Doing::AddPhotos {
                photos: 2,
                videos: 0,
            },
            settings,
            "{AddPhotos: {photos: 2}}",
        ),
        (
            Doing::Quit { app: "Todo".into() },
            settings,
            "{Quit: {app: Todo}}",
        ),
    ]
}

#[test]
fn a_shim_of_the_first_version_is_never_sent_what_it_doesnt_know() {
    let actions = gestures().into_iter().map(|(action, written)| {
        (
            diagnostic(&action),
            written,
            act(action),
            Features::GESTURES,
        )
    });
    let steps = doings().into_iter().map(|(doing, needs, written)| {
        let step = Request::Step(Box::new(began(doing.clone())));
        (diagnostic(&doing), written, step, needs)
    });
    for (shown, written, request, needs) in actions.chain(steps) {
        assert_eq!(shown, written);
        let mut out = Vec::new();
        for lacking in [Features::EMPTY, Features(!needs.0)] {
            let refused = write_gated(&mut out, lacking, &request).unwrap_err();
            assert!(matches!(refused, Error::NotNegotiated(f) if f == needs));
            assert!(out.is_empty());
        }
        write_gated(&mut out, needs, &request).unwrap();
        assert_eq!(read_msg(&mut out.as_slice()).unwrap(), Some(request));
    }
    // What it does know goes to it as ever.
    let tap = Action::Tap {
        target: at(1.0),
        hold_ms: Some(500),
        twice: false,
    };
    assert_eq!(
        diagnostic(&tap),
        "{Tap: {target: {Point: {x: 1, y: 0}}, hold_ms: 500}}"
    );
    let launch = Doing::Launch { app: "Todo".into() };
    for request in [
        act(tap),
        act(drag()),
        Request::Step(Box::new(began(launch))),
    ] {
        write_gated(&mut Vec::new(), Features::EMPTY, &request).unwrap();
    }
}

/// What the first version's reader makes of a newer journal: a tap done twice
/// is a tap, and other new things are records of which it knows the time.
#[test]
fn the_first_version_reads_a_newer_journal_as_far_as_it_goes() {
    #[derive(Debug, PartialEq, serde::Deserialize)]
    enum OldDoing {
        Tap {
            on: Option<String>,
            #[serde(default)]
            hold: bool,
        },
    }
    for (doing, ..) in doings() {
        let old: Result<OldDoing, _> = framing::decode_msg(&payload(&doing));
        match doing {
            Doing::Tap { on, hold, .. } => assert_eq!(old.unwrap(), OldDoing::Tap { on, hold }),
            _ => assert!(old.is_err()),
        }
    }
    /// A step as one from a later build still.
    #[derive(Serialize)]
    enum NewDoing {
        Fold {},
    }
    #[derive(Serialize)]
    enum NewPart {
        Began { doing: NewDoing },
    }
    #[derive(Serialize)]
    struct NewStep {
        id: u128,
        actor: Actor,
        part: NewPart,
    }
    #[derive(Serialize)]
    enum NewEntry {
        Step(NewStep),
    }
    #[derive(Serialize)]
    struct NewRecord {
        seq: u64,
        t: u64,
        kind: Kinds,
        entry: NewEntry,
    }
    let step = NewStep {
        id: 2,
        actor: Actor::User,
        part: NewPart::Began {
            doing: NewDoing::Fold {},
        },
    };
    let read = Record::decode(&payload(&NewRecord {
        seq: 5,
        t: 6,
        kind: Kinds::ACTION,
        entry: NewEntry::Step(step),
    }))
    .unwrap();
    assert_eq!((read.seq, read.t, read.entry), (5, 6, Entry::Unknown));
}

#[test]
fn both_names_of_a_step_are_cut() {
    let long = || "x".repeat(MAX_DETAIL * 2);
    let drag = Doing::Drag {
        from: Some(long()),
        to: Some(long()),
    };
    let permission = Doing::Permission {
        service: long(),
        app: long(),
        to: Permission::Denied,
    };
    for doing in [drag, permission] {
        let mut part = StepPart::Began { doing };
        part.clip();
        let lengths: Vec<_> = part.texts().map(|t| t.len()).collect();
        assert_eq!(lengths.len(), 2);
        assert!(
            lengths.iter().all(|len| *len <= MAX_DETAIL + 3),
            "{lengths:?}"
        );
    }
}
