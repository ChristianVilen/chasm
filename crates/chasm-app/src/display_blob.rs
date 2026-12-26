//! One key of the `Workspace` topic's `display` blob, a JSON object that
//! holds the sizes and looks a person chose, each under a key of its own.

use serde_json::{Map, Value};

/// The number kept under `key`; none when the blob has none or isn't
/// readable.
pub fn number(blob: Option<&str>, key: &str) -> Option<u64> {
    value(blob, key)?.as_u64()
}

/// The text kept under `key`; none when the blob has none or isn't
/// readable.
pub fn text(blob: Option<&str>, key: &str) -> Option<String> {
    value(blob, key)?.as_str().map(str::to_owned)
}

fn value(blob: Option<&str>, key: &str) -> Option<Value> {
    serde_json::from_str::<Value>(blob?)
        .ok()?
        .get_mut(key)
        .map(Value::take)
}

/// `blob` with `number` under `key`, or without the key for none, and the
/// rest kept; `None` if `blob` isn't a JSON object, which it would lose.
pub fn with_number(blob: Option<&str>, key: &str, number: Option<u64>) -> Option<String> {
    with(blob, key, number.map(Value::from))
}

/// [`with_number`] for any value.
pub fn with(blob: Option<&str>, key: &str, value: Option<Value>) -> Option<String> {
    let mut root = match blob {
        None => Map::new(),
        Some(b) => match serde_json::from_str::<Value>(b).ok()? {
            Value::Object(root) => root,
            _ => return None,
        },
    };
    match value {
        None => root.remove(key),
        Some(v) => root.insert(key.into(), v),
    };
    Some(Value::Object(root).to_string())
}

/// A share of some room, in thousandths, as the blob keeps it.
pub fn share(blob: Option<&str>, key: &str) -> Option<u16> {
    number(blob, key)
        .and_then(|s| u16::try_from(s).ok())
        .filter(|s| *s <= 1000)
}

/// `share`, of 1, in thousandths.
pub fn thousandths(share: f32) -> u16 {
    (share.clamp(0., 1.) * 1000.).round() as u16
}
