//! Small pure helpers shared across agent backend crates.

use serde_json::{Map, Value};

use crate::{CanonicalEvent, RunSeq, TurnCause, TurnId};

/// Serializes `msg` as a single NDJSON line ending with `\n`.
pub fn ndjson_line(msg: &Value) -> Vec<u8> {
    let mut line = msg.to_string().into_bytes();
    line.push(b'\n');
    line
}

/// Renames keys of a JSON object according to `renames`, preserving any target
/// key already present in the object. Array elements under any key in
/// `nested_array_keys` are recursively normalized with the same rules.
pub fn rename_object_keys(
    raw: &Value,
    renames: &[(&str, &str)],
    nested_array_keys: &[&str],
) -> Value {
    let Some(obj) = raw.as_object() else {
        return raw.clone();
    };
    let mut input = Map::new();
    for (key, value) in obj {
        let renamed = renames
            .iter()
            .find(|(from, _)| from == key)
            .map_or(key.as_str(), |(_, to)| to);
        if renamed != key && obj.contains_key(renamed) {
            continue;
        }
        let value = match value {
            Value::Array(items) if nested_array_keys.contains(&key.as_str()) => items
                .iter()
                .map(|item| rename_object_keys(item, renames, nested_array_keys))
                .collect(),
            _ => value.clone(),
        };
        input.insert(renamed.to_owned(), value);
    }
    Value::Object(input)
}

/// Tracks the active turn and monotonic turn counter within a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnTracker {
    run: RunSeq,
    count: u32,
    current: Option<TurnId>,
}

impl TurnTracker {
    pub fn new(run: RunSeq) -> Self {
        Self {
            run,
            count: 0,
            current: None,
        }
    }

    pub fn current(&self) -> Option<TurnId> {
        self.current
    }

    pub fn is_active(&self) -> bool {
        self.current.is_some()
    }

    /// Allocates and activates the next [`TurnId`] without emitting an event.
    pub fn next_turn(&mut self) -> TurnId {
        self.count += 1;
        let turn = TurnId {
            run: self.run,
            n: self.count,
        };
        self.current = Some(turn);
        turn
    }

    /// Allocates and activates the next [`TurnId`] and emits
    /// [`CanonicalEvent::TurnStarted`].
    pub fn start(&mut self, cause: TurnCause, out: &mut Vec<CanonicalEvent>) -> TurnId {
        let turn = self.next_turn();
        out.push(CanonicalEvent::TurnStarted { turn, cause });
        turn
    }

    /// Clears and returns the active turn, if any.
    pub fn clear(&mut self) -> Option<TurnId> {
        self.current.take()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ndjson_line_appends_newline() {
        assert_eq!(ndjson_line(&json!({"a": 1})), b"{\"a\":1}\n");
    }

    #[test]
    fn rename_object_keys_preserves_existing_and_recurses() {
        let raw = json!({
            "Path": "a.rs",
            "Edits": [
                {"Target": "old", "Replacement": "new"},
                {"Target": "ignored", "old_string": "kept"}
            ]
        });
        let renames = &[
            ("Path", "file_path"),
            ("Target", "old_string"),
            ("Replacement", "new_string"),
        ];
        assert_eq!(
            rename_object_keys(&raw, renames, &["Edits"]),
            json!({
                "file_path": "a.rs",
                "Edits": [
                    {"old_string": "old", "new_string": "new"},
                    {"old_string": "kept"}
                ]
            })
        );
    }

    #[test]
    fn turn_tracker_counts_and_emits() {
        let mut tracker = TurnTracker::new(RunSeq(2));
        assert!(!tracker.is_active());
        assert_eq!(tracker.current(), None);
        let mut out = Vec::new();
        let t1 = tracker.start(TurnCause::Resume {}, &mut out);
        assert_eq!(
            t1,
            TurnId {
                run: RunSeq(2),
                n: 1
            }
        );
        assert!(tracker.is_active());
        assert_eq!(tracker.current(), Some(t1));
        assert_eq!(out.len(), 1);
        assert_eq!(tracker.clear(), Some(t1));
        assert!(!tracker.is_active());
        let t2 = tracker.next_turn();
        assert_eq!(
            t2,
            TurnId {
                run: RunSeq(2),
                n: 2
            }
        );
    }
}
