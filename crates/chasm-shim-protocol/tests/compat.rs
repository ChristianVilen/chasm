//! Peers from different builds must decode each other's messages when the
//! newer one has added optional fields.

use ciborium::Value;
use chasm_shim_protocol::*;
use serde::{Deserialize, Serialize};

/// `Request` as a newer peer might define it, with an added optional field.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum NewerRequest {
    Hello {
        protocol: u16,
        channel: String,
        epoch: u64,
        role: Role,
        frames: bool,
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        run_id: Option<String>,
        #[serde(default)]
        resume_token: Option<String>,
    },
}

#[test]
fn older_peer_ignores_added_field() {
    let mut stream = Vec::new();
    let newer = NewerRequest::Hello {
        protocol: PROTOCOL + 1,
        channel: "stable".into(),
        epoch: 9,
        role: Role::Controller,
        frames: true,
        session_id: Some("s1".into()),
        run_id: Some("r1".into()),
        resume_token: Some("token".into()),
    };
    write_msg(&mut stream, &newer).unwrap();
    let decoded: Request = read_msg(&mut stream.as_slice()).unwrap().unwrap();
    assert_eq!(
        decoded,
        Request::Hello {
            protocol: PROTOCOL + 1,
            channel: "stable".into(),
            epoch: 9,
            role: Role::Controller,
            frames: true,
            session_id: Some("s1".into()),
            run_id: Some("r1".into()),
        }
    );
}

#[test]
fn newer_peer_defaults_missing_field() {
    let mut stream = Vec::new();
    let older = Request::Hello {
        protocol: PROTOCOL,
        channel: "stable".into(),
        epoch: 1,
        role: Role::Viewer,
        frames: true,
        session_id: None,
        run_id: None,
    };
    write_msg(&mut stream, &older).unwrap();
    let decoded: NewerRequest = read_msg(&mut stream.as_slice()).unwrap().unwrap();
    assert_eq!(
        decoded,
        NewerRequest::Hello {
            protocol: PROTOCOL,
            channel: "stable".into(),
            epoch: 1,
            role: Role::Viewer,
            frames: true,
            session_id: None,
            run_id: None,
            resume_token: None,
        }
    );
}

/// Adds an unknown field to every struct map that has a `text` key, i.e.
/// every encoded `Cell`.
fn add_field_to_cells(v: &mut Value) {
    match v {
        Value::Map(entries) => {
            if entries.iter().any(|(k, _)| k.as_text() == Some("text")) {
                entries.push((
                    Value::Text("future".into()),
                    Value::Map(vec![(Value::Text("nested".into()), Value::Array(vec![]))]),
                ));
            }
            for (_, v) in entries {
                add_field_to_cells(v);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(add_field_to_cells),
        _ => {}
    }
}

#[test]
fn older_peer_ignores_added_field_nested_in_frame() {
    let frame = Event::Frame(Box::new(Frame {
        stream_gen: 1,
        rev: 1,
        full: true,
        size: (2, 1),
        cursor: Cursor {
            col: 0,
            row: 0,
            shape: CursorShape::Block,
            visible: true,
        },
        alt_screen: false,
        history_len: 0,
        history_start: 0,
        rows: vec![(
            0,
            Row {
                wrapped: false,
                cells: vec![Cell {
                    text: "a".into(),
                    width: Width::Single,
                    fg: Color::Indexed(1),
                    bg: Color::Named(NamedColor::Background),
                    underline: None,
                    flags: 0,
                    link: None,
                }],
            },
        )],
        palette: None,
        title: None,
    }));

    let mut value = Value::serialized(&frame).unwrap();
    let before = value.clone();
    add_field_to_cells(&mut value);
    assert_ne!(value, before, "no cell map was found to extend");

    let mut stream = Vec::new();
    write_msg(&mut stream, &value).unwrap();
    let decoded: Event = read_msg(&mut stream.as_slice()).unwrap().unwrap();
    assert_eq!(decoded, frame);
}

/// `Event` as a newer peer might define it, with an added variant.
#[derive(Serialize)]
enum NewerEvent {
    Resynced { stream_gen: u64 },
}

#[test]
fn unknown_variant_is_a_non_fatal_decode_error() {
    let mut stream = Vec::new();
    write_msg(&mut stream, &NewerEvent::Resynced { stream_gen: 3 }).unwrap();
    write_msg(&mut stream, &Event::Effect(Effect::Bell)).unwrap();
    let mut r = stream.as_slice();
    let err = read_msg::<Event>(&mut r).unwrap_err();
    assert!(matches!(err, Error::Decode(_)) && !err.is_fatal(), "{err}");
    assert_eq!(read_msg(&mut r).unwrap(), Some(Event::Effect(Effect::Bell)));
}

/// `Hello` and `HelloAck` as sent before they carried a session ID.
#[derive(Serialize)]
enum OlderRequest {
    Hello {
        protocol: u16,
        channel: String,
        epoch: u64,
        role: Role,
        frames: bool,
    },
}

#[derive(Deserialize)]
enum OlderEvent {
    HelloAck { child_pid: i32, out_end: u64 },
}

#[test]
fn session_and_run_ids_are_optional_in_both_directions() {
    let mut stream = Vec::new();
    let older = OlderRequest::Hello {
        protocol: PROTOCOL,
        channel: "stable".into(),
        epoch: 3,
        role: Role::Controller,
        frames: false,
    };
    write_msg(&mut stream, &older).unwrap();
    let decoded: Request = read_msg(&mut stream.as_slice()).unwrap().unwrap();
    assert!(matches!(
        decoded,
        Request::Hello {
            session_id: None,
            run_id: None,
            epoch: 3,
            ..
        }
    ));

    let mut stream = Vec::new();
    let ack = Event::HelloAck {
        protocol: PROTOCOL,
        kind: ShimKind::Agent,
        build_id: "b".into(),
        child_pid: 42,
        pgid: 42,
        out_start: 0,
        out_end: 7,
        session_id: Some("s1".into()),
        run_id: Some("r1".into()),
    };
    write_msg(&mut stream, &ack).unwrap();
    let OlderEvent::HelloAck { child_pid, out_end } =
        read_msg(&mut stream.as_slice()).unwrap().unwrap();
    assert_eq!((child_pid, out_end), (42, 7));
}
