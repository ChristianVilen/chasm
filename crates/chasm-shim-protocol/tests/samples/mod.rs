//! Sample messages covering every variant, shared by the tests.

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

pub fn rows() -> Vec<Row> {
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

pub fn requests() -> Vec<Request> {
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
            features: Features(u64::MAX),
        },
        Request::Hello {
            protocol: PROTOCOL,
            channel: "stable".into(),
            epoch: 0,
            role: Role::Viewer,
            frames: true,
            session_id: None,
            run_id: None,
            features: Features::EMPTY,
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
            kind: KeyKind::Press,
            shifted_key: Some('A'),
            base_layout_key: Some('q'),
        }),
        Request::Input(InputEvent::Key {
            key: Key::F(35),
            mods: Mods::default(),
            text: None,
            kind: KeyKind::Release,
            shifted_key: None,
            base_layout_key: None,
        }),
        Request::Input(InputEvent::Key {
            key: Key::Enter,
            mods: Mods::default(),
            text: None,
            kind: KeyKind::Repeat,
            shifted_key: None,
            base_layout_key: None,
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
            ansi: None,
        }),
        Request::Input(InputEvent::Theme {
            fg: rgb(255, 255, 255),
            bg: rgb(0, 0, 0),
            cursor: rgb(10, 20, 30),
            ansi: Some(std::array::from_fn(|i| rgb(i as u8, 0, 0))),
        }),
        Request::Input(InputEvent::ImeCommit {
            text: "日本語".into(),
        }),
        Request::Resize {
            cols: 200,
            rows: 50,
            cell_width: 0,
            cell_height: 0,
        },
        Request::Resize {
            cols: 2,
            rows: 1,
            cell_width: 18,
            cell_height: 38,
        },
        Request::GetRows {
            from_abs_line: 1 << 40,
            count: 100,
        },
        Request::Signal { sig: -9 },
        Request::SendSignal {
            signal: chasm_core::os::Signal::Terminate,
            foreground: None,
        },
        Request::SendSignal {
            signal: chasm_core::os::Signal::Interrupt,
            foreground: Some(4321),
        },
        Request::Private(PrivateLine(vec![1])),
        Request::SignalForeground { sig: 2, pgid: 4321 },
        Request::Ack { out_offset: 99 },
        Request::Frames { on: false },
        Request::Clear,
        Request::Run {
            id: 3,
            command: "ls\npwd".into(),
            wait_ms: 500,
        },
        Request::ResumeInput { viewer: u128::MAX },
        Request::NumberedInput {
            seq: u64::MAX,
            input: InputEvent::Paste("a\nb".into()),
        },
        Request::Find(FindQuery {
            id: 7,
            query: "needle".into(),
            regex: false,
            case_sensitive: false,
        }),
        Request::Find(FindQuery {
            id: u64::MAX,
            query: "n[e]+dle".into(),
            regex: true,
            case_sensitive: true,
        }),
    ]
}

pub fn events() -> Vec<Event> {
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
            blinking: false,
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
        history_gen: Some(3),
        modes: Some(Modes(
            Modes::MOUSE_DRAG | Modes::MOUSE_SGR | Modes::BRACKETED_PASTE,
        )),
        palette_resets: Vec::new(),
        default_colors: Some(DefaultColors {
            fg: Some(rgb(200, 200, 200)),
            bg: None,
            cursor: Some(rgb(255, 0, 0)),
        }),
        links: vec![Hyperlink {
            id: 7,
            uri: "https://example.com/a?b=c".into(),
        }],
        shift: None,
        packed: None,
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
            features: Features::OWNERSHIP,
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
            features: Features::EMPTY,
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
                blinking: false,
                ..frame.cursor
            },
            modes: Some(Modes::default()),
            palette_resets: vec![0, 255],
            default_colors: Some(DefaultColors::default()),
            links: Vec::new(),
            ..frame.clone()
        })),
        Event::Frame(Box::new(Frame {
            full: false,
            rows: vec![(22, rows()[0].clone()), (23, rows()[1].clone())],
            palette: None,
            title: None,
            modes: None,
            default_colors: None,
            links: Vec::new(),
            shift: Some(RowShift {
                top: 1,
                bottom: 24,
                delta: 2,
            }),
            ..frame.clone()
        })),
        Event::Rows {
            from_abs_line: 7,
            evicted_before: 3,
            rows: rows(),
            history_gen: Some(3),
            links: frame.links.clone(),
        },
        Event::Rows {
            from_abs_line: 0,
            evicted_before: 0,
            rows: vec![],
            history_gen: None,
            links: vec![],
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
        Event::Ownership { owned: true },
        Event::Ownership { owned: false },
        Event::Private(PrivateLine(vec![1])),
        Event::Ran { id: 3, typed: true },
        Event::InputResumed { taken: None },
        Event::InputResumed { taken: Some(7) },
        Event::InputTaken {
            seq: u64::MAX,
            resend: true,
        },
        Event::Found(Found {
            id: 7,
            history_gen: 2,
            matches: vec![
                FindMatch {
                    start_line: 3,
                    start_col: 78,
                    end_line: 4,
                    end_col: 2,
                },
                FindMatch {
                    start_line: 1 << 40,
                    start_col: 0,
                    end_line: 1 << 40,
                    end_col: 1000,
                },
            ],
            truncated: true,
            error: None,
        }),
        Event::Found(Found {
            id: 8,
            history_gen: 0,
            matches: vec![],
            truncated: false,
            error: Some("unclosed group".into()),
        }),
    ]
}
