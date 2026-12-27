mod samples;

use chasm_shim_protocol::*;
use samples::{events, requests, rows};

/// Exhaustive matches: a new variant fails to compile until it has a sample.
fn request_variant(r: &Request) -> usize {
    match r {
        Request::Hello { .. } => 0,
        Request::Attach { .. } => 1,
        Request::Write { .. } => 2,
        Request::Input(_) => 3,
        Request::Resize { .. } => 4,
        Request::GetRows { .. } => 5,
        Request::Signal { .. } => 6,
        Request::Ack { .. } => 7,
        Request::Frames { .. } => 8,
        Request::Find(_) => 9,
        Request::SignalForeground { .. } => 10,
        Request::Private(_) => 11,
        Request::SendSignal { .. } => 12,
        Request::Clear => 13,
        Request::ResumeInput { .. } => 14,
        Request::NumberedInput { .. } => 15,
        Request::Run { .. } => 16,
    }
}

fn input_variant(i: &InputEvent) -> usize {
    match i {
        InputEvent::Key { .. } => 0,
        InputEvent::Mouse { .. } => 1,
        InputEvent::Paste(_) => 2,
        InputEvent::Focus(_) => 3,
        InputEvent::Theme { .. } => 4,
        InputEvent::ImeCommit { .. } => 5,
    }
}

fn event_variant(e: &Event) -> usize {
    match e {
        Event::HelloAck { .. } => 0,
        Event::Data { .. } => 1,
        Event::WriteAck { .. } => 2,
        Event::Frame(_) => 3,
        Event::Rows { .. } => 4,
        Event::Effect(_) => 5,
        Event::Meta(_) => 6,
        Event::Exited { .. } => 7,
        Event::Refused { .. } => 8,
        Event::Ownership { .. } => 9,
        Event::Found(_) => 10,
        Event::Private(_) => 11,
        Event::InputResumed { .. } => 12,
        Event::InputTaken { .. } => 13,
        Event::Ran { .. } => 14,
    }
}

fn nested_event_variant(e: &Event) -> Option<(usize, usize)> {
    match e {
        Event::Effect(effect) => Some((
            0,
            match effect {
                Effect::Bell => 0,
                Effect::Clipboard(_) => 1,
                Effect::Notify { .. } => 2,
            },
        )),
        Event::Meta(meta) => Some((
            1,
            match meta {
                Meta::Title(_) => 0,
                Meta::Cwd(_) => 1,
                Meta::Fg { .. } => 2,
                Meta::Activity { .. } => 3,
                Meta::Bell { .. } => 4,
                Meta::CommandFinished { .. } => 5,
            },
        )),
        Event::WriteAck { state, .. } => Some((
            2,
            match state {
                WriteState::Accepted => 0,
                WriteState::Written => 1,
                WriteState::Failed => 2,
            },
        )),
        Event::Refused { reason, .. } => Some((
            3,
            match reason {
                Refusal::UnsupportedProtocol => 0,
                Refusal::WrongChannel => 1,
                Refusal::WrongSession => 2,
                Refusal::StaleEpoch => 3,
                Refusal::Fenced => 4,
                Refusal::NotController => 5,
                Refusal::ChildExited => 6,
                Refusal::Unsupported => 7,
                Refusal::BadRequest => 8,
                Refusal::Unavailable => 9,
            },
        )),
        _ => None,
    }
}

fn color_variant(c: &Color) -> usize {
    match c {
        Color::Indexed(_) => 0,
        Color::Rgb(_) => 1,
        Color::Named(_) => 2,
    }
}

fn covers(seen: impl IntoIterator<Item = usize>, count: usize) -> bool {
    let mut seen: Vec<usize> = seen.into_iter().collect();
    seen.sort_unstable();
    seen.dedup();
    seen == (0..count).collect::<Vec<_>>()
}

#[test]
fn samples_cover_every_variant() {
    let requests = requests();
    let events = events();
    assert!(covers(requests.iter().map(request_variant), 17));
    assert!(covers(
        requests.iter().filter_map(|r| match r {
            Request::Input(i) => Some(input_variant(i)),
            _ => None,
        }),
        6
    ));
    assert!(covers(events.iter().map(event_variant), 15));
    let nested: Vec<_> = events.iter().filter_map(nested_event_variant).collect();
    for (group, count) in [(0, 3), (1, 6), (2, 3), (3, 10)] {
        assert!(covers(
            nested.iter().filter(|(g, _)| *g == group).map(|(_, v)| *v),
            count
        ));
    }
    let colors = rows()
        .into_iter()
        .flat_map(|r| r.cells)
        .flat_map(|c| [Some(c.fg), Some(c.bg), c.underline])
        .flatten()
        .map(|c| color_variant(&c));
    assert!(covers(colors, 3));
}

#[test]
fn every_request_round_trips() {
    round_trip(requests());
}

#[test]
fn every_event_round_trips() {
    round_trip(events());
}

/// Writes all messages into one stream and reads them back in order.
fn round_trip<T>(messages: Vec<T>)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let mut stream = Vec::new();
    for m in &messages {
        write_msg(&mut stream, m).unwrap();
    }
    let mut r = stream.as_slice();
    for m in &messages {
        assert_eq!(read_msg::<T>(&mut r).unwrap().as_ref(), Some(m));
    }
    assert!(read_msg::<T>(&mut r).unwrap().is_none());
}

#[test]
fn torn_or_corrupted_message_is_never_decoded() {
    let mut stream = Vec::new();
    write_msg(&mut stream, &events()[6]).unwrap();
    for cut in 1..stream.len() {
        let err = read_msg::<Event>(&mut &stream[..cut]).unwrap_err();
        assert!(matches!(err, framing::Error::Truncated), "cut {cut}: {err}");
        assert!(err.is_fatal());
    }
    for i in 0..stream.len() {
        let mut damaged = stream.clone();
        damaged[i] ^= 0x10;
        let err = read_msg::<Event>(&mut damaged.as_slice()).unwrap_err();
        assert!(err.is_fatal(), "byte {i}: {err}");
    }
}
