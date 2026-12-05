//! The recorded fixtures replay to the screens the shim produces today,
//! whichever frame encoding the connection negotiated: what the `replay`
//! example paints from a recording is what a live terminal shows.

use chasm_shim::frames::{ClientFrames, Snapshot};
use chasm_shim::vt::Core;
use chasm_shim_protocol::{Features, Frame, Screen, read_msg, write_msg};

#[path = "../examples/specimens/mod.rs"]
mod specimens;

/// The encodings a connection can negotiate for its frames.
const ENCODINGS: [Features; 2] = [Features::EMPTY, Features::ALL];

fn fixture(name: &str) -> Vec<Frame> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    let jsonl = std::fs::read_to_string(path).unwrap();
    (jsonl.lines())
        .map(|line| serde_json::from_str(line).expect("fixture frame"))
        .collect()
}

/// The frames `steps` produce in the shim's terminal for a connection
/// that negotiated `features`, as the shim sends them.
fn sent(features: Features, (cols, rows): (u16, u16), steps: &[Vec<u8>]) -> Vec<Frame> {
    let mut core = Core::new(cols, rows);
    let mut client = ClientFrames::new(features);
    let mut out = Vec::new();
    for bytes in steps {
        core.feed(bytes, &mut Vec::new());
        out.extend(client.frame(&Snapshot::of(&mut core), || 1));
    }
    out
}

/// The frames as the connection's client reads them off the wire.
fn received(sent: &[Frame]) -> Vec<Frame> {
    (sent.iter())
        .map(|frame| {
            let mut wire = Vec::new();
            write_msg(&mut wire, frame).unwrap();
            read_msg(&mut wire.as_slice()).unwrap().unwrap()
        })
        .collect()
}

/// The screens after each frame.
fn screens(frames: &[Frame]) -> Vec<Screen> {
    let mut screen = Screen::from_full(&frames[0]).expect("starts with a full frame");
    let mut out = vec![screen.clone()];
    for frame in &frames[1..] {
        screen.apply(frame).expect("frames follow each other");
        out.push(screen.clone());
    }
    out
}

/// What a screen paints. Fields the fixtures predate are left out.
fn painted(screen: &Screen) -> impl PartialEq + std::fmt::Debug + use<> {
    (
        screen.size,
        screen.cursor,
        screen.rows.clone(),
        screen.palette.clone(),
        screen.links.clone(),
        screen.title.clone(),
    )
}

fn assert_replays(name: &str, size: (u16, u16), steps: &[Vec<u8>]) {
    let recorded: Vec<_> = screens(&fixture(name)).iter().map(painted).collect();
    for features in ENCODINGS {
        let now: Vec<_> = (screens(&received(&sent(features, size, steps))).iter())
            .map(painted)
            .collect();
        assert_eq!(now, recorded, "{name} with {features:?}");
    }
}

#[test]
fn the_specimen_replays_as_recorded() {
    assert_replays(
        "specimen.jsonl",
        specimens::SPECIMEN,
        &specimens::specimen(),
    );
}

#[test]
fn the_cursor_strip_replays_as_recorded() {
    assert_replays("cursors.jsonl", specimens::CURSORS, &specimens::cursors());
}

/// Scrolling, a scroll region and rows rewritten in place: frames with
/// shifts and packed rows build the same screens as plain ones.
#[test]
fn shifted_and_packed_frames_replay_as_plain_ones() {
    let mut steps = specimens::specimen();
    for i in 0..30 {
        steps.push(format!("\x1b[0m\x1b[3{}mline {i}\r\n", i % 8).into_bytes());
    }
    steps.push(b"\x1b[3;10r\x1b[10;1H\r\nin the region\x1b[r".to_vec());
    steps.push(b"\x1b[5;1Hrewritten\x1b[2J\x1b[H".to_vec());
    steps.push(b"\x1b[2Mback\x1b[3L".to_vec());

    let size = specimens::SPECIMEN;
    let plain = sent(Features::EMPTY, size, &steps);
    let packed = sent(Features::ALL, size, &steps);
    assert!(
        packed.iter().any(|f| f.shift.is_some()),
        "a scroll is a shift"
    );
    assert!(packed.iter().any(|f| f.packed.is_some()));
    assert!(
        plain
            .iter()
            .all(|f| f.shift.is_none() && f.packed.is_none())
    );
    let painted_by =
        |frames: &[Frame]| -> Vec<_> { screens(&received(frames)).iter().map(painted).collect() };
    assert_eq!(painted_by(&packed), painted_by(&plain));
}
