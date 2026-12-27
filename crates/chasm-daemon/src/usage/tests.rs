use std::io::Write;
use std::path::PathBuf;

use chasm_history::Source;
use chasm_history::cursor::Stat;
use chasm_history::usage::{Call, Tokens};
use chasm_protocol::{UsageRange, UsageReport};
use rusqlite::params;

use super::*;

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// When the tests' days are: one that starts at a midnight.
const T: i64 = 20_000 * DAY;
const CHAT: &str = "01K0A7Z8B4C5D6E7F8G9HJKMNP";
const WORKER: &str = "01K0A7Z8B4C5D6E7F8G9HJKMNQ";

struct World {
    dir: tempfile::TempDir,
    usage: Connection,
    chasm: Connection,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            usage: store::open(&dir.path().join(store::FILE)).unwrap(),
            chasm: crate::db::open(&dir.path().join(crate::db::DB_FILE)).unwrap(),
            dir,
        }
    }

    /// A chasm session that ran agent session `native` from `from` to `to`.
    fn chat(&self, id: &str, native: &str, from: i64, to: i64, lead: Option<&str>) {
        self.chasm
            .execute(
                "INSERT INTO sessions (session_id, profile_id, cwd, created_at, harness, \
                 parent_session) VALUES (?1, 'p', '/w/app', ?2, 'claude', ?3)",
                params![id, from, lead],
            )
            .unwrap();
        self.chasm
            .execute(
                "INSERT INTO provider_sessions VALUES (?1, ?2)",
                [native, id],
            )
            .unwrap();
        self.chasm
            .execute(
                "INSERT INTO runs (session_id, run_id, end_reason, ended_at) \
                 VALUES (?1, '1', 'exited', ?2)",
                params![id, to],
            )
            .unwrap();
        self.usage
            .execute("INSERT INTO runs VALUES (?1, 1, ?2)", params![id, from])
            .unwrap();
    }

    fn reported(&self, id: &str, at: i64, input: i64, cost: Option<f64>) {
        self.chasm
            .execute(
                "INSERT INTO chat_usage VALUES (?1, 1, ?2, 'claude-x[1m]', 0, ?2, ?3, 1000, 0, \
                 10, ?4)",
                params![id, at, input, cost],
            )
            .unwrap();
    }

    fn call(&mut self, native: &str, key: i64, at_ms: i64, input: u64) {
        self.logged(native, key, at_ms, |call| call.tokens.input = input);
    }

    fn logged(&mut self, native: &str, key: i64, at_ms: i64, with: impl FnOnce(&mut Call)) {
        let tx = self.usage.transaction().unwrap();
        let session = store::session(&tx, Harness::Claude, native, None, None).unwrap();
        tx.execute(
            "UPDATE sessions SET profile_id = coalesce(profile_id, 'p') WHERE id = ?1",
            [session],
        )
        .unwrap();
        let mut call = Call {
            key,
            at_ms,
            model: "claude-x".into(),
            tokens: Tokens::default(),
            fast: Some(false),
            cost_usd: None,
        };
        with(&mut call);
        store::add(&tx, session, &call).unwrap();
        tx.commit().unwrap();
    }

    fn limit(&self, resets: i64, pct: u16, at: i64) {
        store::limit(&self.usage, "p", Harness::Claude, resets, pct, at).unwrap();
    }

    fn report(&self, range: UsageRange, now: i64) -> UsageReport {
        self.report_of("p", range, now)
    }

    fn report_of(&self, profile: &str, range: UsageRange, now: i64) -> UsageReport {
        let query = UsageQuery {
            profile: Some(profile.into()),
            harness: Some(Harness::Claude),
            range,
            midnights: (0..40)
                .rev()
                .map(|n| now.div_euclid(DAY) * DAY - n * DAY)
                .collect(),
        };
        let dbs = report::Dbs {
            usage: &self.usage,
            chasm: &self.chasm,
        };
        report::report(
            &dbs,
            &query,
            now,
            &HashMap::new(),
            &prices::Prices::shipped(),
        )
        .unwrap()
    }
}

/// Each chat's name in the tests, uncached input, and points of the limit.
fn used(report: &UsageReport) -> Vec<(String, u64, f64)> {
    let mut out: Vec<_> = (report.chats.iter().enumerate())
        .map(|(at, chat)| {
            let uses = report.uses.iter().filter(|u| u.chat == at as u32);
            let (input, limit) = uses.fold((0, 0.), |(input, limit), u| {
                (input + u.input, limit + u.limit.unwrap_or(0.))
            });
            let name = (chat.session.map(|s| s.to_string()))
                .or(chat.native_id.clone())
                .unwrap();
            (name, input, limit)
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

const WEEK: UsageRange = UsageRange::Days { days: 7 };

#[test]
fn a_chat_uses_what_its_runs_reported_and_its_log_adds_only_what_ran_outside() {
    let mut w = World::new();
    w.chat(CHAT, "n1", T, T + HOUR, None);
    w.reported(CHAT, T + 1, 500, Some(0.25));
    // The same turn as the log tells it, then a turn in a terminal.
    w.call("n1", 1, T + 1, 480);
    w.call("n1", 2, T + 5 * HOUR, 70);
    // A fork outside chasm repeats both and adds one.
    w.call("fork", 1, T + 1, 480);
    w.call("fork", 2, T + 5 * HOUR, 70);
    w.call("fork", 3, T + 6 * HOUR, 5);
    let report = w.report(WEEK, T + 7 * HOUR);
    let total: u64 = used(&report).iter().map(|(_, n, _)| n).sum();
    assert_eq!(total, 575);
    assert_eq!(used(&report)[0], (CHAT.into(), 500, 0.));
    assert_eq!(report.uses[0].cached, 1000);
    assert_eq!(report.models, ["claude-x"]);
    let chat = report.chats.iter().find(|c| c.session.is_some()).unwrap();
    assert_eq!(chat.whole, None);
}

#[test]
fn a_chat_used_before_the_range_says_what_all_of_it_used() {
    let w = World::new();
    w.chat(CHAT, "n1", T - 20 * DAY, T + HOUR, None);
    w.reported(CHAT, T - 20 * DAY, 100, Some(1.));
    w.reported(CHAT, T, 10, Some(1.));
    let report = w.report(WEEK, T + HOUR);
    assert_eq!(used(&report), [(CHAT.into(), 10, 0.)]);
    let whole = report.chats[0].whole.as_ref().unwrap();
    assert_eq!((whole.input, whole.cost_usd), (2110, Some(2.)));
}

#[test]
fn a_worker_names_its_lead_even_if_that_used_nothing() {
    let w = World::new();
    w.chat(CHAT, "n1", T, T + HOUR, None);
    w.chat(WORKER, "n2", T, T + HOUR, Some(CHAT));
    w.reported(WORKER, T + 1, 10, None);
    let report = w.report(WEEK, T + HOUR);
    let worker = (report.chats.iter())
        .find(|c| c.lead.is_some())
        .expect("the worker");
    let lead = &report.chats[worker.lead.unwrap() as usize];
    assert_eq!(lead.session.unwrap().to_string(), CHAT);
}

#[test]
fn only_the_profile_asked_about_shows() {
    let mut w = World::new();
    w.chat(CHAT, "n1", T, T + HOUR, None);
    w.reported(CHAT, T + 1, 10, None);
    w.call("o", 9, T, 5);
    w.limit(T + DAY, 40, T);
    assert_eq!(w.report(WEEK, T + HOUR).chats.len(), 2);
    let other = w.report_of("other", UsageRange::LimitWeek {}, T + HOUR);
    assert!(other.chats.is_empty() && other.limit.is_none());
}

/// Each rise goes to the calls since the report before, and one with none
/// to the calls after it; together they make up what was reported.
#[test]
fn a_rise_of_the_limit_is_split_between_the_chats_that_ran() {
    let mut w = World::new();
    let resets = T + 7 * DAY;
    w.call("a", 1, T + HOUR, 300);
    w.call("b", 2, T + HOUR, 100);
    w.limit(resets, 4, T + 2 * HOUR);
    // Nothing ran: the rise is the next calls'.
    w.limit(resets, 5, T + 3 * HOUR);
    w.call("b", 3, T + 4 * HOUR, 10);
    // Reported a second later, of the same week.
    w.limit(resets + 1000, 10, T + 5 * HOUR);
    w.limit(resets, 10, T + 6 * HOUR);
    w.call("a", 4, T + 7 * HOUR, 1000);
    let report = w.report(UsageRange::LimitWeek {}, T + DAY);
    assert_eq!(report.from_ms, T);
    let limit = report.limit.clone().unwrap();
    assert_eq!((limit.used_pct, limit.resets_at_ms), (10, resets));
    assert_eq!(
        used(&report),
        [("a".into(), 1300, 3.), ("b".into(), 110, 7.)]
    );
}

#[test]
fn a_cost_the_agent_does_not_say_is_worked_out_as_its_log_tells() {
    const OPUS: &str = "claude-opus-5-6";
    let mut w = World::new();
    w.chat(CHAT, "n1", T, T + HOUR, None);
    let write = |w: &World, at: i64, cost: Option<f64>| {
        w.chasm
            .execute(
                "INSERT INTO chat_usage VALUES (?1, 1, ?2, ?3, 0, ?2, 0, 0, 1000000, 0, ?4)",
                params![CHAT, at, OPUS, cost],
            )
            .unwrap();
    };
    write(&w, T + 10, Some(1.));
    write(&w, T + 20, None);
    let cost = |w: &World| {
        let report = w.report(WEEK, T + 2 * HOUR);
        let used = report.uses[0];
        (used.cost_usd.unwrap(), used.cost_listed, used.cost_partial)
    };
    // Nothing tells how long the cache writes last.
    assert_eq!(cost(&w), (1., false, true));
    // Half of them, an hour.
    w.logged("n1", 1, T + 20, |call| {
        call.model = OPUS.into();
        call.tokens = Tokens {
            cache_write: 100,
            cache_write_1h: 50,
            ..Tokens::default()
        };
    });
    let (sum, listed, partial) = cost(&w);
    assert!((sum - (1. + 2.5 + 4.)).abs() < 1e-6, "{sum}");
    assert_eq!((listed, partial), (true, false));
}

#[test]
fn a_run_at_a_speed_of_unknown_price_has_no_cost() {
    let mut w = World::new();
    w.chat(CHAT, "n1", T, T + HOUR, None);
    w.chasm
        .execute(
            "INSERT INTO chat_usage VALUES (?1, 1, ?2, 'claude-opus-5-6', 0, ?2, 100, 0, 0, 0, NULL)",
            params![CHAT, T + 10],
        )
        .unwrap();
    w.logged("n1", 1, T + 10, |call| {
        call.model = "claude-opus-5-6".into();
        call.tokens.input = 100;
        call.fast = None;
    });
    let used = w.report(WEEK, T + 2 * HOUR).uses[0];
    assert_eq!((used.input, used.cost_usd), (100, None));
}

/// Pi's calls are priced from the list without a log to tell of them, a large
/// one too, and what names no model is of the one the chat used most.
#[test]
fn a_pi_chat_s_unknown_costs_are_those_of_the_list() {
    let mut w = World::new();
    w.chat(CHAT, "n1", T, T + HOUR, None);
    w.chasm
        .execute("UPDATE sessions SET harness = 'pi'", [])
        .unwrap();
    let write = |w: &World, at: i64, model: &str, input: i64| {
        w.chasm
            .execute(
                "INSERT INTO chat_usage VALUES (?1, 1, ?2, ?3, 0, ?2, ?4, 0, 0, 0, NULL)",
                params![CHAT, at, model, input],
            )
            .unwrap();
    };
    let report = |w: &World| {
        let query = UsageQuery {
            profile: None,
            harness: None,
            range: WEEK,
            midnights: Vec::new(),
        };
        let dbs = report::Dbs {
            usage: &w.usage,
            chasm: &w.chasm,
        };
        let prices = prices::Prices::shipped();
        report::report(&dbs, &query, T + HOUR, &HashMap::new(), &prices).unwrap()
    };
    write(&w, T + 1, "google/gemma-4-31b-it", 100);
    write(
        &w,
        T + 2,
        "google/deep-research-max-preview-04-2026",
        300_000,
    );
    let costs: Vec<_> = report(&w).uses.iter().map(|u| u.cost_usd).collect();
    assert_eq!(costs[0], Some(0.));
    assert!(costs[1].is_some_and(|c| c > 0.), "{costs:?}");

    let tx = w.usage.transaction().unwrap();
    let session = store::session(&tx, Harness::Pi, "n1", None, None).unwrap();
    for (key, model, input) in [(1, "", 500), (2, "google/gemma-4-31b-it", 100)] {
        let call = Call {
            key,
            at_ms: T + 3,
            model: model.into(),
            tokens: Tokens {
                input,
                ..Tokens::default()
            },
            fast: Some(false),
            cost_usd: None,
        };
        store::add(&tx, session, &call).unwrap();
    }
    tx.commit().unwrap();
    write(&w, T + 3, "", 500);
    let report = report(&w);
    let of = |input: u64| {
        let used = report.uses.iter().find(|u| u.input == input).unwrap();
        report.models[used.model as usize].as_str()
    };
    assert_eq!(of(600), "google/gemma-4-31b-it");
}

/// What an Antigravity run reports is its own conversation's alone, so its
/// subagents' calls are added to it, and don't say which model it used.
#[test]
fn antigravity_s_subagents_count_for_the_chat_that_started_them() {
    let mut w = World::new();
    w.chat(CHAT, "lead", T, T + HOUR, None);
    w.chasm
        .execute("UPDATE sessions SET harness = 'agy'", [])
        .unwrap();
    w.chasm
        .execute(
            "INSERT INTO chat_usage VALUES (?1, 1, ?2, '', 0, ?2, 100, 0, 0, 0, NULL)",
            params![CHAT, T + 10],
        )
        .unwrap();
    let tx = w.usage.transaction().unwrap();
    for (key, native, model, input) in [
        (1, "lead", "gemini-4-neon-high", 100),
        (2, "child", "gemini-4-carbon-high", 7000),
        (3, "outside", "gemini-4-neon-high", 20),
        (4, "outside-child", "gemini-4-neon-high", 3),
    ] {
        let session = store::session(&tx, Harness::Agy, native, None, None).unwrap();
        let call = Call {
            key,
            at_ms: T + 10,
            model: model.into(),
            tokens: Tokens {
                input,
                ..Tokens::default()
            },
            fast: Some(false),
            cost_usd: None,
        };
        store::add(&tx, session, &call).unwrap();
    }
    tx.commit().unwrap();
    let parents = [("child", "lead"), ("outside-child", "outside")]
        .map(|(child, parent)| (child.to_owned(), parent.to_owned()));
    store::parents(&w.usage, Harness::Agy, &parents.into()).unwrap();
    let query = UsageQuery {
        profile: None,
        harness: None,
        range: WEEK,
        midnights: Vec::new(),
    };
    let dbs = report::Dbs {
        usage: &w.usage,
        chasm: &w.chasm,
    };
    let prices = prices::Prices::shipped();
    let report = report::report(&dbs, &query, T + HOUR, &HashMap::new(), &prices).unwrap();
    assert_eq!(
        used(&report),
        [(CHAT.into(), 7100, 0.), ("outside".into(), 23, 0.)]
    );
    let own = report.uses.iter().find(|u| u.input == 100).unwrap();
    assert_eq!(report.models[own.model as usize], "gemini-4-neon-high");
}

#[test]
fn the_limit_is_split_by_cost_and_by_tokens_where_that_is_not_known() {
    let mut w = World::new();
    for (key, native, model) in [
        (1, "opus", "claude-opus-5-6"),
        (2, "sonnet", "claude-sonnet-5-6"),
        (3, "new", "claude-unheard-of"),
    ] {
        w.logged(native, key, T + key, |call| {
            call.model = model.into();
            call.tokens.input = 1000;
        });
    }
    w.limit(T + 7 * DAY, 9, T + HOUR);
    let report = w.report(UsageRange::LimitWeek {}, T + DAY);
    let part = |name: &str| used(&report).iter().find(|u| u.0 == name).unwrap().2;
    // At $4 and $2 for a million, and at what those two come to together.
    assert!((part("opus") - 4.).abs() < 1e-6);
    assert!((part("sonnet") - 2.).abs() < 1e-6);
    assert!((part("new") - 3.).abs() < 1e-6);
}

#[test]
fn the_week_before_ends_where_this_one_starts() {
    let mut w = World::new();
    w.call("a", 1, T - DAY, 1);
    w.call("a", 2, T + DAY, 2);
    w.limit(T, 80, T - HOUR);
    let before = w.report(UsageRange::LastLimitWeek {}, T + 2 * DAY);
    assert_eq!((before.from_ms, before.to_ms), (T - 7 * DAY, T));
    assert_eq!(used(&before), [("a".into(), 1, 80.)]);
    // It reset, and nothing was reported since.
    let now = w.report(UsageRange::LimitWeek {}, T + 2 * DAY);
    assert_eq!((now.from_ms, now.limit.is_none()), (T, true));
    assert_eq!(used(&now), [("a".into(), 2, 0.)]);
}

fn reader(w: &World) -> reader::Reader {
    reader::Reader {
        shared: Weak::new(),
        flags: Arc::default(),
        inbox: channel().1,
        db: store::open(&w.dir.path().join(store::FILE)).unwrap(),
    }
}

fn reply(id: &str, output: u64) -> String {
    format!(
        "{{\"type\":\"assistant\",\"timestamp\":\"2026-12-10T09:00:00Z\",\"message\":\
         {{\"id\":\"{id}\",\"model\":\"m\",\"usage\":{{\"input_tokens\":1,\
         \"output_tokens\":{output}}}}}}}\n"
    )
}

/// A log is read on from where it was left, also by the next chasmd; one
/// read again whole adds nothing, and one cut short or gone takes nothing.
#[test]
fn a_log_is_read_once_however_it_changes() {
    let w = World::new();
    let path: PathBuf = w.dir.path().join("s1.jsonl");
    let source = Source {
        harness: Harness::Claude,
        path: path.clone(),
        compressed: false,
        native_id: Some("s1".into()),
    };
    let look = || {
        let mut reader = reader(&w);
        let read = store::files(&reader.db).unwrap();
        let stat = Stat::of(&path).unwrap();
        let done = reader.log(&source, &stat, &read, 0);
        assert!(matches!(done, Ok(Ok(()))));
        let count = "SELECT count(*), sum(output) FROM calls";
        w.usage
            .query_row(count, [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
    };
    std::fs::write(&path, reply("a", 1) + &reply("a", 5)).unwrap();
    assert_eq!(look(), (1, 5));
    let mut file = std::fs::File::options().append(true).open(&path).unwrap();
    // The end of a reply, then one still being written.
    file.write_all((reply("a", 6) + &reply("b", 2)[..40]).as_bytes())
        .unwrap();
    assert_eq!(look(), (1, 6));
    file.write_all(&reply("b", 2).as_bytes()[40..]).unwrap();
    assert_eq!(look(), (2, 8));
    std::fs::write(&path, reply("b", 2)).unwrap();
    assert_eq!(look(), (2, 8));
}

#[test]
fn a_newer_store_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(store::FILE);
    let db = store::open(&path).unwrap();
    db.pragma_update(None, "user_version", 999).unwrap();
    assert!(store::open(&path).is_err());
}
