//! Text chasm wraps around prompts it writes itself: a heartbeat's wake,
//! and the earlier conversation given to an agent that starts afresh.
//! A harness's transcript keeps both as plain prompt text, so whatever
//! reads a transcript finds them with the readers here. The same module
//! writes them, so writer and reader stay in step.

/// Opens the earlier conversation a prompt carries ahead of its own text.
pub const EARLIER_OPEN: &str = "<earlier-conversation>";
/// Closes it.
pub const EARLIER_CLOSE: &str = "</earlier-conversation>";
/// [`EARLIER_CLOSE`] as written inside the conversation, so that the block
/// ends only at its own close.
pub const EARLIER_CLOSE_ESCAPED: &str = "<\\/earlier-conversation>";

/// `text` split into the earlier conversation it opens with, tags
/// included, and the prompt after it; `None` when it opens with none. A
/// text cut short before the block closes is all block.
pub fn split_earlier(text: &str) -> Option<(&str, &str)> {
    if !text.starts_with(EARLIER_OPEN) {
        return None;
    }
    Some(match text.find(EARLIER_CLOSE) {
        Some(at) => {
            let (block, rest) = text.split_at(at + EARLIER_CLOSE.len());
            (block, rest.trim_start_matches(['\n', '\r']))
        }
        None => (text, ""),
    })
}

const REMOVE_OPEN: &str = "(Remove it with `chasm agent heartbeat rm ";
const REMOVE_CLOSE: &str = "` when it has served its purpose.)";

/// The prompt a recurring heartbeat wakes its agent with: `name` if it has
/// one, `remove_key` as `heartbeat rm` takes it, `facts` such as
/// `run 4 of at most 20, every 10m`, then its own `prompt`.
pub fn heartbeat_text(name: Option<&str>, remove_key: &str, facts: &str, prompt: &str) -> String {
    let name = name.map_or(String::new(), |name| format!(" \"{name}\""));
    format!("Heartbeat{name} ({facts}):\n{prompt}\n{REMOVE_OPEN}{remove_key}{REMOVE_CLOSE}")
}

/// A recurring heartbeat's wake, as read back from its prompt text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeartbeatWake {
    /// Its name, if it has one.
    pub name: Option<String>,
    /// What `heartbeat rm` takes: its name, else its ID. Wakes of one
    /// heartbeat share it.
    pub key: String,
    /// Its admitted wakes, this one included.
    pub run: u32,
}

/// The wake [`heartbeat_text`] wrote as `text`, if it did.
pub fn parse_heartbeat(text: &str) -> Option<HeartbeatWake> {
    let (head, rest) = text.split_once('\n')?;
    let head = head.strip_prefix("Heartbeat")?.strip_suffix("):")?;
    let (name, facts) = head.rsplit_once(" (run ")?;
    let run = facts.split([' ', ',']).next()?.parse().ok()?;
    let name = match name {
        "" => None,
        quoted => Some(quoted.strip_prefix(" \"")?.strip_suffix('"')?.to_owned()),
    };
    let last = rest.trim_end().rsplit('\n').next()?;
    let key = last.strip_prefix(REMOVE_OPEN)?.strip_suffix(REMOVE_CLOSE)?;
    Some(HeartbeatWake {
        name,
        key: key.to_owned(),
        run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heartbeat_wake_reads_back_as_written() {
        let named = heartbeat_text(
            Some("keeper (okta)"),
            "keeper (okta)",
            "run 4 of at most 20, every 10m",
            "Check.\n(Not a trailer.)",
        );
        assert_eq!(
            parse_heartbeat(&named),
            Some(HeartbeatWake {
                name: Some("keeper (okta)".into()),
                key: "keeper (okta)".into(),
                run: 4,
            })
        );
        let unnamed = heartbeat_text(None, "k3x9ab", "run 12, every 1h", "Check CI.");
        assert_eq!(
            parse_heartbeat(&unnamed),
            Some(HeartbeatWake {
                name: None,
                key: "k3x9ab".into(),
                run: 12,
            })
        );
    }

    #[test]
    fn a_prompt_that_only_looks_like_a_heartbeat_is_not_one() {
        assert_eq!(
            parse_heartbeat("Heartbeat (run 1, every 1m):\nCheck."),
            None
        );
        assert_eq!(parse_heartbeat("Heartbeat is fine"), None);
        let cut = heartbeat_text(None, "k", "run 1, every 1m", "Check.");
        assert_eq!(parse_heartbeat(&format!("{cut}\nmore")), None);
    }

    #[test]
    fn earlier_conversation_splits_at_its_own_close() {
        let text = format!(
            "{EARLIER_OPEN}\nUser: see {EARLIER_CLOSE_ESCAPED}\n\n{EARLIER_CLOSE}\n\nGo on."
        );
        let (block, rest) = split_earlier(&text).unwrap();
        assert!(block.ends_with(EARLIER_CLOSE), "{block}");
        assert_eq!(rest, "Go on.");
        let cut = format!("{EARLIER_OPEN}\nUser: hi");
        assert_eq!(split_earlier(&cut), Some((cut.as_str(), "")));
        assert_eq!(split_earlier("Hi"), None);
    }
}
