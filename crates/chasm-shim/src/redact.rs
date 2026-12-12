//! Cuts stdout lines down before they are spooled (see
//! [`Intent::redact`](chasm_run::session_dir::Intent::redact)).

use chasm_run::lines::{LineSplitter, Record};
use chasm_run::session_dir::Redaction;
use serde_json::{Map, Value};

type PrivateReply = (Option<String>, chasm_shim_protocol::PrivateLine);

/// Takes stdout in pieces and gives back its complete lines, each cut down
/// by the rule it matches. Bytes of a line that isn't complete wait for its
/// end, so nothing of a line is spooled before it can be judged. A line
/// that can't be judged, as it isn't a JSON object or is over
/// [`MAX_LINE`](chasm_run::lines::MAX_LINE), is spooled as a [`withheld`]
/// note instead. A blank one holds nothing and passes.
pub(crate) struct Redactor {
    pub(crate) private: Vec<PrivateReply>,
    rules: Vec<Redaction>,
    splitter: LineSplitter,
}

impl Redactor {
    pub(crate) fn new(rules: &[Redaction]) -> Self {
        Self::with_splitter(rules, LineSplitter::default())
    }

    fn with_splitter(rules: &[Redaction], splitter: LineSplitter) -> Self {
        Self {
            private: Vec::new(),
            rules: rules.to_vec(),
            splitter,
        }
    }

    /// Whether any line is held back to be judged.
    pub(crate) fn active(&self) -> bool {
        !self.rules.is_empty()
    }

    /// The complete lines that `bytes` finishes, as they are to be spooled.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let rules = &self.rules;
        self.splitter.push(bytes, |_, record| {
            out.extend(judge(rules, record, &mut self.private))
        });
        out
    }

    /// What is left at the end of the output: a last line with no newline.
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let out = match self.splitter.tail() {
            Some((_, record)) => judge(&self.rules, record, &mut self.private),
            None => Vec::new(),
        };
        self.splitter = LineSplitter::at(self.splitter.next());
        out
    }
}

/// `record` as it is to be spooled.
fn judge(rules: &[Redaction], record: Record<'_>, private: &mut Vec<PrivateReply>) -> Vec<u8> {
    let line = match record {
        Record::Line(line) => line,
        Record::Oversized { len, terminated } => {
            // No request ID is available to correlate this line.
            return withheld(len, "too long", terminated);
        }
    };
    let body = line.strip_suffix(b"\n").unwrap_or(line);
    let newline = line.ends_with(b"\n");
    if body.trim_ascii().is_empty() {
        return line.to_vec();
    }
    let msg = match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(msg)) => Value::Object(msg),
        Ok(_) => return withheld(line.len() as u64, "not an object", newline),
        Err(e) => {
            let kind = match e.classify() {
                serde_json::error::Category::Eof => "truncated",
                serde_json::error::Category::Syntax => "syntax",
                serde_json::error::Category::Data | serde_json::error::Category::Io => "data",
            };
            return withheld(line.len() as u64, kind, newline);
        }
    };
    // Never let a delayed control reply fall through to the spool, even
    // after timeout or controller replacement. Notifications may carry
    // sensitive error details as well.
    let id = if msg["type"] == "control_response" {
        msg["response"]["request_id"].as_str()
    } else {
        msg["id"].as_str()
    };
    if id.is_some_and(|s| s.starts_with(chasm_shim_protocol::PRIVATE_PREFIX))
        || matches!(
            msg["method"].as_str(),
            Some("mcpServer/startupStatus/updated" | "mcpServer/oauthLogin/completed")
        )
    {
        private.push((
            id.map(str::to_owned),
            chasm_shim_protocol::PrivateLine(body.to_vec()),
        ));
        return Vec::new();
    }
    let Some(rule) = rules.iter().find(|r| msg.pointer(&r.when).is_some()) else {
        return line.to_vec();
    };
    let mut kept = Map::new();
    for key in ["jsonrpc", "id"] {
        if let Some(v) = msg.get(key) {
            kept.insert(key.to_owned(), v.clone());
        }
    }
    let mut kept = Value::Object(kept);
    for pointer in &rule.keep {
        keep(&mut kept, &msg, pointer);
    }
    let mut out = serde_json::to_vec(&kept).expect("a JSON value encodes");
    if newline {
        out.push(b'\n');
    }
    out
}

/// What is spooled for a line that couldn't be judged: its length and why,
/// none of its bytes.
fn withheld(len: u64, error: &str, newline: bool) -> Vec<u8> {
    let note = serde_json::json!({"chasm_withheld": {"bytes": len, "error": error}});
    let mut out = serde_json::to_vec(&note).expect("a JSON value encodes");
    if newline {
        out.push(b'\n');
    }
    out
}

/// Copies the value at `pointer` from `from` to `to`, making the objects on
/// the way even where there is no value.
fn keep(to: &mut Value, from: &Value, pointer: &str) {
    let mut at = to;
    let mut src = Some(from);
    let keys: Vec<String> = pointer
        .split('/')
        .skip(1)
        .map(|k| k.replace("~1", "/").replace("~0", "~"))
        .collect();
    for (n, key) in keys.iter().enumerate() {
        src = src.and_then(|v| v.get(key.as_str()));
        let last = n + 1 == keys.len();
        let slot = at
            .as_object_mut()
            .expect("kept values nest in objects")
            .entry(key.clone())
            .or_insert(Value::Null);
        if last {
            if let Some(v) = src {
                *slot = v.clone();
            } else {
                // No value: the key stays out.
                at.as_object_mut().unwrap().remove(key);
            }
            return;
        }
        if !slot.is_object() {
            *slot = Value::Object(Map::new());
        }
        at = at.get_mut(key.as_str()).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Vec<Redaction> {
        vec![Redaction {
            when: "/result/config".into(),
            keep: vec!["/result/config/developer_instructions".into()],
        }]
    }

    const SECRET: &str = "sk-live-SECRET";

    fn config(instructions: Option<&str>) -> String {
        let mut config = serde_json::json!({
            "mcp_servers": {"x": {"env": {"TOKEN": SECRET}, "http_headers": {"Authorization": SECRET}}},
        });
        if let Some(i) = instructions {
            config["developer_instructions"] = i.into();
        }
        format!(
            "{}\n",
            serde_json::json!({"id": "c", "result": {"config": config, "origins": {"/home/u": 1}}})
        )
    }

    #[test]
    fn uninspectable_private_output_is_withheld() {
        let mut r = Redactor::with_splitter(&[], LineSplitter::with_max(0, 32));
        let out = r.feed(b"{\"id\":\"chasm-private-1\",\"result\":\"secret\"}\n");
        assert!(!String::from_utf8_lossy(&out).contains("secret"));
        assert!(r.private.is_empty());
    }

    #[test]
    fn private_lines_and_late_errors_never_reach_the_spool() {
        let mut r = Redactor::new(&[]);
        let input = concat!(
            r#"{"type":"control_response","response":{"request_id":"chasm-private-a","error":"secret"}}"#,
            "\n",
            r#"{"id":"chasm-private-b","result":{"authorizationUrl":"secret"}}"#,
            "\n",
            r#"{"method":"mcpServer/oauthLogin/completed","params":{"error":"secret"}}"#,
            "\n",
            r#"{"id":"normal","result":{"text":"chasm-private-b"}}"#,
            "\n"
        );
        let out: Vec<_> = input.as_bytes().chunks(3).flat_map(|b| r.feed(b)).collect();
        assert_eq!(r.private.len(), 3);
        assert!(!format!("{:?}", r.private).contains("secret"));
        assert_eq!(
            String::from_utf8(out).unwrap().trim(),
            input.lines().last().unwrap()
        );
    }

    #[test]
    fn a_configuration_keeps_only_the_instructions() {
        let mut r = Redactor::new(&rules());
        let out = String::from_utf8(r.feed(config(Some("Be brief.")).as_bytes())).unwrap();
        assert!(!out.contains(SECRET) && !out.contains("origins"), "{out}");
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap(),
            serde_json::json!({"id": "c", "result": {"config": {"developer_instructions": "Be brief."}}})
        );
    }

    #[test]
    fn a_configuration_without_instructions_keeps_its_place() {
        let mut r = Redactor::new(&rules());
        let out = String::from_utf8(r.feed(config(None).as_bytes())).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap(),
            serde_json::json!({"id": "c", "result": {"config": {}}})
        );
    }

    #[test]
    fn a_line_in_pieces_is_judged_whole_and_other_lines_pass_as_they_are() {
        let mut r = Redactor::new(&rules());
        let line = config(Some("x"));
        let (a, b) = line.as_bytes().split_at(30);
        assert!(r.feed(a).is_empty());
        let other = "{\"method\":\"turn/started\"}\n\n \n";
        let out = String::from_utf8([r.feed(b), r.feed(other.as_bytes())].concat()).unwrap();
        assert!(!out.contains(SECRET));
        assert!(out.ends_with(other), "{out}");
        assert!(r.finish().is_empty());
        // A last line with no newline is judged too.
        let mut r = Redactor::new(&rules());
        assert!(r.feed(line.trim_end().as_bytes()).is_empty());
        assert!(!String::from_utf8(r.finish()).unwrap().contains(SECRET));
    }

    fn withheld_note(out: &[u8]) -> Value {
        serde_json::from_slice::<Value>(out).unwrap()["chasm_withheld"].clone()
    }

    #[test]
    fn a_line_that_is_not_a_json_object_is_withheld() {
        let mut r = Redactor::new(&rules());
        let line = format!("not json {SECRET}\n");
        let out = r.feed(line.as_bytes());
        assert!(out.ends_with(b"\n"));
        assert_eq!(
            withheld_note(&out),
            serde_json::json!({"bytes": line.len(), "error": "syntax"})
        );
        let batch = format!("[{}]\n", config(None).trim_end());
        assert_eq!(
            withheld_note(&r.feed(batch.as_bytes())),
            serde_json::json!({"bytes": batch.len(), "error": "not an object"})
        );
    }

    #[test]
    fn a_line_over_the_limit_at_the_end_is_withheld() {
        let mut r = Redactor::with_splitter(&rules(), LineSplitter::with_max(0, 8));
        assert!(r.feed(SECRET.as_bytes()).is_empty());
        let out = r.finish();
        assert!(!out.ends_with(b"\n"));
        assert_eq!(
            withheld_note(&out),
            serde_json::json!({"bytes": SECRET.len(), "error": "too long"})
        );
    }

    #[test]
    fn a_configuration_cut_off_at_the_end_is_withheld() {
        let mut r = Redactor::new(&rules());
        let line = config(Some("x"));
        let cut = &line.as_bytes()[..line.find(SECRET).unwrap() + 4];
        assert!(r.feed(cut).is_empty());
        let out = r.finish();
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(
            !text.contains(&SECRET[..4]) && !text.contains("mcp_servers"),
            "{text}"
        );
        assert!(!out.ends_with(b"\n"));
        assert_eq!(
            withheld_note(&out),
            serde_json::json!({"bytes": cut.len(), "error": "truncated"})
        );
        // An empty end stays empty.
        assert!(r.finish().is_empty());
    }

    #[test]
    fn a_line_over_the_limit_is_withheld_and_the_next_judged() {
        let line = config(Some("x"));
        let next = "{\"method\":\"turn/started\"}\n";
        let input = format!("{line}{next}");
        let max = line.len() - 1;
        for chunk in 1..input.len() {
            let mut r = Redactor::with_splitter(&rules(), LineSplitter::with_max(0, max));
            let mut out = Vec::new();
            for part in input.as_bytes().chunks(chunk) {
                out.extend(r.feed(part));
            }
            out.extend(r.finish());
            let text = String::from_utf8(out).unwrap();
            assert!(!text.contains(SECRET), "{text}");
            let (note, rest) = text.split_once('\n').unwrap();
            assert_eq!(
                withheld_note(note.as_bytes()),
                serde_json::json!({"bytes": line.len(), "error": "too long"})
            );
            assert_eq!(rest, next, "chunk {chunk}");
        }
    }
}
