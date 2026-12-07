//! Cuts stdout lines down before they are spooled (see
//! [`Intent::redact`](chasm_run::session_dir::Intent::redact)).

use chasm_run::session_dir::Redaction;
use serde_json::{Map, Value};

/// Takes stdout in pieces and gives back its complete lines, each cut down
/// by the rule it matches. Bytes of a line that isn't complete wait for its
/// end, so nothing of a line is spooled before it can be judged.
pub(crate) struct Redactor {
    rules: Vec<Redaction>,
    pending: Vec<u8>,
}

impl Redactor {
    pub(crate) fn new(rules: &[Redaction]) -> Self {
        Self {
            rules: rules.to_vec(),
            pending: Vec::new(),
        }
    }

    /// Whether any line is held back to be judged.
    pub(crate) fn active(&self) -> bool {
        !self.rules.is_empty()
    }

    /// The complete lines that `bytes` finishes, as they are to be spooled.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.pending.extend_from_slice(bytes);
        let Some(end) = self.pending.iter().rposition(|&b| b == b'\n') else {
            return Vec::new();
        };
        let rest = self.pending.split_off(end + 1);
        let lines = std::mem::replace(&mut self.pending, rest);
        let mut out = Vec::with_capacity(lines.len());
        for line in lines.split_inclusive(|&b| b == b'\n') {
            out.extend(self.line(line));
        }
        out
    }

    /// What is left at the end of the output: a last line with no newline.
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        let line = std::mem::take(&mut self.pending);
        self.line(&line)
    }

    fn line(&self, line: &[u8]) -> Vec<u8> {
        let body = line.strip_suffix(b"\n").unwrap_or(line);
        let Ok(Value::Object(msg)) = serde_json::from_slice::<Value>(body) else {
            return line.to_vec();
        };
        let msg = Value::Object(msg);
        let Some(rule) = self.rules.iter().find(|r| msg.pointer(&r.when).is_some()) else {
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
        if line.ends_with(b"\n") {
            out.push(b'\n');
        }
        out
    }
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
        let other = "{\"method\":\"turn/started\"}\nnot json\n";
        let out = String::from_utf8([r.feed(b), r.feed(other.as_bytes())].concat()).unwrap();
        assert!(!out.contains(SECRET));
        assert!(out.ends_with(other), "{out}");
        assert!(r.finish().is_empty());
        // A last line with no newline is judged too.
        let mut r = Redactor::new(&rules());
        assert!(r.feed(line.trim_end().as_bytes()).is_empty());
        assert!(!String::from_utf8(r.finish()).unwrap().contains(SECRET));
    }
}
