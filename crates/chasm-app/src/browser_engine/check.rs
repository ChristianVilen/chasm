//! `chasm-app --check-browser`: renders and freezes a page served on
//! loopback, with the helper and libraries this installation would use,
//! and no window.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::{Bitmap, Engine, LOADING, address, helper_path};

/// Fails with a status that says the page failed.
fn trouble(status: &async_channel::Receiver<Option<String>>) -> Result<()> {
    while let Ok(s) = status.try_recv() {
        match s {
            Some(s) if s != LOADING => bail!("{s}"),
            _ => {}
        }
    }
    Ok(())
}

const WAIT: Duration = Duration::from_secs(30);

/// A blue box on white, 40 by 20 points at 10, 10.
const PAGE: &str = r#"<!doctype html><html><body style="margin:0;background:rgb(255,255,255)">
<button style="position:absolute;left:10px;top:10px;width:40px;height:20px;border:0;
padding:0;background:rgb(0,0,255)"></button></body></html>"#;

const WIDTH: u32 = 160;
const HEIGHT: u32 = 100;
const SCALE: u32 = 2;
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255, 255, 255];

pub(crate) fn check() -> Result<()> {
    // The engine reports a helper it can't find as the pane would.
    if let Ok(helper) = helper_path() {
        println!("helper {}", helper.display());
    }
    let url = address(&format!("127.0.0.1:{}/", serve()?)).context("loopback address")?;
    let (status_tx, status) = async_channel::unbounded();
    let (frames, _frames) = async_channel::unbounded();
    let engine = Engine::new(status_tx, frames, async_channel::unbounded().0);
    engine.show(WIDTH, HEIGHT, SCALE as f32);
    engine.load(Some(&url));

    let start = Instant::now();
    loop {
        match status.try_recv() {
            Ok(None) => break,
            Ok(Some(s)) if s == LOADING => {}
            Ok(Some(s)) => bail!("{s}"),
            Err(_) if start.elapsed() > WAIT => bail!("the page didn't load in {WAIT:?}"),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let frame = loop {
        trouble(&status)?;
        if let Some(frame) = engine.take_frame()
            && drawn(&frame.bitmap)
        {
            break frame;
        }
        if start.elapsed() > WAIT {
            bail!("no frame showed the page in {WAIT:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    println!(
        "frame {}x{} points, {}x{} pixels",
        frame.width, frame.height, frame.bitmap.width, frame.bitmap.height
    );

    let frozen = engine.freeze(super::LAYOUT);
    let capture = loop {
        trouble(&status)?;
        match frozen.try_recv() {
            Ok(super::Freeze::Ready(capture)) => break capture,
            Ok(_) => bail!("the page didn't freeze"),
            Err(async_channel::TryRecvError::Closed) => bail!("the page didn't freeze"),
            Err(_) if start.elapsed() > WAIT * 2 => bail!("the page didn't freeze in time"),
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    };
    if !drawn(&capture.bitmap) {
        bail!("the frozen page doesn't show the box");
    }
    let layout: serde_json::Value =
        serde_json::from_str(&capture.layout).context("the frozen layout isn't JSON")?;
    let boxed = layout["elements"].as_array().is_some_and(|elements| {
        elements
            .iter()
            .any(|el| el["bounds"] == serde_json::json!([10, 10, 40, 20]))
    });
    if !boxed {
        bail!("the frozen layout lacks the box: {layout}");
    }
    println!(
        "capture {}x{} pixels with the box's layout",
        capture.bitmap.width, capture.bitmap.height
    );
    println!("browser check passed");
    Ok(())
}

/// Whether `b` is the page at `SCALE`: the box blue at its middle, white
/// beyond it.
fn drawn(b: &Bitmap) -> bool {
    b.width == WIDTH * SCALE
        && b.height == HEIGHT * SCALE
        && near(b, 30 * SCALE, 20 * SCALE, BLUE)
        && near(b, 100 * SCALE, 60 * SCALE, WHITE)
}

fn near(b: &Bitmap, x: u32, y: u32, want: [u8; 3]) -> bool {
    let i = ((y * b.width + x) * 4) as usize;
    [b.bgra[i + 2], b.bgra[i + 1], b.bgra[i]]
        .iter()
        .zip(want)
        .all(|(&a, b)| a.abs_diff(b) <= 3)
}

/// Serves `PAGE` on a loopback port until the process exits.
fn serve() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").context("listen on loopback")?;
    let port = listener.local_addr()?.port();
    std::thread::Builder::new()
        .name("browser-check-server".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                std::thread::spawn(move || answer(stream));
            }
        })?;
    Ok(port)
}

/// Answers the request on `stream` with `PAGE`. WebKit also opens connections
/// ahead of need and can leave one silent, so no other may wait for it.
fn answer(mut stream: TcpStream) {
    let mut request = [0; 2048];
    if stream.read(&mut request).unwrap_or(0) == 0 {
        return;
    }
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
        PAGE.len()
    );
}
