use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chasm_device_protocol::journal::{
    ActionNote, ControlCause, Cursor, EndReason, Entry, GapReason, Item, JournalReader, Kinds,
    LogLine, MediaEntry, Record, segment,
};
use chasm_device_protocol::{
    ActionResult, Actor, Change, Delivered, ElementRef, InputEvent, Node, Press, Stop, Traits,
    TreeDiff, UiTree,
};
use chasm_run::session_dir::SessionLock;

use super::*;
use crate::clock::{Clock, Halt};
use crate::secrets::Certainty;

const BOOT: &str = "boot-1";

/// A clock that moves a millisecond every time it is read.
#[derive(Default)]
struct Ticks(AtomicU64);

impl Clock for Ticks {
    fn now_ns(&self) -> u64 {
        self.0.fetch_add(1_000_000, Ordering::SeqCst)
    }
    fn wall_ms(&self) -> u64 {
        7
    }
    fn wait(&self, _: Duration, _: &Halt) {}
}

fn open_at(dir: &Path, max_bytes: u64, clock: Arc<dyn Clock>) -> (Journal, Recovered) {
    let tmp = tempfile::tempdir().unwrap();
    let lock = SessionLock::try_acquire(tmp.path()).unwrap().unwrap();
    let mut recovered = recover(dir, BOOT, &lock).unwrap();
    let origin = Origin {
        device_id: "d".into(),
        run_id: "r".into(),
        instance: recovered.instances + 1,
        build_id: "b".into(),
        boot_uuid: BOOT.into(),
    };
    let journal = Journal::resume(
        dir.to_owned(),
        origin,
        clock,
        max_bytes,
        recovered.at.clone(),
        std::mem::take(&mut recovered.segments),
    )
    .unwrap();
    (journal, recovered)
}

pub(super) fn open(dir: &Path) -> (Journal, Recovered) {
    open_at(dir, 64 << 20, Arc::new(Ticks::default()))
}

fn log(message: &str) -> Entry {
    Entry::Log(LogLine {
        message: message.to_owned(),
        ..LogLine::default()
    })
}

fn agent() -> Actor {
    Actor::Agent {
        session: "s1".into(),
        turn: None,
    }
}

fn text(text: &str) -> Entry {
    Entry::Input {
        actor: Actor::User,
        action: None,
        event: InputEvent::Text { text: text.into() },
        error: None,
    }
}

fn items(dir: &Path, from: Cursor) -> Vec<Item> {
    let mut reader = JournalReader::open(dir, from).unwrap();
    std::iter::from_fn(|| reader.read_next().unwrap()).collect()
}

pub(super) fn records(dir: &Path) -> Vec<Record> {
    let record = |item| match item {
        Item::Record(record) => *record,
        Item::Gap(gap) => panic!("{gap:?}"),
    };
    items(dir, Cursor::Start).into_iter().map(record).collect()
}

/// All the bytes of a journal, to look for what must not be there.
fn bytes(dir: &Path) -> Vec<u8> {
    segment::list(dir)
        .unwrap()
        .into_iter()
        .flat_map(|i| fs::read(segment::path(dir, i)).unwrap())
        .collect()
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w == needle.as_bytes())
}

#[test]
fn a_torn_tail_is_dropped_wherever_it_is_cut() {
    let whole = tempfile::tempdir().unwrap();
    let (journal, _) = open(whole.path());
    journal.append(log("one")).unwrap();
    journal.append(log("two")).unwrap();
    drop(journal);
    let full = bytes(whole.path());
    let starts: Vec<usize> = {
        let mut reader = segment::SegmentReader::open(&segment::path(whole.path(), 1)).unwrap();
        let mut starts = Vec::new();
        while let segment::Step::Record(_) = reader.step().unwrap() {
            starts.push(reader.offset() as usize);
        }
        starts
    };
    // Every place in the last two records, and some in the header.
    for cut in (0..starts[0]).step_by(9).chain(starts[0]..=full.len()) {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(segment::path(tmp.path(), 1), &full[..cut]).unwrap();
        let kept = starts.iter().filter(|&&end| end <= cut).count();
        // A reader stops at the tear, before anything is repaired.
        assert_eq!(records(tmp.path()).len(), kept, "cut {cut}");

        let (journal, recovered) = open(tmp.path());
        assert_eq!(recovered.instances, u32::from(kept > 0), "cut {cut}");
        journal.append(log("after")).unwrap();
        let read = records(tmp.path());
        // The new segment's header and the record.
        assert_eq!(read.len(), kept + 2, "cut {cut}");
        for (i, record) in read.iter().enumerate() {
            assert_eq!(record.seq, i as u64 + 1, "cut {cut}");
        }
        assert!(read.is_sorted_by_key(|r| r.t), "cut {cut}");
    }
}

#[test]
fn damage_costs_the_rest_of_its_segment_and_is_told() {
    for damage_last in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            let (journal, _) = open(tmp.path());
            for i in 0..5 {
                journal.append(log(&format!("line {i}"))).unwrap();
            }
        }
        let path = segment::path(tmp.path(), if damage_last { 2 } else { 1 });
        let mut data = fs::read(&path).unwrap();
        let middle = data.len() * 3 / 4;
        data[middle] ^= 0xff;
        fs::write(&path, &data).unwrap();

        let (journal, _) = open(tmp.path());
        journal.append(log("after")).unwrap();
        let read = items(tmp.path(), Cursor::Start);
        let gaps: Vec<_> = read
            .iter()
            .filter_map(|item| match item {
                Item::Gap(gap) => Some(gap.reason),
                Item::Record(_) => None,
            })
            .collect();
        assert_eq!(gaps, [GapReason::Damaged]);
        let numbers: Vec<_> = read
            .iter()
            .filter_map(|item| match item {
                Item::Record(record) => Some(record.seq),
                Item::Gap(_) => None,
            })
            .collect();
        assert!(numbers.is_sorted_by(|a, b| a < b), "{numbers:?}");
        let Some(Item::Record(last)) = read.last() else {
            panic!("{read:?}");
        };
        assert_eq!(last.entry, log("after"));
    }
}

#[test]
fn the_journal_stays_within_its_cap_and_keeps_the_newest() {
    const CAP: u64 = 256 << 10;
    let tmp = tempfile::tempdir().unwrap();
    let (journal, _) = open_at(tmp.path(), CAP, Arc::new(Ticks::default()));
    let size = || -> u64 {
        segment::list(tmp.path())
            .unwrap()
            .into_iter()
            .map(|i| fs::metadata(segment::path(tmp.path(), i)).unwrap().len())
            .sum()
    };
    let mut from_the_start = JournalReader::open(tmp.path(), Cursor::Start).unwrap();
    from_the_start.read_next().unwrap();
    let mut last = 0;
    for i in 0..6000 {
        // Control isn't held back like logs are.
        let entry = Entry::Control {
            from: None,
            to: (i % 2 == 0).then(agent),
            cause: ControlCause::Asked,
        };
        last = journal.append(entry).unwrap();
        assert!(size() <= CAP, "{} after {i}", size());
    }
    assert!(size() > CAP / 2);
    let kept = records(tmp.path());
    assert!(kept.len() < 5000);
    assert_eq!(kept.last().unwrap().seq, last);
    // The oldest segment left says who had control when it began.
    assert!(matches!(kept[0].entry, Entry::Header(_)));

    // Asked for from the start, what is gone is told.
    let from_one = items(tmp.path(), Cursor::Seq(1));
    let Item::Gap(gap) = &from_one[0] else {
        panic!("{:?}", from_one[0]);
    };
    assert_eq!((gap.from_seq, gap.reason), (1, GapReason::Deleted));
    // So is it to a reader that fell behind. It still has the segment it
    // was in, which was deleted under it.
    let behind: Vec<_> = std::iter::from_fn(|| from_the_start.read_next().unwrap()).collect();
    let gaps = behind.iter().filter(|i| matches!(i, Item::Gap(_))).count();
    assert_eq!(gaps, 1);
    assert!(matches!(behind.last(), Some(Item::Record(r)) if r.seq == last));
}

#[test]
fn seeking_finds_the_first_record_at_a_time_or_number() {
    let tmp = tempfile::tempdir().unwrap();
    let (journal, _) = open_at(tmp.path(), 512 << 10, Arc::new(Ticks::default()));
    for _ in 0..4000 {
        let entry = Entry::Control {
            from: None,
            to: Some(agent()),
            cause: ControlCause::Asked,
        };
        journal.append(entry).unwrap();
    }
    assert!(segment::list(tmp.path()).unwrap().len() > 3);
    let all = records(tmp.path());
    let first = |from| match items(tmp.path(), from).first() {
        Some(Item::Record(record)) => Some(record.seq),
        None => None,
        other => panic!("{other:?}"),
    };
    for record in all.iter().step_by(97) {
        assert_eq!(first(Cursor::Time(record.t)), Some(record.seq));
        assert_eq!(
            first(Cursor::Time(record.t.saturating_sub(1))),
            Some(record.seq)
        );
        assert_eq!(first(Cursor::Seq(record.seq)), Some(record.seq));
    }
    let last = all.last().unwrap();
    assert_eq!(first(Cursor::Time(last.t + 1)), None);
    assert_eq!(first(Cursor::End), None);
}

#[test]
fn a_reader_at_the_end_finds_what_comes_later_across_segments() {
    let tmp = tempfile::tempdir().unwrap();
    let (journal, _) = open_at(tmp.path(), 1 << 20, Arc::new(Ticks::default()));
    journal.append(log("before")).unwrap();
    let mut reader = JournalReader::open(tmp.path(), Cursor::End).unwrap();
    let mut next_seq = reader.next_seq();
    assert_eq!(next_seq, journal.next_seq());
    for round in 0..50 {
        let note = Entry::ActionStarted {
            id: round,
            actor: agent(),
            action: ActionNote::Wait { after: None },
            step: None,
        };
        for _ in 0..100 {
            journal.append(note.clone()).unwrap();
        }
        journal.append(log("between")).unwrap();
        loop {
            let chunk = reader.read(Kinds::ACTION, 2000).unwrap();
            assert_eq!(chunk.gap, None);
            assert!(chunk.frames.len() <= 2000);
            for record in chunk.records().unwrap() {
                assert!(record.seq >= next_seq);
                assert_eq!(record.kind, Kinds::ACTION);
            }
            next_seq = chunk.next_seq;
            if chunk.end {
                break;
            }
        }
        assert_eq!(next_seq, journal.next_seq());
    }
    assert!(segment::list(tmp.path()).unwrap().len() > 1);
}

#[test]
fn a_secret_is_in_no_record() {
    let tmp = tempfile::tempdir().unwrap();
    let (journal, _) = open(tmp.path());
    let secret = "hunter2 ünd";
    let secrets = journal.secrets();
    secrets.learn(secret, Certainty::Sure);
    secrets.learn("ab", Certainty::Sure);
    let before = bytes(tmp.path()).len();

    // Typed whole and key by key.
    journal.append_input(text(secret), Privacy::Secret).unwrap();
    let one = bytes(tmp.path()).len();
    assert!(one > before);
    for usage in 4..14 {
        for phase in [Press::Down, Press::Up] {
            let key = Entry::Input {
                actor: Actor::User,
                action: None,
                event: InputEvent::Key { usage, phase },
                error: None,
            };
            // The default is that input is secret.
            journal.append(key).unwrap();
        }
    }
    assert_eq!(bytes(tmp.path()).len(), one, "the length must not show");

    // Shown or logged by the app.
    let field = |value: &str, traits: u32| Node {
        element: ElementRef {
            id: 1,
            label: Some(format!("You typed {secret}!")),
            ..ElementRef::default()
        },
        value: Some(value.to_owned()),
        traits: Traits(traits),
        ..Node::default()
    };
    let tree = UiTree {
        nodes: vec![
            field("•••••••", Traits::SECURE),
            field(secret, 0),
            field("ab", 0),
        ],
        ..UiTree::default()
    };
    assert_eq!(journal.append_tree(&tree), Ok(true));
    assert_eq!(journal.append_tree(&tree), Ok(false));
    journal
        .append(log(&format!("login pass={secret} ok")))
        .unwrap();
    let result = ActionResult {
        diff: TreeDiff {
            // The app shows the field's text: secure before, plain now.
            changed: vec![Change {
                before: field("•••", Traits::SECURE),
                after: field("other secret", 0),
            }],
            added: vec![field("••••", Traits::SECURE)],
            ..TreeDiff::default()
        },
        errors: vec![format!("bad password {secret}")],
        ..ActionResult::stopped(Stop::Settled, Delivered::All)
    };
    journal
        .append(Entry::ActionFinished {
            id: 1,
            result: Box::new(result),
        })
        .unwrap();
    // And typed where it is no secret.
    journal
        .append_input(text("open text"), Privacy::Open)
        .unwrap();

    let written = bytes(tmp.path());
    for hidden in [secret, "•", "other secret"] {
        assert!(!contains(&written, hidden), "{hidden}");
    }
    assert!(contains(&written, "login pass=[redacted] ok"));
    assert!(contains(&written, "open text"));
    let secure = records(tmp.path())
        .iter()
        .filter(|r| matches!(r.entry, Entry::SecureInput { .. }))
        .count();
    assert_eq!(secure, 1);
    let trees: Vec<_> = records(tmp.path())
        .into_iter()
        .filter_map(|r| match r.entry {
            Entry::Tree(tree) => Some(tree.nodes[2].value.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(trees, [Some("[redacted]".to_owned())]);
}

/// A journal in a directory of its own that knows `secrets`.
fn knowing(secrets: &[&str]) -> (tempfile::TempDir, Journal) {
    let tmp = tempfile::tempdir().unwrap();
    let (journal, _) = open(tmp.path());
    for secret in secrets {
        journal.secrets().learn(secret, Certainty::Sure);
    }
    (tmp, journal)
}

fn messages(dir: &Path) -> Vec<String> {
    let message = |r: Record| match r.entry {
        Entry::Log(line) => Some(line.message),
        _ => None,
    };
    records(dir).into_iter().filter_map(message).collect()
}

#[test]
fn a_secret_that_is_a_word_of_the_format_damages_no_record() {
    let (tmp, journal) = knowing(&["User", "Info", "Home", "boot", "s1"]);
    let taken = Entry::Control {
        from: Some(agent()),
        to: Some(Actor::User),
        cause: ControlCause::Asked,
    };
    journal.append(taken.clone()).unwrap();
    journal.append(log("the User is Home")).unwrap();
    drop(journal);
    let (_, recovered) = open(tmp.path());
    assert_eq!(recovered.at.control, Some(Actor::User));
    assert_eq!(records(tmp.path())[1].entry, taken);
    assert_eq!(messages(tmp.path()), ["the [redacted] is [redacted]"]);
}

#[test]
fn secrets_that_overlap_leave_nothing_of_each_other() {
    let secrets = ["hunter2", "hunter2!X9", "X9-horse", "abab"];
    for order in [secrets, [secrets[3], secrets[2], secrets[1], secrets[0]]] {
        let (tmp, journal) = knowing(&order);
        for text in [
            "<hunter2!X9>",
            "<hunter2!X9-horse>",
            "<ababab>",
            "<hunter2>",
        ] {
            journal.append(log(text)).unwrap();
        }
        assert_eq!(messages(tmp.path()), ["<[redacted]>"; 4]);
    }
}

#[test]
fn other_texts_dont_push_a_password_out() {
    let (tmp, journal) = knowing(&["hunter2horse"]);
    for i in 0..40 {
        let pasted = format!("pasted {i}");
        journal.secrets().learn(&pasted, Certainty::Possible);
    }
    journal.append(log("hunter2horse")).unwrap();
    assert_eq!(messages(tmp.path()), ["[redacted]"]);
}

fn shot() -> Entry {
    Entry::Media(MediaEntry::Screenshot { file: "a".into() })
}

#[test]
fn what_couldnt_be_recorded_of_the_state_is_made_up_for() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("journal");
    let away = tmp.path().join("away");
    fs::create_dir(&dir).unwrap();
    let (journal, _) = open_at(&dir, 16 << 10, Arc::new(Ticks::default()));
    journal
        .append(Entry::Control {
            from: None,
            to: Some(agent()),
            cause: ControlCause::Asked,
        })
        .unwrap();
    fs::rename(&dir, &away).unwrap();
    // Up to where the next record needs a segment, which can't be made.
    while journal.append(log(&"x".repeat(500))).is_ok() {}
    let taken = Entry::Control {
        from: Some(agent()),
        to: Some(Actor::User),
        cause: ControlCause::Asked,
    };
    assert!(journal.append(taken).is_err());
    assert!(journal.pause(true).is_err());
    fs::rename(&away, &dir).unwrap();
    // Without another record, and once.
    assert_eq!(journal.catch_up(), Some(Ok(())));
    assert_eq!(journal.catch_up(), None);
    drop(journal);
    let (journal, recovered) = open_at(&dir, 16 << 10, Arc::new(Ticks::default()));
    assert_eq!(recovered.at.control, Some(Actor::User));
    assert!(recovered.at.paused);
    assert!(
        records(&dir)
            .iter()
            .any(|r| matches!(r.entry, Entry::Lost { count } if count > 2))
    );

    // With one that says nothing of it.
    fs::rename(&dir, &away).unwrap();
    while journal.append(shot()).is_ok() {}
    assert!(journal.pause(false).is_err());
    assert!(!journal.is_paused());
    fs::rename(&away, &dir).unwrap();
    journal.append(shot()).unwrap();
    assert_eq!(journal.catch_up(), None);
    drop(journal);
    let (_, recovered) = open(&dir);
    assert_eq!(recovered.at.control, Some(Actor::User));
    assert!(!recovered.at.paused);
}

#[test]
fn an_endless_log_leaves_room_for_the_rest() {
    let tmp = tempfile::tempdir().unwrap();
    let (journal, _) = open(tmp.path());
    let line = log(&"x".repeat(4000));
    // Ten seconds of it, a line every millisecond.
    for _ in 0..10_000 {
        journal.append(line.clone()).unwrap();
    }
    let size = bytes(tmp.path()).len();
    assert!(size < 11 * (300 << 10), "{size}");
    let (mut kept, mut dropped) = (0, 0);
    for record in records(tmp.path()) {
        match record.entry {
            Entry::Log(_) => kept += 1,
            Entry::LogsDropped { count } => dropped += count,
            _ => {}
        }
    }
    // The last second's are counted with the next one's first line.
    assert!(kept > 0 && kept + dropped > 8900 && kept + dropped <= 10_000);
}

#[test]
fn records_that_cant_be_written_are_counted() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("journal");
    fs::create_dir(&dir).unwrap();
    // Small segments, so that a new one is needed soon and can't be made.
    let (journal, _) = open_at(&dir, 16 << 10, Arc::new(Ticks::default()));
    fs::rename(&dir, tmp.path().join("away")).unwrap();
    let entry = || log(&"x".repeat(500));
    let mut lost = 0;
    for _ in 0..20 {
        lost += u64::from(journal.append(entry()).is_err());
    }
    assert!(lost > 0);
    fs::rename(tmp.path().join("away"), &dir).unwrap();
    journal.append(entry()).unwrap();
    let read = records(&dir);
    let counted: Vec<_> = read
        .iter()
        .filter_map(|r| match r.entry {
            Entry::Lost { count } => Some(count),
            _ => None,
        })
        .collect();
    assert_eq!(counted, [lost]);
}

#[test]
fn the_next_shim_knows_who_had_control_and_what_was_cut_off() {
    let tmp = tempfile::tempdir().unwrap();
    let (journal, _) = open(tmp.path());
    let started = |id| Entry::ActionStarted {
        id,
        actor: agent(),
        action: ActionNote::Wait { after: None },
        step: None,
    };
    let settled = ActionResult::stopped(Stop::Settled, Delivered::All);
    journal.append(started(1)).unwrap();
    journal
        .append(Entry::ActionFinished {
            id: 1,
            result: Box::new(settled.clone()),
        })
        .unwrap();
    journal.append(started(2)).unwrap();
    journal
        .append(Entry::Control {
            from: Some(agent()),
            to: Some(Actor::User),
            cause: ControlCause::Input,
        })
        .unwrap();
    drop(journal);
    let (journal, recovered) = open(tmp.path());
    assert_eq!(recovered.at.control, Some(Actor::User));
    assert_eq!(recovered.interrupted, [2]);
    assert_eq!(recovered.actions[0], (1, settled));
    assert_eq!(recovered.actions[1].1.stop, Stop::Interrupted);
    drop(journal);
    // Only the header of the last segment says it now.
    let (_, recovered) = open(tmp.path());
    assert_eq!(recovered.at.control, Some(Actor::User));
    assert_eq!(recovered.instances, 2);
}

#[test]
fn a_run_ends_with_the_boot() {
    let tmp = tempfile::tempdir().unwrap();
    drop(open(tmp.path()));
    let before = bytes(tmp.path());
    let lock = SessionLock::try_acquire(tmp.path()).unwrap().unwrap();
    let refused = recover(tmp.path(), "boot-2", &lock);
    assert!(
        matches!(refused, Err(RecoverError::Rebooted)),
        "{refused:?}"
    );
    assert_eq!(bytes(tmp.path()), before);
}

#[test]
fn nothing_follows_the_end() {
    let tmp = tempfile::tempdir().unwrap();
    let (journal, _) = open(tmp.path());
    journal.close(EndReason::Shutdown);
    journal.append(log("late")).unwrap();
    let last = records(tmp.path()).pop().unwrap();
    assert!(matches!(last.entry, Entry::Ended { .. }));
}

#[test]
#[cfg(unix)]
fn segments_are_the_users_alone() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let _journal = open(tmp.path());
    let file = fs::File::open(segment::path(tmp.path(), 1)).unwrap();
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
}

/// Not a check: prints what a full journal costs. Run it in release mode
/// with `--run-ignored only --no-capture`.
#[test]
#[ignore = "a measurement"]
fn measure() {
    use std::time::Instant;
    let tmp = tempfile::tempdir().unwrap();
    let (journal, _) = open(tmp.path());
    let entry = |i: u32| Entry::Input {
        actor: Actor::User,
        action: None,
        event: InputEvent::Touch {
            finger: 0,
            phase: chasm_device_protocol::TouchPhase::Move,
            at: chasm_device_protocol::Point::new(i as f32, 1.5),
            edge: None,
        },
        error: None,
    };
    let count = 450_000;
    let start = Instant::now();
    for i in 0..count {
        journal.append_input(entry(i), Privacy::Open).unwrap();
    }
    let per = start.elapsed() / count;
    let size = bytes(tmp.path()).len();
    println!("append: {per:?} each, {} bytes each", size / count as usize);
    println!("journal: {} MB", size >> 20);
    let newest = journal.next_seq();
    let mut worst = Duration::ZERO;
    for part in 1..20u64 {
        // The clock's tick is a millisecond per record.
        let t = newest * part / 20 * 1_000_000;
        let start = Instant::now();
        JournalReader::open(tmp.path(), Cursor::Time(t)).unwrap();
        worst = worst.max(start.elapsed());
    }
    println!("seek: {worst:?} at worst");
    drop(journal);
    let start = Instant::now();
    open(tmp.path());
    println!("recovery: {:?}", start.elapsed());
}
