use std::rc::Rc;

use chasm_protocol::{Harness, HistoryHit};

/// A message a search found, in the past session a chat runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundMessage {
    pub harness: Harness,
    pub native_id: String,
    pub message: i64,
    /// What matched in it, as written there: the most telling first.
    pub find: Vec<String>,
}

impl FoundMessage {
    /// The message `hit` was found by; `None` for a session found by its
    /// title, project or branch only.
    pub fn of(hit: &HistoryHit) -> Option<Rc<Self>> {
        let snippet = hit.snippet.as_ref()?;
        let message = snippet.message.filter(|_| !snippet.find.is_empty())?;
        Some(Rc::new(Self {
            harness: hit.harness,
            native_id: hit.native_id.clone(),
            message,
            find: snippet.find.clone(),
        }))
    }
}
