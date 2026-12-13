//! One-shot local requests. Only the originating fetch receives a path.
use serde::{Deserialize, Serialize};

pub const WAIT_SECS: u64 = 600;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub id: String,
    pub deadline_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub name: String,
    pub purpose: String,
}

fn line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

impl Label {
    pub fn valid(&self) -> bool {
        self.name.len() <= 64
            && self.name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && self.name.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            && self.purpose.len() <= 512
            && !self.purpose.trim().is_empty()
            && !self.purpose.chars().any(|c| c.is_control() || line_break(c)
                || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Answer(String);

impl Answer {
    pub fn validate(value: &str) -> Result<(), &'static str> {
        Self::validate_insert(value, 0)
    }

    pub fn validate_insert(value: &str, retained_bytes: usize) -> Result<(), &'static str> {
        if value.is_empty() {
            Err("Enter a value.")
        } else if value.len().saturating_add(retained_bytes) > 16384 {
            Err("Use at most 16 KiB.")
        } else if value.contains(|c| c == '\0' || line_break(c)) {
            Err("Line breaks and NUL are not allowed.")
        } else {
            Ok(())
        }
    }

    pub fn bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl TryFrom<String> for Answer {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::validate(&value)?;
        Ok(Self(value))
    }
}

impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename = "SecretRequest")]
pub enum Request {
    Start(Label),
    Inspect { id: String },
    Provide { id: String, answer: Answer },
    Decline { id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename = "SecretReply")]
pub enum Reply {
    Path(String),
    Metadata(Label),
    Settled,
    Declined,
    Timeout,
    Cancelled,
    Busy,
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_private_frames_are_generic() {
        let fixture = include_str!("../fixtures/client/fetch-secret.json");
        for bad in [r#""SYNTHETIC\n""#, r#"{"SYNTHETIC":1}"#, r#"["SYNTHETIC"]"#] {
            let frame = fixture.replace("\"SYNTHETIC\"", bad);
            let error = crate::wire::decode::<crate::ClientMsg>(frame.as_bytes()).unwrap_err();
            assert!(!format!("{error:?}").contains("SYNTHETIC"));
        }
    }

    #[test]
    fn boundaries() {
        for bad in ["", "a\n", "\r", "\0", "\u{2028}", &"ä".repeat(8193)] {
            assert!(Answer::validate(bad).is_err());
        }
        let answer = Answer::try_from("  SYNTHETIC  ".to_owned()).unwrap();
        assert_eq!(answer.bytes(), b"  SYNTHETIC  ");
        assert!(!format!("{answer:?}").contains("SYNTHETIC"));
        assert!(Answer::validate(&"ä".repeat(8192)).is_ok());
        let valid = |n: &str, p: &str| {
            Label {
                name: n.into(),
                purpose: p.into(),
            }
            .valid()
        };
        assert!(valid("A-1_.", &"ä".repeat(256)));
        for n in ["", "1a", "_", "å", "a/", &"A".repeat(65)] {
            assert!(!valid(n, "ok"))
        }
        for p in [" ", "a\n", "a\u{202e}", "a\t", &"ä".repeat(257)] {
            assert!(!valid("A", p))
        }
    }
}
