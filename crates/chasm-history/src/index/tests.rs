use std::fs::{self, OpenOptions};
use std::io::Write;

use super::*;
use crate::adapters::{Agy, Claude, Pi};

struct Fixture {
    tmp: tempfile::TempDir,
    index: Index,
}

fn claude_line(sid: &str, kind: &str, ts: &str, text: &str) -> String {
    let content = if kind == "assistant" {
        format!(r#"[{{"type":"text","text":"{text}"}}]"#)
    } else {
        format!("\"{text}\"")
    };
    format!(
        r#"{{"type":"{kind}","sessionId":"{sid}","cwd":"/code/proj/wt","timestamp":"{ts}","message":{{"id":"{text}","content":{content}}}}}"#
    ) + "\n"
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_owned();
        let adapters: Vec<Box<dyn Adapter>> = vec![
            Box::new(Claude {
                root: root.join("claude"),
            }),
            Box::new(Pi {
                root: root.join("pi"),
            }),
            Box::new(Agy {
                root: root.join("agy"),
            }),
        ];
        let index = Index::open(&root.join(INDEX_FILE), adapters).unwrap();
        Self { tmp, index }
    }

    fn path(&self, rel: &str) -> PathBuf {
        let p = self.tmp.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        p
    }

    fn sync(&mut self) -> SyncStats {
        let stop = AtomicBool::new(false);
        self.index
            .sync(SyncOptions {
                readers: 2,
                stop: &stop,
                progress: &mut |_, _| {},
            })
            .unwrap()
    }

    fn search(&self, q: &str) -> Vec<Hit> {
        Searcher::open(&self.tmp.path().join(INDEX_FILE))
            .unwrap()
            .search(q, 20)
            .unwrap()
    }
}

fn ids(hits: &[Hit]) -> Vec<&str> {
    hits.iter().map(|h| h.native_id.as_str()).collect()
}

#[test]
fn finds_sessions_by_message_title_and_place_newest_first() {
    let mut f = Fixture::new();
    fs::write(
        f.path("claude/projects/-a/a1.jsonl"),
        claude_line("a1", "user", "2026-01-01T00:00:00Z", "refactor the parser")
            + &claude_line(
                "a1",
                "assistant",
                "2026-01-01T00:00:01Z",
                "The parser is tidy now",
            ),
    )
    .unwrap();
    fs::write(
        f.path("claude/projects/-a/a2.jsonl"),
        claude_line("a2", "user", "2026-02-01T00:00:00Z", "parsing dates"),
    )
    .unwrap();
    fs::write(
        f.path("pi/sessions/--x--/t_p1.jsonl"),
        concat!(
            r#"{"type":"session","id":"p1","timestamp":"2026-03-01T00:00:00Z","cwd":"/code/other"}"#,
            "\n",
            r#"{"type":"session_info","name":"Release notes"}"#,
            "\n",
        ),
    )
    .unwrap();
    let s = f.sync();
    assert_eq!((s.files, s.replaced, s.items), (3, 3, 3));

    let hits = f.search("pars");
    assert_eq!(ids(&hits), ["a2", "a1"]);
    let a1 = &hits[1];
    assert_eq!(a1.title, "refactor the parser");
    assert_eq!(a1.cwd, "/code/proj/wt");
    let snip = a1.snippet.as_ref().unwrap();
    assert_eq!(snip.role, Role::Assistant);
    assert_eq!(&snip.text[snip.matches[0].0..snip.matches[0].1], "pars");
    // A finished word no longer matches as a prefix.
    assert_eq!(ids(&f.search("pars ")), Vec::<&str>::new());

    let notes = f.search("release");
    assert_eq!(ids(&notes), ["p1"]);
    assert!(notes[0].snippet.is_none());
    assert_eq!(notes[0].title_matches, [(0, 7)]);
    assert_eq!(ids(&f.search("other")), ["p1"]);
    assert_eq!(ids(&f.search("")), ["p1", "a2", "a1"]);
    assert_eq!(ids(&f.search("parser tidy")), ["a1"]);

    // Each directory's latest session.
    let mut latest = Searcher::open(&f.tmp.path().join(INDEX_FILE))
        .unwrap()
        .latest_by_cwd()
        .unwrap();
    latest.sort();
    let ms = |s: &str| crate::adapters::parse_time(s).unwrap();
    assert_eq!(
        latest,
        [
            (
                "/code/other".into(),
                Harness::Pi,
                ms("2026-03-01T00:00:00Z")
            ),
            (
                "/code/proj/wt".into(),
                Harness::Claude,
                ms("2026-02-01T00:00:00Z")
            ),
        ]
    );

    let searcher = Searcher::open(&f.tmp.path().join(INDEX_FILE)).unwrap();
    let messages = searcher.messages(Harness::Claude, "a1").unwrap();
    let roles: Vec<(Role, &str)> = messages.iter().map(|m| (m.role, m.text.as_str())).collect();
    assert_eq!(
        roles,
        [
            (Role::User, "refactor the parser"),
            (Role::Assistant, "The parser is tidy now")
        ]
    );
    assert_eq!(messages[0].at_ms, Some(1_767_225_600_000));
    assert!(searcher.messages(Harness::Pi, "a1").unwrap().is_empty());
}

#[test]
fn appends_add_to_the_index_and_rewrites_replace_it() {
    let mut f = Fixture::new();
    let path = f.path("claude/projects/-a/a1.jsonl");
    fs::write(
        &path,
        claude_line("a1", "user", "2026-01-01T00:00:00Z", "alpha"),
    )
    .unwrap();
    f.sync();
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(claude_line("a1", "assistant", "2026-01-02T00:00:00Z", "beta").as_bytes())
        .unwrap();
    let s = f.sync();
    assert_eq!((s.appended, s.items, s.unchanged), (1, 1, 0));
    assert_eq!(ids(&f.search("alpha")), ["a1"]);
    assert_eq!(ids(&f.search("beta")), ["a1"]);
    assert_eq!(f.search("beta")[0].last_ms, 1_767_312_000_000);

    let s = f.sync();
    assert_eq!((s.unchanged, s.appended, s.replaced), (1, 0, 0));

    fs::write(
        &path,
        claude_line("a1", "user", "2026-01-01T00:00:00Z", "gamma"),
    )
    .unwrap();
    let s = f.sync();
    assert_eq!(s.replaced, 1);
    assert!(f.search("alpha").is_empty());
    assert!(f.search("beta").is_empty());
    assert_eq!(ids(&f.search("gamma")), ["a1"]);

    fs::remove_file(&path).unwrap();
    let s = f.sync();
    assert_eq!(s.removed, 1);
    assert!(f.search("").is_empty());
}

#[test]
fn an_index_of_another_version_is_rebuilt() {
    let mut f = Fixture::new();
    fs::write(
        f.path("claude/projects/-a/a1.jsonl"),
        claude_line("a1", "user", "2026-01-01T00:00:00Z", "alpha"),
    )
    .unwrap();
    f.sync();
    let db = f.tmp.path().join(INDEX_FILE);
    Connection::open(&db)
        .unwrap()
        .pragma_update(None, "user_version", 0)
        .unwrap();
    let adapters: Vec<Box<dyn Adapter>> = vec![Box::new(Claude {
        root: f.tmp.path().join("claude"),
    })];
    f.index = Index::open(&db, adapters).unwrap();
    assert!(f.search("").is_empty());
    assert_eq!(f.sync().replaced, 1);
    assert_eq!(ids(&f.search("alpha")), ["a1"]);
}

#[test]
fn a_database_that_isnt_an_index_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("other.sqlite");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("CREATE TABLE keep (x); INSERT INTO keep VALUES (1);")
        .unwrap();
    drop(conn);
    assert!(Index::open(&db, Vec::new()).is_err());
    let kept: i64 = Connection::open(&db)
        .unwrap()
        .query_row("SELECT x FROM keep", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 1);
}

#[test]
fn a_session_continues_from_its_newest_file_still_there() {
    let mut f = Fixture::new();
    let old = f.path("claude/projects/-a/old.jsonl");
    let new = f.path("claude/projects/-b/new.jsonl");
    fs::write(
        &old,
        claude_line("s1", "user", "2026-01-01T00:00:00Z", "alpha"),
    )
    .unwrap();
    fs::write(
        &new,
        claude_line("s1", "user", "2026-02-01T00:00:00Z", "beta"),
    )
    .unwrap();
    f.sync();
    let hits = f.search("alpha");
    assert_eq!(ids(&hits), ["s1"]);
    assert_eq!(hits[0].path, new);
    assert_eq!(hits[0].last_ms, 1_769_904_000_000);

    fs::remove_file(&new).unwrap();
    f.sync();
    let hits = f.search("alpha");
    assert_eq!(hits[0].path, old);
    assert!(f.search("beta").is_empty());
}

#[test]
fn a_session_whose_id_could_be_an_option_is_not_kept() {
    let mut f = Fixture::new();
    fs::write(
        f.path("claude/projects/-a/x.jsonl"),
        claude_line("--evil", "user", "2026-01-01T00:00:00Z", "alpha"),
    )
    .unwrap();
    f.sync();
    assert!(f.search("alpha").is_empty());
}

#[test]
fn a_conversation_agy_cleaned_is_dropped_though_its_brain_stays() {
    let mut f = Fixture::new();
    let transcript = include_str!("../../fixtures/agy/transcript_full.jsonl");
    for id in ["kept", "cleaned"] {
        fs::write(
            f.path(&format!(
                "agy/brain/{id}/.system_generated/logs/transcript_full.jsonl"
            )),
            transcript,
        )
        .unwrap();
        fs::write(f.path(&format!("agy/conversations/{id}.db")), "").unwrap();
    }
    f.sync();
    let mut found = ids(&f.search("uncommitted")).join(" ");
    assert!(
        found == "kept cleaned" || found == "cleaned kept",
        "{found}"
    );

    // `agy conversations clean` deletes the database, not the brain.
    fs::remove_file(f.path("agy/conversations/cleaned.db")).unwrap();
    assert_eq!(f.sync().removed, 1);
    assert_eq!(ids(&f.search("uncommitted")), ["kept"]);
    // Not found again.
    f.sync();
    found = ids(&f.search("uncommitted")).join(" ");
    assert_eq!(found, "kept");
}

#[test]
fn a_full_agy_transcript_replaces_the_short_one() {
    let mut f = Fixture::new();
    let logs = "agy/brain/c1/.system_generated/logs";
    fs::write(f.path("agy/conversations/c1.db"), "").unwrap();
    let short = include_str!("../../fixtures/agy/transcript.jsonl").replace(
        "Two findings; details sent.",
        "Two findings; shortonly sent.",
    );
    fs::write(f.path(&format!("{logs}/transcript.jsonl")), short).unwrap();
    f.sync();
    assert_eq!(ids(&f.search("shortonly")), ["c1"]);

    fs::write(
        f.path(&format!("{logs}/transcript_full.jsonl")),
        include_str!("../../fixtures/agy/transcript_full.jsonl"),
    )
    .unwrap();
    assert_eq!(f.sync().removed, 1);
    assert!(f.search("shortonly").is_empty());
    assert_eq!(ids(&f.search("uncommitted")), ["c1"]);
}
