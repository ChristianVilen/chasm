//! One key of the `Workspace` topic's `display` blob, a JSON object that
//! holds the sizes a person chose, each under a key of its own.

use serde_json::{Map, Value};

/// The number kept under `key`; none when the blob has none or isn't
/// readable.
pub fn number(blob: Option<&str>, key: &str) -> Option<u64> {
    serde_json::from_str::<Value>(blob?)
        .ok()?
        .get(key)?
        .as_u64()
}

/// `blob` with `number` under `key`, or without the key for none, and the
/// rest kept; `None` if `blob` isn't a JSON object, which it would lose.
pub fn with_number(blob: Option<&str>, key: &str, number: Option<u64>) -> Option<String> {
    let mut root = match blob {
        None => Map::new(),
        Some(b) => match serde_json::from_str::<Value>(b).ok()? {
            Value::Object(root) => root,
            _ => return None,
        },
    };
    match number {
        None => root.remove(key),
        Some(n) => root.insert(key.into(), n.into()),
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
