//! Codex (`codex app-server`) as a chasm harness, over its app-server
//! protocol: JSON-RPC requests, responses and notifications on stdin and
//! stdout, one per line, in both directions.
//!
//! - [`wire`]: the messages chasm writes.
//! - [`CodexMapper`]: what a run's evidence says, as canonical events.
//! - [`tools`]: Codex's items that run something, as chasm's tools.
//! - [`launch`]: its command line.
//!
//! `fixtures/` holds recordings of the real Codex 0.172.0; see its README.

mod async_questions;
pub mod launch;
mod mapper;
pub mod skills;
pub mod tools;
pub mod wire;

pub use mapper::{ACCEPT_FOR_SESSION, CodexMapper, model_list};

use chasm_model::RunSeq;

/// The whole output of tool call `item_id`, if `line` is the notification
/// completing it with all of its output. A tool's result item points at
/// that line when its preview is cut short.
pub fn tool_output(line: &[u8], item_id: &str) -> Option<String> {
    let msg: serde_json::Value = serde_json::from_slice(line.trim_ascii_end()).ok()?;
    let item = &msg["params"]["item"];
    (msg["method"] == "item/completed" && item["id"] == item_id && tools::whole(item))
        .then(|| tools::outcome(item, "").output)
}

/// Image `index` of those in the result `line` completes item `item_id`
/// with.
pub fn tool_image(line: &[u8], item_id: &str, index: usize) -> Option<Vec<u8>> {
    let msg: serde_json::Value = serde_json::from_slice(line.trim_ascii_end()).ok()?;
    let item = &msg["params"]["item"];
    if msg["method"] != "item/completed" || item["id"] != item_id {
        return None;
    }
    tools::encoded_images(item).get(index)?.bytes()
}

/// The mapper of one Codex run.
pub fn mapper(run: RunSeq) -> CodexMapper {
    CodexMapper::new(run)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_command_s_output_is_read_from_the_line_completing_it() {
        let line = br#"{"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c1","aggregatedOutput":"a\nb"}}}
"#;
        assert_eq!(super::tool_output(line, "c1").as_deref(), Some("a\nb"));
        assert_eq!(super::tool_output(line, "c2"), None);
        assert_eq!(super::tool_output(b"{}", "c1"), None);
        let mcp = br#"{"method":"item/completed","params":{"item":{"type":"mcpToolCall","id":"m1","result":{"content":[{"type":"text","text":"long"}]}}}}"#;
        assert_eq!(super::tool_output(mcp, "m1").as_deref(), Some("long"));
    }
}
