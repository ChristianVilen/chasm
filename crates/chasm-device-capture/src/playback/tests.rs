//! These need a Mac's encoder and decoder.

use std::path::Path;
use std::ptr::NonNull;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};

use super::*;
use crate::record::{Encoder, Movie};

const START: u64 = 9_000_000_000_000;
const FRAME: u64 = 16_666_667;
const BITS: usize = 24;

fn canvas(width: usize, height: usize) -> CFRetained<CVPixelBuffer> {
    let surface = CFDictionary::<CFString, CFType>::empty();
    let mut out = std::ptr::null_mut();
    // SAFETY: a valid dictionary and out pointer.
    unsafe {
        let how = CFDictionary::<CFString, CFType>::from_slices(
            &[kCVPixelBufferIOSurfacePropertiesKey],
            &[surface.as_ref()],
        );
        CVPixelBufferCreate(
            None,
            width,
            height,
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            Some(how.as_opaque()),
            NonNull::from(&mut out),
        );
        CFRetained::from_raw(NonNull::new(out).expect("a pixel buffer"))
    }
}

fn luma<T>(picture: &CVPixelBuffer, write: bool, f: impl FnOnce(&mut [u8], usize) -> T) -> T {
    let flags = if write {
        CVPixelBufferLockFlags(0)
    } else {
        CVPixelBufferLockFlags::ReadOnly
    };
    // SAFETY: the plane is only touched while locked, within its size.
    unsafe {
        assert_eq!(CVPixelBufferLockBaseAddress(picture, flags), 0);
        let row = CVPixelBufferGetBytesPerRowOfPlane(picture, 0);
        let height = objc2_core_video::CVPixelBufferGetHeightOfPlane(picture, 0);
        let base = CVPixelBufferGetBaseAddressOfPlane(picture, 0).cast::<u8>();
        let done = f(std::slice::from_raw_parts_mut(base, row * height), row);
        CVPixelBufferUnlockBaseAddress(picture, flags);
        done
    }
}

/// Draws lines of something like text, scrolled by `number`, and the number
/// itself as big blocks along the top.
fn draw(picture: &CVPixelBuffer, width: usize, height: usize, number: usize) {
    luma(picture, true, |plane, row| {
        let block = width / BITS;
        for y in 0..height {
            let line = &mut plane[y * row..y * row + width];
            if y < 64 {
                for (x, v) in line.iter_mut().enumerate() {
                    let bit = (x / block).min(BITS - 1);
                    *v = if number >> bit & 1 == 1 { 230 } else { 20 };
                }
                continue;
            }
            let at = y + number * 7;
            let seed = (at / 48).wrapping_mul(2_654_435_761);
            for (x, v) in line.iter_mut().enumerate() {
                let ink = at % 48 < 28 && (seed >> (x / 11 % 29) & 1) == 1 && x % 11 < 7;
                *v = if ink { 40 } else { 245 };
            }
        }
    });
}

fn number_on(past: &Past) -> usize {
    luma(past.picture.buffer(), false, |plane, row| {
        let block = past.width as usize / BITS;
        (0..BITS)
            .filter(|bit| plane[32 * row + bit * block + block / 2] > 125)
            .map(|bit| 1 << bit)
            .sum()
    })
}

/// Records pictures at `times`, each with its number on it.
fn record(path: &Path, (width, height): (usize, usize), times: &[u64]) -> Index {
    let encoder = Encoder::new(width as u32, height as u32, 0.4).expect("an encoder");
    let (sent, encoded) = mpsc::channel();
    let mut movie = None;
    let mut take = |encoded: &Receiver<crate::record::Encoded>, wait: bool| {
        let next = if wait {
            encoded.recv().ok()
        } else {
            encoded.try_recv().ok()
        };
        let Some(next) = next else { return false };
        let (track, picture) = next.expect("encoded");
        let movie = movie.get_or_insert_with(|| Movie::create(path, &track, START).unwrap());
        movie.push(picture);
        movie.flush().unwrap();
        true
    };
    let canvases: Vec<_> = (0..8).map(|_| canvas(width, height)).collect();
    let mut left = 0;
    for (n, at) in times.iter().enumerate() {
        let canvas = &canvases[n % canvases.len()];
        draw(canvas, width, height, n);
        let sent = sent.clone();
        encoder
            .encode(canvas, START + at, move |e| sent.send(e).unwrap())
            .unwrap();
        left += 1;
        // A canvas is drawn into again only once it is encoded.
        while left >= canvases.len() - 1 {
            take(&encoded, true);
            left -= 1;
        }
    }
    encoder.drain();
    for _ in 0..left {
        assert!(take(&encoded, true));
    }
    movie
        .unwrap()
        .finish(START + times.last().unwrap() + FRAME)
        .unwrap();
    Index::open(path).unwrap().unwrap()
}

struct Rig {
    player: Player,
    changed: Receiver<()>,
}

impl Rig {
    fn new() -> Self {
        let (tell, changed) = mpsc::channel();
        let player = Player::new(move || {
            let _ = tell.send(());
        });
        Self { player, changed }
    }

    /// Asks for a picture and waits for it. How long the first took that
    /// was given, and the exact one.
    fn seek(&self, index: &Arc<Index>, number: usize) -> (Duration, Duration) {
        let asked = Instant::now();
        self.player.show(index, number);
        let mut first = None;
        loop {
            self.changed
                .recv_timeout(Duration::from_secs(20))
                .expect("a picture");
            let Some(past) = self.player.take() else {
                continue;
            };
            let past = past.expect("decoded");
            let took = asked.elapsed();
            assert_eq!(number_on(&past), past.number, "the picture is what it says");
            let first = *first.get_or_insert(took);
            if past.exact {
                assert_eq!(past.number, number);
                return (first, took);
            }
        }
    }
}

#[test]
fn every_picture_can_be_shown_from_anywhere() {
    let dir = tempfile::tempdir().unwrap();
    // A pause in the middle, as when nothing moves.
    let times: Vec<u64> = (0..300)
        .map(|n| n * FRAME + if n > 150 { 40_000_000_000 } else { 0 })
        .collect();
    let index = Arc::new(record(&dir.path().join("a.mp4"), (640, 480), &times));
    assert_eq!(index.entries().len(), 300);
    let rig = Rig::new();
    for n in [0, 299, 298, 297, 150, 151, 3, 200, 100, 101, 102, 0] {
        rig.seek(&index, n);
    }
    assert_eq!(index.at(times[150] + 20_000_000_000), Some(150));
    rig.player.rest();
    rig.seek(&index, 42);

    // Of many asked for in a row the last is what stays.
    for n in 0..300 {
        rig.player.show(&index, n);
    }
    rig.player.show(&index, 77);
    let last = loop {
        // One of those before may be there first, exact as it was asked for.
        (rig.changed.recv_timeout(Duration::from_secs(20))).expect("a picture");
        let Some(past) = rig.player.take() else {
            continue;
        };
        let past = past.expect("decoded");
        assert_eq!(number_on(&past), past.number, "the picture is what it says");
        if past.exact && past.number == 77 {
            break past;
        }
    };
    assert_eq!(last.number, 77);
    let more = rig.changed.recv_timeout(Duration::from_millis(300));
    assert!(
        more.is_err() || rig.player.take().is_none(),
        "another came after it"
    );
}

#[test]
fn a_file_that_is_gone_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.mp4");
    let index = Arc::new(record(&path, (320, 240), &[0, FRAME]));
    std::fs::remove_file(&path).unwrap();
    let rig = Rig::new();
    rig.player.show(&index, 1);
    rig.changed.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(rig.player.take().unwrap().is_err());
}

/// Run these with `--release --run-ignored ignored-only --no-capture`.
#[test]
#[ignore = "measures"]
fn seeks_in_half_an_hour_of_a_phone() {
    measure("iPhone 17", (1206, 2622));
}

#[test]
#[ignore = "measures"]
fn seeks_in_half_an_hour_of_a_tablet() {
    measure("iPad Pro 13", (2064, 2752));
}

fn measure(name: &str, size: (usize, usize)) {
    let dir = tempfile::tempdir().unwrap();
    // Over 30 minutes, 9 bursts of ten seconds at 60 pictures/s. A seek
    // costs what its key frame is away, not what the run is long.
    let times: Vec<u64> = (0..9u64)
        .flat_map(|m| (0..600).map(move |n| m * 220_000_000_000 + n * FRAME))
        .collect();
    let began = Instant::now();
    let path = dir.path().join(format!("{name}.mp4"));
    let index = Arc::new(record(&path, size, &times));
    let bytes = std::fs::metadata(&path).unwrap().len();
    println!(
        "{name}: {} pictures, {} MB, made in {:?}",
        times.len(),
        bytes >> 20,
        began.elapsed()
    );
    let opened = Instant::now();
    Index::open(&path).unwrap().unwrap();
    println!("  index read in {:?}", opened.elapsed());
    let rig = Rig::new();
    rig.seek(&index, 0);
    let mut seed = 1u64;
    let mut random = || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % times.len()
    };
    let say = |what: &str, mut all: Vec<Duration>| {
        all.sort();
        let at = |q: f64| all[((all.len() - 1) as f64 * q) as usize].as_secs_f64() * 1e3;
        println!(
            "  {what}: p50 {:.1} p95 {:.1} max {:.1} ms",
            at(0.5),
            at(0.95),
            at(1.0)
        );
    };
    let far: Vec<_> = (0..200).map(|_| rig.seek(&index, random())).collect();
    say("far seek, first picture", far.iter().map(|t| t.0).collect());
    say("far seek, exact", far.iter().map(|t| t.1).collect());
    let from = 2_500;
    rig.seek(&index, from);
    say(
        "step ahead",
        (1..200).map(|n| rig.seek(&index, from + n).1).collect(),
    );
    say(
        "step back",
        (1..200)
            .map(|n| rig.seek(&index, from + 200 - n).1)
            .collect(),
    );

    // A drag over the whole run in two seconds, 60 moves a second.
    let (mut shown, mut last) = (0, 0);
    for n in 0..120 {
        rig.player.show(&index, n * times.len() / 120);
        std::thread::sleep(Duration::from_millis(16));
        if let Some(Ok(past)) = rig.player.take() {
            shown += usize::from(past.number != last);
            last = past.number;
        }
    }
    println!("  drag over it all in 2 s: {shown} different pictures");
}

#[test]
fn a_run_becomes_one_plain_movie() {
    use crate::{Part, export};
    let dir = tempfile::tempdir().unwrap();
    let film = |name: &str, size, pictures: u64| {
        let times: Vec<u64> = (0..pictures).map(|n| n * FRAME).collect();
        let index = Arc::new(record(&dir.path().join(name), size, &times));
        let until_ns = index.end_ns();
        Part::Film { index, until_ns }
    };
    let size = (480, 640);
    let parts = [
        film("a.mp4", size, 90),
        Part::Card {
            grey: vec![90; 480 * 640].into(),
            for_ns: 3_000_000_000,
        },
        // As after turning the device.
        film("b.mp4", (640, 480), 30),
        film("c.mp4", size, 10),
    ];
    let out = dir.path().join("out.mp4");
    // Somebody else's.
    let other = out.with_extension("part");
    std::fs::write(&other, "mine").unwrap();
    let files = || std::fs::read_dir(dir.path()).unwrap().count();
    let before = files();
    export(&out, (480, 640), &parts, &|_| true).unwrap();
    assert_eq!(std::fs::read(&other).unwrap(), b"mine");
    assert_eq!(files(), before + 1);

    // Read by another program's eyes, where there is one.
    let probe = std::process::Command::new("/usr/bin/avmediainfo")
        .arg(&out)
        .output();
    if let Ok(said) = probe {
        let said = String::from_utf8_lossy(&said.stdout).into_owned();
        assert!(
            said.contains("480 x 640") || said.contains("480x640"),
            "{said}"
        );
        println!("{said}");
    }
    assert!(export(&out, (480, 640), &[], &|_| true).is_err());
    assert!(export(&dir.path().join("no.mp4"), (480, 640), &parts, &|_| false).is_err());
    assert!(!dir.path().join("no.mp4").exists());
    assert_eq!(files(), before + 1);
}

/// Whether Apple's reader, which is Safari's too, gets through a file.
fn apple_reads(path: &Path) -> Result<(), String> {
    let out = path.with_extension("read.mov");
    let done = std::process::Command::new("/usr/bin/avconvert")
        .args(["--preset", "PresetPassthrough", "--source"])
        .arg(path)
        .arg("--output")
        .arg(&out)
        .output()
        .expect("avconvert comes with macOS");
    match done.status.success() && out.exists() {
        true => Ok(()),
        false => Err(String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into()),
    }
}

#[test]
fn a_recording_is_read_by_apple_s_players() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.mp4");
    // Nothing moves for a while in the middle.
    let times: Vec<u64> = (0..90)
        .map(|n| n * FRAME + if n > 40 { 40_000_000_000 } else { 0 })
        .collect();
    record(&path, (480, 640), &times);
    apple_reads(&path).unwrap();

    // What a process that was killed leaves: the fragments until then. The
    // last of them is a picture's index and the picture.
    let whole = std::fs::read(&path).unwrap();
    let last = whole.windows(4).rposition(|w| w == b"moof").unwrap() - 4;
    let left = dir.path().join("left.mp4");
    std::fs::write(&left, &whole[..last]).unwrap();
    apple_reads(&left).unwrap();
    assert_eq!(Index::open(&left).unwrap().unwrap().entries().len(), 89);
}
