use chasm_shim_protocol::*;

fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

fn cell(text: &str, width: Width) -> Cell {
    Cell {
        text: text.into(),
        width,
        fg: Color::Named(NamedColor::Foreground),
        bg: Color::Named(NamedColor::Background),
        underline: None,
        flags: 0,
        link: None,
    }
}

fn rows() -> Vec<Row> {
    vec![
        Row {
            wrapped: true,
            cells: vec![
                cell("界", Width::Wide),
                cell("", Width::Spacer),
                cell("👨‍👩‍👧", Width::Wide),
                cell("", Width::Spacer),
            ],
        },
        Row {
            wrapped: false,
            cells: vec![Cell {
                text: "x".into(),
                width: Width::Single,
                fg: Color::Indexed(196),
                bg: Color::Rgb(rgb(1, 2, 3)),
                underline: Some(Color::Named(NamedColor::DimCyan)),
                flags: Cell::FLAG_BOLD | Cell::FLAG_UNDERCURL,
                link: Some(7),
            }],
        },
        Row {
            wrapped: false,
            cells: vec![],
        },
    ]
}

fn requests() -> Vec<Request> {
    let mods = Mods(Mods::CTRL | Mods::SHIFT | 0x80);
    vec![
        Request::Hello {
            protocol: PROTOCOL,
            channel: "dev-main".into(),
            epoch: u64::MAX,
            role: Role::Controller,
            frames: false,
            session_id: Some("01JEXAMPLE0SESSION0ID00000".into()),
            run_id: Some("01JEXAMPLE0RUN0ID000000000".into()),
        },
        Request::Hello {
            protocol: PROTOCOL,
            channel: "stable".into(),
            epoch: 0,
            role: Role::Viewer,
            frames: true,
            session_id: None,
            run_id: None,
        },
        Request::Attach { from_offset: 42 },
        Request::Write {
            req_id: u128::MAX,
            bytes: vec![0, 0xff, 0xc3, 0x28, b'\n'],
        },
        Request::Write {
            req_id: 0,
            bytes: vec![],
        },
        Request::Input(InputEvent::Key {
            key: Key::Char("a".into()),
            mods,
            text: Some("A".into()),
        }),
        Request::Input(InputEvent::Key {
            key: Key::F(35),
            mods: Mods::default(),
            text: None,
        }),
        Request::Input(InputEvent::Mouse {
            col: 3,
            row: 4,
            button: Button::WheelDown,
            kind: MouseKind::Press,
            mods,
        }),
        Request::Input(InputEvent::Mouse {
            col: 0,
            row: 0,
            button: Button::None,
            kind: MouseKind::Motion,
            mods: Mods::default(),
        }),
        Request::Input(InputEvent::Paste("multi\nline\u{1b}[201~".into())),
        Request::Input(InputEvent::Focus(true)),
        Request::Input(InputEvent::Theme {
            fg: rgb(255, 255, 255),
            bg: rgb(0, 0, 0),
            cursor: rgb(10, 20, 30),
        }),
        Request::Resize {
            cols: 200,
            rows: 50,
        },
        Request::GetRows {
            from_abs_line: 1 << 40,
            count: 100,
        },
        Request::Signal { sig: -9 },
        Request::Ack { out_offset: 99 },
    ]
}

fn events() -> Vec<Event> {
    let frame = Frame {
        stream_gen: 2,
        rev: 17,
        full: true,
        size: (80, 24),
        cursor: Cursor {
            col: 5,
            row: 23,
            shape: CursorShape::Beam,
            visible: true,
        },
        alt_screen: true,
        history_len: 10_000,
        history_start: 42,
        rows: rows()
            .into_iter()
            .enumerate()
            .map(|(i, r)| (i as u16, r))
            .collect(),
        palette: Some(vec![(0, rgb(1, 1, 1)), (255, rgb(2, 2, 2))]),
        title: Some("nvim".into()),
    };
    vec![
        Event::HelloAck {
            protocol: PROTOCOL,
            kind: ShimKind::Agent,
            build_id: "abc123".into(),
            child_pid: 1234,
            pgid: 1234,
            out_start: 0,
            out_end: 4096,
            session_id: Some("01JEXAMPLE0SESSION0ID00000".into()),
            run_id: Some("01JEXAMPLE0RUN0ID000000000".into()),
        },
        Event::HelloAck {
            protocol: PROTOCOL,
            kind: ShimKind::Pty,
            build_id: String::new(),
            child_pid: -1,
            pgid: 0,
            out_start: u64::MAX,
            out_end: u64::MAX,
            session_id: None,
            run_id: None,
        },
        Event::Data {
            offset: 4096,
            bytes: (0..=255).collect(),
        },
        Event::WriteAck {
            req_id: u128::MAX - 1,
            state: WriteState::Accepted,
        },
        Event::WriteAck {
            req_id: 1,
            state: WriteState::Written,
        },
        Event::WriteAck {
            req_id: 2,
            state: WriteState::Failed,
        },
        Event::Frame(Box::new(frame.clone())),
        Event::Frame(Box::new(Frame {
            full: false,
            rows: vec![],
            palette: None,
            title: None,
            cursor: Cursor {
                shape: CursorShape::HollowBlock,
                visible: false,
                ..frame.cursor
            },
            ..frame
        })),
        Event::Rows {
            from_abs_line: 7,
            evicted_before: 3,
            rows: rows(),
        },
        Event::Effect(Effect::Bell),
        Event::Effect(Effect::Clipboard("copied".into())),
        Event::Effect(Effect::Notify {
            title: "done".into(),
            body: "build finished".into(),
        }),
        Event::Meta(Meta::Title("zsh".into())),
        Event::Meta(Meta::Cwd("/tmp".into())),
        Event::Meta(Meta::Fg {
            name: "cargo".into(),
        }),
        Event::Meta(Meta::Activity { out_offset: 5 }),
        Event::Meta(Meta::Bell { seq: 3 }),
        Event::Meta(Meta::CommandFinished { status: Some(1) }),
        Event::Meta(Meta::CommandFinished { status: None }),
        Event::Exited {
            status: Some(0),
            signal: None,
            final_offset: 8192,
        },
        Event::Exited {
            status: None,
            signal: Some(9),
            final_offset: 0,
        },
        Event::Refused {
            reason: Refusal::UnsupportedProtocol,
            req_id: None,
            detail: String::new(),
        },
        Event::Refused {
            reason: Refusal::WrongChannel,
            req_id: None,
            detail: String::new(),
        },
        Event::Refused {
            reason: Refusal::WrongSession,
            req_id: None,
            detail: String::new(),
        },
        Event::Refused {
            reason: Refusal::StaleEpoch,
            req_id: None,
            detail: "current epoch 7".into(),
        },
        Event::Refused {
            reason: Refusal::Fenced,
            req_id: None,
            detail: String::new(),
        },
        Event::Refused {
            reason: Refusal::NotController,
            req_id: Some(u128::MAX),
            detail: String::new(),
        },
        Event::Refused {
            reason: Refusal::ChildExited,
            req_id: None,
            detail: String::new(),
        },
        Event::Refused {
            reason: Refusal::Unavailable,
            req_id: Some(1),
            detail: "cannot log: disk full".into(),
        },
        Event::Refused {
            reason: Refusal::Unsupported,
            req_id: None,
            detail: String::new(),
        },
        Event::Refused {
            reason: Refusal::BadRequest,
            req_id: None,
            detail: String::new(),
        },
    ]
}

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
    }
}

fn input_variant(i: &InputEvent) -> usize {
    match i {
        InputEvent::Key { .. } => 0,
        InputEvent::Mouse { .. } => 1,
        InputEvent::Paste(_) => 2,
        InputEvent::Focus(_) => 3,
        InputEvent::Theme { .. } => 4,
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
    assert!(covers(requests.iter().map(request_variant), 8));
    assert!(covers(
        requests.iter().filter_map(|r| match r {
            Request::Input(i) => Some(input_variant(i)),
            _ => None,
        }),
        5
    ));
    assert!(covers(events.iter().map(event_variant), 9));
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
