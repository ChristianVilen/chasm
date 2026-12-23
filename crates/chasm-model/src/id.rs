//! Identities shared by the event model and the sync protocol.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use ulid::Ulid;

use crate::spool::{SpoolFile, SpoolPos};

/// Defines a ULID newtype whose wire form is the canonical 26-character
/// uppercase Crockford spelling. Decoding accepts only that spelling, so one
/// ID has one string form in every table and receipt.
macro_rules! ulid_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub Ulid);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl FromStr for $name {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, String> {
                parse_canonical_ulid(s).map(Self)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let text = String::deserialize(d)?;
                text.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}

/// Parses a ULID, rejecting lowercase and overflowing spellings that the
/// `ulid` crate would otherwise map onto another ID.
pub fn parse_canonical_ulid(s: &str) -> Result<Ulid, String> {
    let id = Ulid::from_string(s).map_err(|e| format!("invalid ULID {s:?}: {e}"))?;
    if id.to_string() != s {
        return Err(format!("non-canonical ULID {s:?}"));
    }
    Ok(id)
}

ulid_id! {
    /// A session, stable forever. chasmd allocates it before the session's
    /// first run (⌃T shows the session and keeps its draft before anything
    /// launches), so a session may have no runs.
    SessionId
}

ulid_id! {
    /// A terminal (a shell or a popup shell), stable forever: the PTY shim's
    /// session ID. Each spawn of its shell is a [`RunSeq`].
    TerminalId
}

ulid_id! {
    /// A window: one numbered tab of a worktree's layout, stable while the
    /// tab lives. chasmd allocates it.
    WindowId
}

ulid_id! {
    /// A pane: one leaf of a window's split tree, stable while the leaf
    /// lives, through splits beside it and the collapse of its siblings.
    /// chasmd allocates it.
    PaneId
}

ulid_id! {
    /// A divider: one split of a window's tree. A split made again after a
    /// collapse gets a new one, so an edit aimed at the old divider can't
    /// move the new one. chasmd allocates it.
    DividerId
}

ulid_id! {
    /// One chasmd process lifetime, announced in its welcome.
    InstanceId
}

ulid_id! {
    /// A client-generated action ID: the idempotency key of a command and the
    /// identity of the prompt a `Send` queues.
    ActionId
}

impl ActionId {
    /// The `uuid` chasm puts on the stream-json user message this action
    /// sends, and so the `<uuid>` of its `user:<uuid>` item.
    ///
    /// The ULID's 128 bits in big-endian order, spelled as a lowercase
    /// hyphenated UUID. Lossless, so distinct actions never share a message.
    /// The result makes no RFC 9562 version claim; Claude 2.1.325 keeps any
    /// string it is given here. It is pinned by a test: changing it re-keys
    /// every historical user item.
    pub fn user_uuid(self) -> String {
        let h = self.0.0;
        format!(
            "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
            h >> 96,
            (h >> 80) & 0xffff,
            (h >> 64) & 0xffff,
            (h >> 48) & 0xffff,
            h & 0xffff_ffff_ffff
        )
    }
}

/// A run: one process lifetime of a session, numbered from 1 within it. A
/// resume starts a new run; a chasmd restart doesn't. On disk and in chasmd's
/// TEXT columns a run is its decimal [`Display`](fmt::Display) form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunSeq(pub u32);

impl fmt::Display for RunSeq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A turn, numbered from 1 within its run. Ordered across a session's runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TurnId {
    pub run: RunSeq,
    pub n: u32,
}

/// A blocking request from the agent. Provider request IDs are only unique
/// within a run, and namespacing by run means replaying an ended run can
/// never reopen one.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RequestId {
    pub run: RunSeq,
    pub provider: String,
}

/// A background task or subagent: the provider's task ID, unique within a
/// session.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TaskId(pub String);

impl TaskId {
    /// The task of a detached subagent
    /// ([`AgentInfo::detached`](crate::AgentInfo::detached)), by the
    /// provider's ID of the call that started it
    /// ([`AgentInfo::call`](crate::AgentInfo::call)): its scope's too.
    pub fn detached(call: &str) -> Self {
        Self(format!("child:{call}"))
    }
}

/// Which list an item belongs to: the session's main transcript, or the
/// transcript of one subagent, shown when its row is expanded.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScopeId {
    Main {},
    Agent { task: TaskId },
}

/// An item's identity, derived only from provider identifiers and raw
/// evidence positions, so every rebuild yields the same IDs. Consumers
/// compare whole IDs and never parse them.
///
/// IDs are unique within a session. Provider message and tool IDs are
/// scoped by their run, since a provider may number them afresh in a
/// resumed process; user message IDs are session-wide, and a later run's
/// replay of one is the same message.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ItemId(String);

impl ItemId {
    /// Content block `block` (zero-based, in the provider message's final
    /// form) of an assistant message of run `run`: text or reasoning.
    pub fn message_block(run: RunSeq, message_id: &str, block: u32) -> Self {
        Self(format!("msg:{run}:{message_id}:{block}"))
    }

    /// A tool call and its result, which are one item. Also the item of a
    /// subagent, todo list or plan that a tool call carries. `run` is the
    /// run that made the call.
    pub fn tool(run: RunSeq, tool_use_id: &str) -> Self {
        Self(format!("tool:{run}:{tool_use_id}"))
    }

    /// Additional files of a patch whose first file has the tool's ID.
    pub fn patch_file(run: RunSeq, tool_use_id: &str, index: usize) -> Self {
        Self(format!("patch:{run}:{index}:{tool_use_id}"))
    }

    pub fn turn_diff(turn: TurnId) -> Self {
        Self(format!("diff:{}:{}", turn.run, turn.n))
    }

    /// The provider's tool use ID of an [`Self::tool`] item.
    pub fn tool_use_id(&self) -> Option<&str> {
        let rest = self.0.strip_prefix("tool:")?;
        rest.split_once(':').map(|(_, id)| id)
    }

    /// The report of subagent `task` of run `run`
    /// ([`ItemBody::SubagentReport`](crate::ItemBody::SubagentReport)).
    pub fn subagent_report(run: RunSeq, task: &TaskId) -> Self {
        Self(format!("report:{run}:{}", task.0))
    }

    /// A blocking request.
    pub fn request(id: &RequestId) -> Self {
        Self(format!("req:{}:{}", id.run, id.provider))
    }

    /// A user message carrying `uuid`.
    pub fn user(uuid: &str) -> Self {
        Self(format!("user:{uuid}"))
    }

    /// The instructions a skill gave, from the provider's message `uuid`
    /// that carried them.
    pub fn skill_instructions(uuid: &str) -> Self {
        Self(format!("skill:{uuid}"))
    }

    /// The user message a `Send` action produces.
    pub fn for_action(action: ActionId) -> Self {
        Self::user(&action.user_uuid())
    }

    /// The note of the move action `action` made.
    pub fn moved(action: ActionId) -> Self {
        Self(format!("moved:{action}"))
    }

    /// An item with no provider ID, keyed by the evidence it came from.
    pub fn at(kind: AtKind, pos: &SpoolPos) -> Self {
        let kind = match kind {
            AtKind::Notice => "notice",
            AtKind::Restart => "restart",
            AtKind::Raw => "raw",
            AtKind::Text => "text",
            AtKind::Reasoning => "reasoning",
        };
        let file = match &pos.file {
            SpoolFile::Out => "out".into(),
            SpoolFile::Err => "err".into(),
            SpoolFile::In => "in".into(),
            SpoolFile::Life => "life".into(),
            SpoolFile::Sidecar { task } => format!("agent-{}", task.0),
        };
        Self(format!("{kind}:{}:{file}:{}", pos.run, pos.offset))
    }

    /// Part `part` of step `step` of the agent's conversation
    /// `conversation`, as the agent's own transcript records it beside the
    /// evidence: a detached subagent's reply, thinking, message or tool
    /// call.
    pub fn transcript_step(conversation: &str, step: u64, part: u32) -> Self {
        Self(format!("step:{conversation}:{step}:{part}"))
    }

    /// The copy of this item a session forked from its session shows.
    pub fn forked(&self) -> Self {
        Self(format!("fork:{}", self.0))
    }

    /// The note a forked session shows under the conversation it copied.
    pub fn fork_note() -> Self {
        Self("fork:note".to_owned())
    }

    /// The ID [`Self::as_str`] gave as `id`, read back from where it was
    /// kept.
    pub fn stored(id: String) -> Self {
        Self(id)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The kinds of item [`ItemId::at`] keys by evidence position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtKind {
    Notice,
    /// The note that a run started again, apart from any other notice the
    /// same evidence makes, such as its end.
    Restart,
    Raw,
    /// Assistant text from a provider that gives its messages no ID, keyed
    /// by its first chunk.
    Text,
    /// Reasoning from a provider that gives it no ID, keyed by its first
    /// chunk.
    Reasoning,
}

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action() -> ActionId {
        "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap()
    }

    #[test]
    fn user_uuid_is_pinned() {
        // Changing this re-keys every user item ever recorded.
        assert_eq!(action().user_uuid(), "01563e3a-b5d3-d676-4c61-efb99302bd5b");
        assert_eq!(
            ItemId::for_action(action()).as_str(),
            "user:01563e3a-b5d3-d676-4c61-efb99302bd5b"
        );
        // Differs from `action()` only in bits a UUIDv7 rewrite would clobber.
        let other: ActionId = "01ARZ3NDEKRSV4RRFFQ69G5FAV".parse().unwrap();
        assert_ne!(other.user_uuid(), action().user_uuid());
    }

    #[test]
    fn ulid_ids_use_the_canonical_string() {
        let json = serde_json::to_string(&action()).unwrap();
        assert_eq!(json, r#""01ARZ3NDEKTSV4RRFFQ69G5FAV""#);
        assert_eq!(serde_json::from_str::<ActionId>(&json).unwrap(), action());
        for bad in [
            r#""01arz3ndektsv4rrffq69g5fav""#,
            r#""81ARZ3NDEKTSV4RRFFQ69G5FAV""#,
            r#""01ARZ3NDEK""#,
        ] {
            assert!(serde_json::from_str::<ActionId>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn item_id_formats_are_pinned() {
        let pos = SpoolPos {
            run: RunSeq(2),
            file: SpoolFile::Out,
            offset: 512,
            len: 10,
        };
        let req = RequestId {
            run: RunSeq(2),
            provider: "perm-1".into(),
        };
        assert_eq!(
            ItemId::message_block(RunSeq(2), "msg_01", 1).as_str(),
            "msg:2:msg_01:1"
        );
        let tool = ItemId::tool(RunSeq(2), "toolu_9:x");
        assert_eq!(tool.as_str(), "tool:2:toolu_9:x");
        assert_eq!(tool.tool_use_id(), Some("toolu_9:x"));
        assert_eq!(ItemId::request(&req).as_str(), "req:2:perm-1");
        assert_eq!(
            ItemId::subagent_report(RunSeq(2), &TaskId("a1".into())).as_str(),
            "report:2:a1"
        );
        assert_eq!(ItemId::at(AtKind::Raw, &pos).as_str(), "raw:2:out:512");
        let side = SpoolPos {
            file: SpoolFile::Sidecar {
                task: TaskId("a1".into()),
            },
            ..pos
        };
        assert_eq!(
            ItemId::at(AtKind::Notice, &side).as_str(),
            "notice:2:agent-a1:512"
        );
    }
}
