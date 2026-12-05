//! The app's UI state, stored by chasmd as the `Workspace` topic's opaque
//! blob: versioned JSON the app alone reads.

use chasm_model::SessionId;
use serde::{Deserialize, Serialize};

const VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<SessionId>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    v: u32,
    #[serde(flatten)]
    state: UiState,
}

impl UiState {
    /// Reads a stored blob. A blob of another version, or one that doesn't
    /// parse, reads as the default state.
    pub fn parse(blob: &str) -> Self {
        match serde_json::from_str::<Stored>(blob) {
            Ok(stored) if stored.v == VERSION => stored.state,
            _ => Self::default(),
        }
    }

    pub fn to_blob(&self) -> String {
        serde_json::to_string(&Stored {
            v: VERSION,
            state: self.clone(),
        })
        .expect("UiState serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_tolerates_bad_blobs() {
        let id: SessionId = "01JEB6Q8Z3M4N5P6Q7R8S9T0VW".parse().unwrap();
        let state = UiState { selected: Some(id) };
        let blob = state.to_blob();
        assert_eq!(blob, r#"{"v":1,"selected":"01JEB6Q8Z3M4N5P6Q7R8S9T0VW"}"#);
        assert_eq!(UiState::parse(&blob), state);
        assert_eq!(UiState::parse(r#"{"v":1}"#), UiState::default());
        assert_eq!(
            UiState::parse(r#"{"v":1,"later":true}"#),
            UiState::default()
        );
        assert_eq!(
            UiState::parse(r#"{"v":2,"selected":"x"}"#),
            UiState::default()
        );
        assert_eq!(UiState::parse("not json"), UiState::default());
    }
}
