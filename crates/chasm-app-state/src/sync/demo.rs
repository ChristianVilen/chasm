//! Slows a launch down, for demos: only builds with the `demo-capture`
//! feature have this. `CHASM_DEMO_LAUNCH_SLOW=connect=MS,index=MS,workspace=MS`
//! holds each stage back until MS milliseconds after the hub starts: the first
//! connect to chasmd, and the first snapshot of the sidebar's rows and of the
//! workspace.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chasm_client::{Connector, Event};
use chasm_core::ipc::IpcStream;
use chasm_protocol::{ClientMsg, Refusal, ServerMsg, TopicSnapshot};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Slow {
    connect: Duration,
    index: Duration,
    workspace: Duration,
}

impl Slow {
    fn parse(text: &str) -> Self {
        let mut slow = Self::default();
        for (stage, ms) in text.split(',').filter_map(|s| s.split_once('=')) {
            let Ok(ms) = ms.trim().parse().map(Duration::from_millis) else {
                continue;
            };
            match stage.trim() {
                "connect" => slow.connect = ms,
                "index" => slow.index = ms,
                "workspace" => slow.workspace = ms,
                _ => {}
            }
        }
        slow
    }
}

fn slow() -> Slow {
    static SLOW: OnceLock<Slow> = OnceLock::new();
    *SLOW.get_or_init(|| {
        std::env::var("CHASM_DEMO_LAUNCH_SLOW")
            .map_or_else(|_| Slow::default(), |v| Slow::parse(&v))
    })
}

/// When the hub started, which the stages count from.
fn started() -> Instant {
    static STARTED: OnceLock<Instant> = OnceLock::new();
    *STARTED.get_or_init(Instant::now)
}

fn hold(until: Duration) {
    std::thread::sleep(until.saturating_sub(started().elapsed()));
}

/// A connector whose first connect waits for its stage.
pub struct Held<C>(C);

impl<C> Held<C> {
    /// Starts the stages' clock.
    pub fn new(connector: C) -> Self {
        started();
        Self(connector)
    }
}

impl<C: Connector> Connector for Held<C> {
    fn connect(&mut self) -> std::io::Result<IpcStream> {
        hold(slow().connect);
        self.0.connect()
    }

    fn reset(&mut self) {
        self.0.reset();
    }

    fn is_crash_loop(&self) -> bool {
        self.0.is_crash_loop()
    }

    fn upgrade(&mut self, hello: &ClientMsg, refusal: &Refusal) -> bool {
        self.0.upgrade(hello, refusal)
    }
}

/// Holds the thread that hands `event` to the app until its stage.
pub fn hold_event(event: &Event) {
    if let Event::Topic {
        msg: ServerMsg::Snapshot { body, .. },
        ..
    } = event
    {
        match body {
            TopicSnapshot::Index { .. } => hold(slow().index),
            TopicSnapshot::Workspace { .. } => hold(slow().workspace),
            _ => {}
        }
    }
}
