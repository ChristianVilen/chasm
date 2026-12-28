//! Records a launch, for demos: only builds with the `demo-capture` feature
//! have this, and [`crate::sync`]'s part of it, which slows one down. Read
//! from the environment once:
//!
//! - `CHASM_DEMO_LAUNCH_RECORD=DIR` with `CHASM_DEMO_LAUNCH_RECORD_MS=MS`
//!   draws the window's first MS milliseconds (3000) offscreen as fast as it
//!   can and leaves each frame in DIR as raw RGBA, with `frames.txt` telling
//!   when each was drawn.
//! - `CHASM_DEMO_STILL=1` reduces motion.

use std::time::Duration;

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
                    crate::dev_control::rgba(window.render_to_image()?)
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
