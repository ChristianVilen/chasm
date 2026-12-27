//! What the app says of a session's usage limit, the same in its row, its
//! header, its hover card, its banner and above its composer.

use chasm_protocol::{AttentionReason, EffectiveAttention, SessionSummary, UsageLimit};
use gpui::Rgba;

use crate::style;

/// A usage limit a session ran into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limit {
    pub resets_at_ms: Option<i64>,
    /// chasmd continues the turn it failed once it resets.
    pub continues: bool,
    /// It is the user's to go on, rather than waited out.
    pub needs_you: bool,
}

impl Limit {
    /// The limit that needs the user (`effective`), else the one waited
    /// out (`waits`).
    pub fn of(effective: Option<&EffectiveAttention>, waits: Option<UsageLimit>) -> Option<Self> {
        if let Some(AttentionReason::RateLimited { resets_at_ms }) = effective.map(|e| &e.reason) {
            return Some(Self::needing(*resets_at_ms));
        }
        waits.map(|w| Self {
            resets_at_ms: Some(w.resets_at_ms),
            continues: w.continues,
            needs_you: false,
        })
    }

    pub fn of_summary(s: &SessionSummary) -> Option<Self> {
        Self::of(s.effective_attention.as_ref(), s.usage_limit)
    }

    /// One the user is to act on.
    pub fn needing(resets_at_ms: Option<i64>) -> Self {
        Self {
            resets_at_ms,
            continues: false,
            needs_you: true,
        }
    }

    /// "Usage limit · resets Dec 27 00:02".
    pub fn label(&self, now_ms: i64) -> String {
        match self.resets_at_ms {
            Some(at) if at > now_ms => match crate::chat::heartbeats::clock(at, now_ms) {
                at if at.is_empty() => "Usage limit".into(),
                at => format!("Usage limit · resets {at}"),
            },
            Some(_) if self.needs_you => "Usage limit reset · send a message to continue".into(),
            Some(_) if self.continues => "Usage limit reset · continuing".into(),
            Some(_) => "Usage limit reset".into(),
            None => "Usage limit".into(),
        }
    }

    /// [`Self::label`], also saying that the session goes on by itself.
    pub fn sentence(&self, now_ms: i64) -> String {
        let label = self.label(now_ms);
        match self.continues && self.resets_at_ms.is_some_and(|at| at > now_ms) {
            true => format!("{label}, then continues by itself"),
            false => label,
        }
    }

    pub fn color(&self) -> Rgba {
        match self.needs_you {
            true => style::wait(),
            false => style::soft(),
        }
    }
}
