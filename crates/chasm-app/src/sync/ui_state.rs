//! The app's UI state, stored by chasmd as the `Workspace` topic's opaque
//! blob: versioned JSON the app alone reads.

use chasm_model::{SessionId, TerminalId};
use serde::{Deserialize, Serialize};

const VERSION: u32 = 2;

/// What the main pane shows: an agent's conversation or a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selection {
    Agent(SessionId),
    Terminal(TerminalId),
}

impl Selection {
    pub fn agent(self) -> Option<SessionId> {
        match self {
            Self::Agent(id) => Some(id),
            Self::Terminal(_) => None,
        }
    }

    pub fn terminal(self) -> Option<TerminalId> {
        match self {
            Self::Terminal(id) => Some(id),
            Self::Agent(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<Selection>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    v: u32,
    #[serde(flatten)]
    state: UiState,
}

/// Version 1 could select only an agent.
#[derive(Deserialize)]
struct StoredV1 {
    #[serde(default)]
    selected: Option<SessionId>,
}

#[derive(Deserialize)]
struct Version {
    v: u32,
}

impl UiState {
    /// Reads a stored blob, of this version or version 1. A blob of
    /// another version, or one that doesn't parse, reads as the default
    /// state.
    pub fn parse(blob: &str) -> Self {
        let parsed = match serde_json::from_str::<Version>(blob) {
            Ok(Version { v: VERSION }) => {
                serde_json::from_str::<Stored>(blob).map(|stored| stored.state)
            }
            Ok(Version { v: 1 }) => serde_json::from_str::<StoredV1>(blob).map(|old| Self {
                selected: old.selected.map(Selection::Agent),
            }),
            _ => return Self::default(),
        };
        parsed.unwrap_or_default()
    }

    pub fn to_blob(self) -> String {
        serde_json::to_string(&Stored {
            v: VERSION,
            state: self,
        })
        .expect("UiState serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01JEB6Q8Z3M4N5P6Q7R8S9T0VW";

    #[test]
    fn round_trips_and_tolerates_bad_blobs() {
        let agent = UiState {
            selected: Some(Selection::Agent(ID.parse().unwrap())),
        };
        let blob = agent.to_blob();
        assert_eq!(blob, format!(r#"{{"v":2,"selected":{{"agent":"{ID}"}}}}"#));
        assert_eq!(UiState::parse(&blob), agent);
        let terminal = UiState {
            selected: Some(Selection::Terminal(ID.parse().unwrap())),
        };
        let blob = terminal.to_blob();
        assert_eq!(
            blob,
            format!(r#"{{"v":2,"selected":{{"terminal":"{ID}"}}}}"#)
        );
        assert_eq!(UiState::parse(&blob), terminal);
        assert_eq!(UiState::parse(r#"{"v":2}"#), UiState::default());
        assert_eq!(
            UiState::parse(r#"{"v":2,"later":true}"#),
            UiState::default()
        );
        assert_eq!(
            UiState::parse(r#"{"v":2,"selected":{"window":"x"}}"#),
            UiState::default()
        );
        assert_eq!(
            UiState::parse(r#"{"v":3,"selected":"x"}"#),
            UiState::default()
        );
        assert_eq!(UiState::parse("not json"), UiState::default());
    }

    #[test]
    fn reads_a_version_1_agent_selection() {
        assert_eq!(
            UiState::parse(&format!(r#"{{"v":1,"selected":"{ID}"}}"#)),
            UiState {
                selected: Some(Selection::Agent(ID.parse().unwrap()))
            }
        );
        assert_eq!(UiState::parse(r#"{"v":1}"#), UiState::default());
        assert_eq!(
            UiState::parse(r#"{"v":1,"selected":"x"}"#),
            UiState::default()
        );
    }
}
