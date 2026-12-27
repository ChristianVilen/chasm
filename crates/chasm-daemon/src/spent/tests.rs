use std::path::Path;

use chasm_core::channel::{Channel, ChannelPaths};
use chasm_run::session_dir::{IdxRecord, OUT, OUT_IDX};

use super::*;

const SESSION: &str = "01K0A7Z8B4C5D6E7F8G9HJKMNP";

/// A session of `harness` whose runs' stdout tests write.
struct Chat {
    source: RunSource,
    db: Connection,
    _home: tempfile::TempDir,
}

impl Chat {
    fn new(harness: Harness, resume_from: Option<&str>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = ChannelPaths::new(Channel::parse("test-spent").unwrap(), home.path(), 501);
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        let db = crate::db::open(&paths.data_dir.join(crate::db::DB_FILE)).unwrap();
        db.execute(
            "INSERT INTO sessions (session_id, profile_id, cwd, created_at, harness, resume_from) \
             VALUES (?1, 'p', '/', 0, ?2, ?3)",
            params![SESSION, harness.as_str(), resume_from],
        )
        .unwrap();
        Self {
            source: RunSource::new(paths),
            db,
            _home: home,
        }
    }

    /// Writes run `run`'s stdout, each line read at its number of seconds.
    fn run(&self, run: u32, out: &str) {
        let dir = self.source.dir(SESSION, RunSeq(run));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut idx, mut end) = (Vec::new(), 0);
        for (n, line) in out.split_inclusive('\n').enumerate() {
            end += line.len() as u64;
            let at = n as u64 + 1;
            idx.extend(
                chasm_shim_protocol::encode_msg(&IdxRecord {
                    out_offset: end,
                    wall_ms: at * 1000,
                    mono_ns: at,
                    obs_seq: at,
                })
                .unwrap(),
            );
        }
        std::fs::write(dir.join(OUT_IDX), idx).unwrap();
        std::fs::write(dir.join(OUT), out).unwrap();
    }

    fn counted(&self) -> Option<ChatUsage> {
        count(&self.db, &self.source, SESSION).unwrap();
        total(&self.db, SESSION).unwrap()
    }

    fn rows(&self) -> i64 {
        (self.db)
            .query_row("SELECT count(*) FROM chat_usage", [], |r| r.get(0))
            .unwrap()
    }
}

fn read(path: &str) -> String {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    std::fs::read_to_string(crates.join(path)).unwrap()
}

fn claude(name: &str) -> String {
    read(&format!("chasm-claude/fixtures/claude/2.1.325/{name}"))
}

/// The stdout of a recording that wraps each message with its direction.
fn wrapped(path: &str) -> String {
    (read(path).lines())
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|l| l["dir"] == "out")
        .map(|l| format!("{}\n", l["msg"]))
        .collect()
}

#[track_caller]
fn assert_used(got: Option<ChatUsage>, [input, cached, output]: [u64; 3], cost: Option<f64>) {
    let got = got.expect("usage");
    assert_eq!((got.input, got.cached, got.output), (input, cached, output));
    match (got.cost_usd, cost) {
        (Some(got), Some(want)) => assert!((got - want).abs() < 1e-9, "{got} for {want}"),
        (got, want) => assert_eq!(got, want),
    }
}

#[test]
fn claude_counts_every_turn_with_its_subagents() {
    let chat = Chat::new(Harness::Claude, None);
    chat.run(1, &claude("stdio/agent-parallel.stdout.jsonl"));
    let used = [20 + 102_303 + 23_078, 102_303, 1048];
    assert_used(chat.counted(), used, Some(0.005197355));
    assert_eq!(chat.rows(), 3);
    // Compactions too, which no turn's own usage has.
    let chat = Chat::new(Harness::Claude, None);
    chat.run(1, &claude("stdio/compact.stdout.jsonl"));
    let used = [2039 + 56_342 + 26_866, 56_342, 1457];
    assert_used(chat.counted(), used, Some(0.00685237));
}

#[test]
fn a_claude_run_that_goes_on_from_the_last_total_adds_only_its_own() {
    let chat = Chat::new(Harness::Claude, None);
    chat.run(1, &claude("resume/exp1-resume.stdout.jsonl"));
    assert_used(chat.counted(), [35_958, 35_430, 331], Some(0.000625));
    // Its result says 6 in, 381 out: both runs'.
    chat.run(2, &claude("resume/exp3-fork.stdout.jsonl"));
    assert_used(chat.counted(), [53_736, 53_044, 381], Some(0.00085874));
}

#[test]
fn a_claude_run_that_starts_from_nothing_adds_all_of_it() {
    let chat = Chat::new(Harness::Claude, None);
    chat.run(1, &claude("resume/exp2-create.stdout.jsonl"));
    // The first has fewer of some tokens than the run before, the second
    // more of each than the one before it.
    chat.run(2, &claude("resume/exp2a-resume.stdout.jsonl"));
    chat.run(3, &claude("stdio/background.stdout.jsonl"));
    let input = [2 + 12_934 + 4677, 2 + 13_415 + 4249, 12 + 83_253 + 21_463];
    let cached = 12_934 + 13_415 + 83_253;
    let cost = 0.00106694 + 0.00099715 + 0.00525183;
    let used = [input.iter().sum(), cached, 4 + 26 + 251];
    assert_used(chat.counted(), used, Some(cost));
}

#[test]
fn a_fork_leaves_out_what_its_source_used() {
    let chat = Chat::new(Harness::Claude, Some("source"));
    chat.run(1, &claude("resume/exp3-fork.stdout.jsonl"));
    let usage = chat.counted();
    assert_used(usage.clone(), [17_778, 17_614, 50], None);
    assert!(usage.unwrap().continued);
    // The next turn's cost is known, the first's still isn't.
    let turn = r#"{"type":"result","usage":{"input_tokens":1,"output_tokens":9},"total_cost_usd":1.00085874,"modelUsage":{"claude-haiku-5-5":{"inputTokens":7,"outputTokens":390,"cacheReadInputTokens":53044,"cacheCreationInputTokens":686,"costUSD":1.00085874}}}"#;
    chat.run(2, &format!("{turn}\n"));
    let usage = chat.counted();
    assert_used(usage.clone(), [17_779, 17_614, 59], Some(1.));
    assert!(usage.unwrap().cost_partial);
}

#[test]
fn codex_counts_each_call_once_over_a_resume() {
    let chat = Chat::new(Harness::Codex, None);
    chat.run(1, &wrapped("chasm-codex/fixtures/session.ndjson"));
    assert_used(chat.counted(), [91_038, 36_608, 142], None);
    chat.run(2, &wrapped("chasm-codex/fixtures/resume.ndjson"));
    assert_used(chat.counted(), [143_571, 81_280, 147], None);
    let unnamed: i64 = (chat.db)
        .query_row(
            "SELECT count(*) FROM chat_usage WHERE model = ''",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unnamed, 0);
}

#[test]
fn a_codex_fork_leaves_out_its_source_s_total() {
    let chat = Chat::new(Harness::Codex, Some("source"));
    chat.run(1, &wrapped("chasm-codex/fixtures/resume.ndjson"));
    assert_used(chat.counted(), [52_533, 44_672, 5], None);
}

#[test]
fn pi_adds_up_its_calls_and_their_cost() {
    let chat = Chat::new(Harness::Pi, None);
    chat.run(1, &wrapped("chasm-pi/fixtures/tool-run.ndjson"));
    let first = chat.counted().unwrap();
    assert!(first.input > 14_615 && first.output >= 24, "{first:?}");
    assert!(first.cost_usd.unwrap() > 0.11788 && !first.cost_partial);
}

#[test]
fn pi_counts_compactions_tools_and_usage_entries_and_no_unknown_price() {
    let chat = Chat::new(Harness::Pi, None);
    let usage = |input: u64, cost: f64| {
        format!(r#""usage":{{"input":{input},"output":1,"cost":{{"total":{cost}}}}}"#)
    };
    let known = [
        format!(
            r#"{{"type":"compaction_end","reason":"manual","result":{{"summary":"s",{}}}}}"#,
            usage(10, 0.25)
        ),
        r#"{"type":"compaction_end","reason":"manual","aborted":true}"#.to_owned(),
        format!(
            r#"{{"type":"message_end","message":{{"role":"toolResult",{}}}}}"#,
            usage(100, 0.25)
        ),
        r#"{"type":"message_end","message":{"role":"toolResult","content":[]}}"#.to_owned(),
        format!(
            r#"{{"type":"entry_appended","entry":{{"type":"usage","provider":"p","model":"m",{}}}}}"#,
            usage(1000, 0.5)
        ),
        format!(
            r#"{{"type":"entry_appended","entry":{{"type":"custom","data":{{}},{}}}}}"#,
            usage(7, 7.)
        ),
    ]
    .map(|line| line + "\n")
    .concat();
    // Each is counted as soon as it is there.
    assert!(
        known
            .lines()
            .filter(|l| l.contains("usage"))
            .all(|l| may_report(l.as_bytes()))
    );
    chat.run(1, &known);
    assert_used(chat.counted(), [1110, 0, 3], Some(1.));
    assert!(!chat.counted().unwrap().cost_partial);
    let unknown = format!(
        r#"{{"type":"message_end","message":{{"role":"assistant","provider":"p","model":"m",{}}}}}"#,
        usage(5, 0.)
    );
    chat.run(2, &(unknown + "\n"));
    assert_used(chat.counted(), [1115, 0, 4], Some(1.));
    assert!(chat.counted().unwrap().cost_partial);
}

/// The migration that has Pi's chats counted again leaves the others.
#[test]
fn an_upgrade_counts_pi_s_chats_again() {
    for (harness, left) in [(Harness::Pi, 0), (Harness::Codex, 1)] {
        let chat = Chat::new(harness, None);
        let path = (chat.source.dir(SESSION, RunSeq(1)).ancestors())
            .find_map(|dir| Some(dir.join(crate::db::DB_FILE)).filter(|p| p.exists()))
            .unwrap();
        chat.db
            .execute_batch(&format!(
                "INSERT INTO chat_usage VALUES ('{SESSION}', 1, 0, '', 0, 0, 1, 1, 1, 1, 0);
                 INSERT INTO chat_usage_read VALUES ('{SESSION}', 1, 9, '{{}}');
                 DROP TABLE deleted_sessions;
                 ALTER TABLE run_jsonl DROP COLUMN clone_tried;
                 ALTER TABLE runs DROP COLUMN packed;
                 PRAGMA user_version = 49;",
            ))
            .unwrap();
        let db = crate::db::open(&path).unwrap();
        let rows: i64 = db
            .query_row(
                "SELECT (SELECT count(*) FROM chat_usage) + (SELECT count(*) FROM chat_usage_read)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 2 * left);
    }
}

#[test]
fn acp_agents_add_up_their_prompts() {
    let chat = Chat::new(Harness::OpenCode, None);
    let answer = |usage: &str| {
        format!(r#"{{"id":1,"result":{{"stopReason":"end_turn","usage":{usage}}}}}"#) + "\n"
    };
    let beside = r#"{"inputTokens":10,"outputTokens":3,"cachedReadTokens":5,"thoughtTokens":2,"totalTokens":20}"#;
    let within = r#"{"inputTokens":10,"outputTokens":3,"thoughtTokens":2,"totalTokens":13}"#;
    chat.run(1, &(answer(beside) + &answer(within)));
    assert_used(chat.counted(), [25, 5, 8], None);
}

#[test]
fn an_agent_that_reports_nothing_used_nothing_known() {
    let chat = Chat::new(Harness::Agy, None);
    chat.run(1, "{\"id\":1,\"result\":{\"stopReason\":\"end_turn\"}}\n");
    assert_eq!(chat.counted(), None);
}

#[test]
fn counting_again_or_from_any_point_gives_the_same() {
    let out = claude("stdio/agent-background.stdout.jsonl");
    let whole = Chat::new(Harness::Claude, None);
    whole.run(1, &out);
    let want = whole.counted();
    assert_eq!(whole.counted(), want);
    assert_eq!(whole.rows(), 3);
    let grown = Chat::new(Harness::Claude, None);
    // Also in the middle of a line.
    for part in 1..=7 {
        grown.run(1, &out[..out.floor_char_boundary(out.len() * part / 7)]);
        grown.counted();
    }
    assert_eq!(grown.counted(), want);
    let times: i64 = (grown.db)
        .query_row("SELECT count(DISTINCT at_ms) FROM chat_usage", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(times, 3);
}

/// A model call of Claude's as its messages tell of it, the first with only
/// some of its output.
fn call(id: &str, of: Option<&str>, [input, cached, output]: [u64; 3]) -> String {
    let line = |output: u64| {
        let message = serde_json::json!({
            "type": "assistant",
            "parent_tool_use_id": of,
            "message": {"id": id, "model": "m", "usage": {
                "input_tokens": input,
                "cache_read_input_tokens": cached,
                "output_tokens": output,
            }},
        });
        format!("{message}\n")
    };
    line(1) + &line(output) + &line(output)
}

/// The result of a turn that used `turn`, with the total so far.
fn result(turn: [u64; 3], total: [u64; 3], cost: f64) -> String {
    let result = serde_json::json!({
        "type": "result",
        "usage": {"input_tokens": turn[0], "cache_read_input_tokens": turn[1],
            "output_tokens": turn[2]},
        "total_cost_usd": cost,
        "modelUsage": {"m": {"inputTokens": total[0], "cacheReadInputTokens": total[1],
            "outputTokens": total[2], "costUSD": cost}},
    });
    format!("{result}\n")
}

#[test]
fn a_stopped_claude_turn_counts_its_calls_until_a_total_has_them() {
    let chat = Chat::new(Harness::Claude, None);
    let stopped = call("1", None, [2, 100, 30]) + &call("2", None, [2, 200, 40]);
    chat.run(1, &stopped);
    assert_used(chat.counted(), [304, 300, 70], None);
    assert_eq!(chat.rows(), 1);
    // The resumed process's total has them, with their cost.
    chat.run(
        2,
        &(call("3", None, [2, 300, 5]) + &result([2, 300, 5], [6, 600, 75], 3.)),
    );
    let usage = chat.counted();
    assert_used(usage.clone(), [606, 600, 75], Some(3.));
    assert!(!usage.unwrap().cost_partial);
    // Stopped again, the known cost is only part of it.
    chat.run(3, &call("4", None, [2, 400, 6]));
    let usage = chat.counted();
    assert_used(usage.clone(), [1008, 1000, 81], Some(3.));
    assert!(usage.unwrap().cost_partial);
    // A total that starts from nothing has only its own.
    chat.run(
        4,
        &(call("5", None, [2, 50, 7]) + &result([2, 50, 7], [2, 50, 7], 1.)),
    );
    let usage = chat.counted();
    assert_used(usage.clone(), [1060, 1050, 88], Some(4.));
    assert!(usage.unwrap().cost_partial);
}

#[test]
fn a_subagent_s_call_under_way_at_a_result_is_in_the_next_total() {
    let chat = Chat::new(Harness::Claude, None);
    let first = call("1", None, [2, 100, 30])
        + &call("2", Some("toolu_1"), [2, 40, 1])
        + &result([2, 100, 30], [2, 100, 30], 1.);
    chat.run(1, &first);
    let usage = chat.counted();
    assert_used(usage.clone(), [144, 140, 31], Some(1.));
    assert!(usage.unwrap().cost_partial);
    let second = call("3", None, [2, 200, 5]) + &result([2, 200, 5], [6, 340, 50], 2.);
    chat.run(1, &(first + &second));
    let usage = chat.counted();
    assert_used(usage.clone(), [346, 340, 50], Some(2.));
    assert!(!usage.unwrap().cost_partial);
}

#[test]
fn a_call_an_interrupt_cut_off_counts_without_a_cost() {
    let chat = Chat::new(Harness::Claude, None);
    chat.run(1, &claude("stdio/interrupt.stdout.jsonl"));
    let usage = chat.counted();
    let used = [
        6 + 40_929 + 21_013 + 2 + 21_013 + 47,
        40_929 + 21_013,
        488 + 7,
    ];
    assert_used(usage.clone(), used, Some(0.00485649));
    assert!(usage.unwrap().cost_partial);
}

#[test]
fn a_claude_run_that_goes_on_from_an_older_total_adds_only_its_turn() {
    let chat = Chat::new(Harness::Claude, None);
    let turn = |id: &str, total: [u64; 3], cost: f64| {
        call(id, None, [2, 1000, 10]) + &result([2, 1000, 10], total, cost)
    };
    chat.run(
        1,
        &(turn("1", [2, 1000, 10], 1.)
            + &turn("2", [4, 2000, 20], 2.)
            + &turn("3", [6, 3000, 30], 3.)),
    );
    chat.counted();
    // Its process crashed, and its last turns weren't saved.
    chat.run(2, &turn("4", [6, 3100, 30], 3.1));
    let usage = chat.counted();
    assert_used(usage.clone(), [4008, 4000, 40], Some(3.));
    assert!(usage.unwrap().cost_partial);
}

#[test]
fn claude_s_calls_are_covered_by_a_total_that_names_their_model_otherwise() {
    let chat = Chat::new(Harness::Claude, None);
    let out = call("1", None, [2, 100, 30]).replace(r#""model":"m""#, r#""model":"vendor.m""#);
    chat.run(1, &(out + &result([2, 100, 30], [2, 100, 30], 1.)));
    let usage = chat.counted();
    assert_used(usage.clone(), [102, 100, 30], Some(1.));
    assert!(!usage.unwrap().cost_partial);
}

#[test]
fn counting_after_every_line_gives_the_same() {
    for name in ["interrupt", "agent-parallel", "agent-stop", "compact"] {
        let out = claude(&format!("stdio/{name}.stdout.jsonl"));
        let whole = Chat::new(Harness::Claude, None);
        whole.run(1, &out);
        let grown = Chat::new(Harness::Claude, None);
        let mut end = 0;
        for line in out.split_inclusive('\n') {
            end += line.len();
            grown.run(1, &out[..end]);
            grown.counted();
        }
        assert_eq!(grown.counted(), whole.counted(), "{name}");
    }
}

#[test]
fn antigravity_counts_a_prompt_that_was_never_answered() {
    let chat = Chat::new(Harness::Agy, None);
    let so_far = |input: u64, output: u64| {
        format!(
            r#"{{"method":"session/update","params":{{"update":{{"sessionUpdate":"usage_update","_meta":{{"antigravity":{{"turnUsage":{{"inputTokens":{input},"outputTokens":{output},"thoughtTokens":1,"totalTokens":{}}}}}}}}}}}}}"#,
            input + output + 1
        ) + "\n"
    };
    let answer = r#"{"id":1,"result":{"stopReason":"end_turn","usage":{"inputTokens":30,"outputTokens":3,"thoughtTokens":1,"totalTokens":34}}}"#;
    chat.run(
        1,
        &(so_far(10, 1) + &so_far(30, 3) + answer + "\n" + &so_far(5, 1)),
    );
    assert_used(chat.counted(), [35, 0, 6], None);
    // The next run's prompt starts from nothing.
    chat.run(2, &so_far(7, 1));
    assert_used(chat.counted(), [42, 0, 8], None);
}

fn archive(chat: &Chat) {
    let archived = "INSERT INTO dispositions (session_id, generation, kind, since_ms, action_id) \
                    VALUES (?1, 1, 'archived', 0, 'a')";
    chat.db.execute(archived, [SESSION]).unwrap();
}

/// One connection reads a turn under way, and is slower to add it than
/// another that read all of it.
#[test]
fn a_chat_deleted_while_it_is_counted_is_counted_once() {
    let chat = Chat::new(Harness::Claude, None);
    let turn = call("1", None, [2, 300, 5]);
    chat.run(1, &turn);
    let stale = super::read(&chat.db, &chat.source, SESSION)
        .unwrap()
        .unwrap();
    chat.run(1, &(turn + &result([2, 300, 5], [2, 300, 5], 3.)));
    let used = [302, 300, 5];
    assert_used(chat.counted(), used, Some(3.));
    archive(&chat);
    assert!(crate::history_delete::purge(&chat.db, &chat.source, SESSION).unwrap());
    keep(&chat.db, SESSION, &stale).unwrap();
    // Its directory is still there.
    count(&chat.db, &chat.source, SESSION).unwrap();
    assert_used(total(&chat.db, SESSION).unwrap(), used, Some(3.));
    assert_eq!(chat.rows(), 1);
    let read = "SELECT count(*) FROM chat_usage_read";
    let read: i64 = chat.db.query_row(read, [], |r| r.get(0)).unwrap();
    assert_eq!(read, 0);
}

/// What a run wrote after its chat was counted to be deleted counts too.
#[test]
fn a_chat_is_counted_to_its_end_as_it_is_deleted() {
    let chat = Chat::new(Harness::Claude, None);
    let turn = call("1", None, [2, 300, 5]);
    chat.run(1, &turn);
    chat.counted();
    chat.run(1, &(turn + &result([2, 300, 5], [2, 300, 5], 3.)));
    archive(&chat);
    let tx = chat.db.unchecked_transaction().unwrap();
    crate::history_delete::purge(&tx, &chat.source, SESSION).unwrap();
    tx.commit().unwrap();
    assert_used(total(&chat.db, SESSION).unwrap(), [302, 300, 5], Some(3.));
    assert_eq!(chat.rows(), 1);
}
