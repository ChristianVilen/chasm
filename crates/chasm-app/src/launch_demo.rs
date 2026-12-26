//! Slows a launch down and records it, for demos: only builds with the
//! `demo-capture` feature have this. Read from the environment once:
//!
//! - `CHASM_DEMO_LAUNCH_SLOW=connect=MS,index=MS,workspace=MS` holds each
//!   stage back until MS milliseconds after the hub starts: the first
//!   connect to chasmd, and the first snapshot of the sidebar's rows and of
//!   the workspace.
//! - `CHASM_DEMO_LAUNCH_RECORD=DIR` with `CHASM_DEMO_LAUNCH_RECORD_MS=MS`
//!   draws the window's first MS milliseconds (3000) offscreen as fast as it
//!   can and leaves each frame in DIR as raw RGBA, with `frames.txt` telling
//!   when each was drawn.
//! - `CHASM_DEMO_STILL=1` reduces motion.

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

/// Reduces motion if asked to, before a theme is applied.
pub fn hold_still() {
    if std::env::var_os("CHASM_DEMO_STILL").is_some_and(|v| v == "1") {
        chasm_ui::theme::hold_still();
    }
}

/// Records `window` from now if asked to.
pub fn record(window: gpui::AnyWindowHandle, cx: &mut gpui::App) {
    if let Some(dir) = std::env::var_os("CHASM_DEMO_LAUNCH_RECORD") {
        let ms = std::env::var("CHASM_DEMO_LAUNCH_RECORD_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3000);
        recorder::start(dir.into(), Duration::from_millis(ms), window, cx);
    }
}

mod recorder {
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    /// Between frames, as at 60 Hz.
    const FRAME: Duration = Duration::from_micros(16_667);

    pub fn start(
        dir: PathBuf,
        length: Duration,
        window: gpui::AnyWindowHandle,
        cx: &mut gpui::App,
    ) {
        let (tx, rx) = std::sync::mpsc::channel::<(u128, image::RgbaImage)>();
        std::thread::spawn(move || {
            let _ = std::fs::create_dir_all(&dir);
            let mut index = String::new();
            for (n, (us, image)) in rx.into_iter().enumerate() {
                let name = format!("{n:04}.rgba");
                let _ = std::fs::write(dir.join(&name), image.as_raw());
                index += &format!("{name} {us} {} {}\n", image.width(), image.height());
            }
            // Last, so that its being there tells that the frames are.
            if let Ok(mut file) = std::fs::File::create(dir.join("frames.txt")) {
                let _ = file.write_all(index.as_bytes());
            }
            eprintln!("chasm-app: launch recorded");
        });
        let start = Instant::now();
        cx.spawn(async move |cx| {
            while start.elapsed() < length {
                let due = Instant::now() + FRAME;
                let image = window.update(cx, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.render_to_image()
                });
                let Ok(Ok(image)) = image else { return };
                if tx.send((start.elapsed().as_micros(), image)).is_err() {
                    return;
                }
                cx.background_executor()
                    .timer(due.saturating_duration_since(Instant::now()))
                    .await;
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_are_read_one_by_one_and_what_is_unknown_is_left_out() {
        let slow = Slow::parse("connect=100, workspace=900,window=3,index=x");
        assert_eq!(slow.connect, Duration::from_millis(100));
        assert_eq!(slow.index, Duration::ZERO);
        assert_eq!(slow.workspace, Duration::from_millis(900));
    }
}
