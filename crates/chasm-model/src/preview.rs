/// The longest tool output preview kept in an item, in bytes. Longer output
/// is cut on a character boundary.
pub const PREVIEW_MAX: usize = 4096;

/// The start of `text`, at most [`PREVIEW_MAX`] bytes, and whether it was
/// cut.
pub fn preview(text: &str) -> (&str, bool) {
    if text.len() <= PREVIEW_MAX {
        return (text, false);
    }
    (&text[..text.floor_char_boundary(PREVIEW_MAX)], true)
}

/// The longest live output tail of a running tool call, in bytes.
pub const TAIL_MAX: usize = 2048;

/// How long, in evidence time, a running call's tail waits before it is
/// reported again.
pub const TAIL_INTERVAL_MS: i64 = 100;

/// The end of `text`, at most [`TAIL_MAX`] bytes, cut on a character
/// boundary.
pub fn tail(text: &str) -> &str {
    if text.len() <= TAIL_MAX {
        return text;
    }
    &text[text.ceil_char_boundary(text.len() - TAIL_MAX)..]
}

/// The output a running tool call has printed, kept to its last
/// [`TAIL_MAX`] bytes, and when it was last reported.
#[derive(Clone, Debug, Default)]
pub struct LiveTail {
    text: String,
    sent: Option<(i64, String)>,
}

impl LiveTail {
    /// Appends `delta`, output printed since the last call.
    pub fn push(&mut self, delta: &str) {
        self.text.push_str(delta);
        let cut = self.text.len() - tail(&self.text).len();
        self.text.drain(..cut);
    }

    /// Replaces the output with `text`, all of it printed so far.
    pub fn set(&mut self, text: &str) {
        self.text = tail(text).to_owned();
    }

    /// The tail to report at `at_ms`, if it changed. Output that ends a
    /// line is reported at once, so a command that goes quiet after a burst
    /// still shows its last line; a line still being written (a progress
    /// bar) at most every [`TAIL_INTERVAL_MS`].
    pub fn report(&mut self, at_ms: i64) -> Option<String> {
        if self.text.trim().is_empty() {
            return None;
        }
        match &self.sent {
            Some((_, text)) if *text == self.text => return None,
            Some((sent_ms, _))
                if !self.text.ends_with('\n')
                    && (0..TAIL_INTERVAL_MS).contains(&(at_ms - sent_ms)) =>
            {
                return None;
            }
            _ => {}
        }
        self.sent = Some((at_ms, self.text.clone()));
        Some(self.text.clone())
    }

    /// The output so far, for a call cut short.
    pub fn take(&mut self) -> String {
        self.sent = None;
        std::mem::take(&mut self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tails_cut_on_a_character_boundary() {
        let text = format!("é{}", "x".repeat(TAIL_MAX - 1));
        assert_eq!(tail(&text).len(), TAIL_MAX - 1);
        assert_eq!(tail("short"), "short");
    }

    #[test]
    fn live_tails_report_ended_lines_at_once_and_partial_ones_at_intervals() {
        let mut live = LiveTail::default();
        assert_eq!(live.report(0), None);
        live.push("a\n");
        assert_eq!(live.report(0).as_deref(), Some("a\n"));
        live.push("b\n");
        assert_eq!(live.report(10).as_deref(), Some("a\nb\n"));
        live.push("50%");
        assert_eq!(live.report(50), None);
        assert_eq!(live.report(110).as_deref(), Some("a\nb\n50%"));
        assert_eq!(live.report(500), None);
        live.push("\r90%");
        // Evidence dated before the last report doesn't hold it back.
        assert_eq!(live.report(60).as_deref(), Some("a\nb\n50%\r90%"));
        live.set(&"y".repeat(TAIL_MAX + 10));
        assert_eq!(live.take().len(), TAIL_MAX);
        live.push(&format!("é{}", "z".repeat(TAIL_MAX)));
        assert_eq!(live.take(), "z".repeat(TAIL_MAX));
    }

    #[test]
    fn previews_cut_on_a_character_boundary() {
        let text = format!("{}é", "x".repeat(PREVIEW_MAX - 1));
        let (cut_text, cut) = preview(&text);
        assert!(cut);
        assert_eq!(cut_text.len(), PREVIEW_MAX - 1);
        assert_eq!(preview("short"), ("short", false));
    }
}
