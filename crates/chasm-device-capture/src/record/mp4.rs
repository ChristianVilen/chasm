//! Bytes of a fragmented MP4 with one HEVC track (ISO/IEC 14496-12 and -15).
//!
//! Such a file is a header and then independent fragments, so it is playable
//! after every append, whatever happens to the process that writes it.

/// Ticks of a file's clock in a second. A sample's duration is a 32-bit count
/// of them, which holds 13 hours, and 90 kHz is exact for the usual rates.
pub const TIMESCALE: u32 = 90_000;

/// What the header says about the pictures.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Track {
    pub width: u16,
    pub height: u16,
    /// The `hvcC` record of the encoder's format description.
    pub hvcc: Vec<u8>,
}

/// One encoded picture, its NAL units length-prefixed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sample {
    /// When it appears, in ticks since the file's start.
    pub at: u64,
    pub key: bool,
    pub data: Vec<u8>,
}

/// A fragment's bytes, and where the last sample's duration is in them. The
/// picture stays until the next one appears, whose time isn't known yet.
pub struct Fragment {
    pub bytes: Vec<u8>,
    pub last_duration_at: usize,
}

fn atom(out: &mut Vec<u8>, name: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(name);
    body(out);
    let size = u32::try_from(out.len() - start).expect("a box under 4 GB");
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

fn full(out: &mut Vec<u8>, name: &[u8; 4], version_flags: u32, body: impl FnOnce(&mut Vec<u8>)) {
    atom(out, name, |out| {
        u32s(out, &[version_flags]);
        body(out);
    });
}

fn u32s(out: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

fn u16s(out: &mut Vec<u8>, values: &[u16]) {
    for value in values {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

const IDENTITY: [u32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];
const TRACK_ID: u32 = 1;
const SYNC_SAMPLE: u32 = 0x0200_0000;
const DEPENDENT_SAMPLE: u32 = 0x0101_0000;

/// All pictures of a file that isn't in fragments.
#[derive(Default)]
pub struct Table {
    /// Where the first picture is. The others follow on it.
    pub data_at: u64,
    pub durations: Vec<u32>,
    pub sizes: Vec<u32>,
    /// The numbers of the key frames, from 1.
    pub keys: Vec<u32>,
}

/// What a file that isn't in fragments starts with.
pub const PLAIN_TYPE: &[u8] = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";

/// The bytes a file starts with.
pub fn header(track: &Track) -> Vec<u8> {
    let mut out = Vec::new();
    atom(&mut out, b"ftyp", |out| {
        out.extend_from_slice(b"iso6");
        u32s(out, &[0]);
        out.extend_from_slice(b"iso6mp42hvc1");
    });
    movie(&mut out, track, None);
    out
}

/// The index of a file that isn't in fragments.
pub fn index(track: &Track, table: &Table) -> Vec<u8> {
    let mut out = Vec::new();
    movie(&mut out, track, Some(table));
    out
}

/// Describes the movie. Without a table its pictures and its length are in
/// the fragments.
fn movie(out: &mut Vec<u8>, track: &Track, table: Option<&Table>) {
    let length = table.map_or(0, |t| t.durations.iter().map(|d| u64::from(*d)).sum());
    atom(out, b"moov", |out| {
        // Version 1 has 64-bit times, which may be unknown.
        full(out, b"mvhd", 1 << 24, |out| {
            u32s(out, &[0, 0, 0, 0, TIMESCALE]);
            out.extend_from_slice(&length.to_be_bytes());
            u32s(out, &[0x1_0000]);
            u16s(out, &[0x100, 0]);
            u32s(out, &[0, 0]);
            u32s(out, &IDENTITY);
            u32s(out, &[0; 6]);
            u32s(out, &[TRACK_ID + 1]);
        });
        atom(out, b"trak", |out| {
            // Enabled and in the movie.
            full(out, b"tkhd", 1 << 24 | 3, |out| {
                u32s(out, &[0, 0, 0, 0, TRACK_ID, 0]);
                out.extend_from_slice(&length.to_be_bytes());
                u32s(out, &[0, 0]);
                u16s(out, &[0; 4]);
                u32s(out, &IDENTITY);
                u32s(
                    out,
                    &[u32::from(track.width) << 16, u32::from(track.height) << 16],
                );
            });
            atom(out, b"mdia", |out| media(out, track, table, length));
        });
        if table.is_none() {
            atom(out, b"mvex", |out| {
                full(out, b"trex", 0, |out| u32s(out, &[TRACK_ID, 1, 0, 0, 0]));
            });
        }
    });
}

fn media(out: &mut Vec<u8>, track: &Track, table: Option<&Table>, length: u64) {
    full(out, b"mdhd", 1 << 24, |out| {
        u32s(out, &[0, 0, 0, 0, TIMESCALE]);
        out.extend_from_slice(&length.to_be_bytes());
        // The language "und".
        u16s(out, &[0x55c4, 0]);
    });
    full(out, b"hdlr", 0, |out| {
        u32s(out, &[0]);
        out.extend_from_slice(b"vide");
        u32s(out, &[0; 3]);
        out.extend_from_slice(b"video\0");
    });
    atom(out, b"minf", |out| {
        full(out, b"vmhd", 1, |out| u16s(out, &[0; 4]));
        atom(out, b"dinf", |out| {
            full(out, b"dref", 0, |out| {
                u32s(out, &[1]);
                // The samples are in this file.
                full(out, b"url ", 1, |_| {});
            });
        });
        atom(out, b"stbl", |out| {
            full(out, b"stsd", 0, |out| {
                u32s(out, &[1]);
                atom(out, b"hvc1", |out| picture_format(out, track));
            });
            match table {
                Some(table) => tables(out, table),
                None => tables(out, &Table::default()),
            }
        });
    });
}

/// Where each picture is and how long it stays, all in one chunk.
fn tables(out: &mut Vec<u8>, table: &Table) {
    let count = |len: usize| u32::try_from(len).expect("few pictures");
    full(out, b"stts", 0, |out| {
        let runs: Vec<_> = table.durations.chunk_by(|a, b| a == b).collect();
        u32s(out, &[count(runs.len())]);
        for run in runs {
            u32s(out, &[count(run.len()), run[0]]);
        }
    });
    let any = !table.sizes.is_empty();
    // Without it every picture would be a key frame.
    if any {
        full(out, b"stss", 0, |out| {
            u32s(out, &[count(table.keys.len())]);
            u32s(out, &table.keys);
        });
    }
    full(out, b"stsc", 0, |out| {
        u32s(out, &[any.into()]);
        if any {
            u32s(out, &[1, count(table.sizes.len()), 1]);
        }
    });
    full(out, b"stsz", 0, |out| {
        u32s(out, &[0, count(table.sizes.len())]);
        u32s(out, &table.sizes);
    });
    if any {
        full(out, b"co64", 0, |out| {
            u32s(out, &[1]);
            out.extend_from_slice(&table.data_at.to_be_bytes());
        });
    } else {
        // Apple's reader calls a file with an empty `co64` damaged once it
        // comes to the fragments, and Safari doesn't play it.
        full(out, b"stco", 0, |out| u32s(out, &[0]));
    }
}

fn picture_format(out: &mut Vec<u8>, track: &Track) {
    out.extend_from_slice(&[0; 6]);
    u16s(out, &[1]);
    out.extend_from_slice(&[0; 16]);
    u16s(out, &[track.width, track.height]);
    // 72 dpi each way.
    u32s(out, &[0x48_0000, 0x48_0000, 0]);
    u16s(out, &[1]);
    // No compressor name.
    out.extend_from_slice(&[0; 32]);
    u16s(out, &[24, 0xffff]);
    atom(out, b"hvcC", |out| out.extend_from_slice(&track.hvcc));
    atom(out, b"colr", |out| {
        out.extend_from_slice(b"nclx");
        // BT.709 primaries, which are sRGB's, sRGB's curve, BT.601's matrix.
        u16s(out, &[1, 13, 6]);
        // Full range.
        out.push(0x80);
    });
}

/// The samples as one fragment, `number` counting from 1. The last sample
/// lasts `last_duration` ticks until its duration is rewritten.
pub fn fragment(number: u32, samples: &[Sample], last_duration: u32) -> Fragment {
    let first = samples.first().map_or(0, |s| s.at);
    let mut out = Vec::new();
    let mut data_offset_at = 0;
    let mut last_duration_at = 0;
    atom(&mut out, b"moof", |out| {
        full(out, b"mfhd", 0, |out| u32s(out, &[number]));
        atom(out, b"traf", |out| {
            // Offsets count from the fragment's own start.
            full(out, b"tfhd", 0x02_0000, |out| u32s(out, &[TRACK_ID]));
            full(out, b"tfdt", 0x0100_0000, |out| {
                out.extend_from_slice(&first.to_be_bytes());
            });
            // A data offset, and each sample's duration, size and flags.
            full(out, b"trun", 0x701, |out| {
                u32s(out, &[u32::try_from(samples.len()).expect("few samples")]);
                data_offset_at = out.len();
                u32s(out, &[0]);
                for (index, sample) in samples.iter().enumerate() {
                    last_duration_at = out.len();
                    let duration = samples
                        .get(index + 1)
                        .map_or(last_duration, |next| ticks32(next.at - sample.at));
                    let flags = if sample.key {
                        SYNC_SAMPLE
                    } else {
                        DEPENDENT_SAMPLE
                    };
                    let size = u32::try_from(sample.data.len()).expect("a sample under 4 GB");
                    u32s(out, &[duration, size, flags]);
                }
            });
        });
    });
    let data_offset = u32::try_from(out.len() + 8).expect("a short index");
    out[data_offset_at..data_offset_at + 4].copy_from_slice(&data_offset.to_be_bytes());
    atom(&mut out, b"mdat", |out| {
        for sample in samples {
            out.extend_from_slice(&sample.data);
        }
    });
    Fragment {
        bytes: out,
        last_duration_at,
    }
}

/// Nanoseconds in the file's ticks, rounded down.
pub fn ticks(ns: u64) -> u64 {
    let ticks = u128::from(ns) * u128::from(TIMESCALE) / 1_000_000_000;
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// A duration as the file can hold it.
pub fn ticks32(ticks: u64) -> u32 {
    u32::try_from(ticks).unwrap_or(u32::MAX)
}
