//! Pi (`pi-coding-agent`) as a chasm harness, over its RPC mode,
//! `pi --mode rpc`: JSON commands on stdin, and their responses and the
//! agent's events on stdout, one per line.
//!
//! - [`wire`]: the commands chasm writes.
//! - [`PiMapper`]: what a run's evidence says, as canonical events.
//! - [`tool_kind`] and [`normalise_input`]: Pi's tools as chasm renders
//!   them.
//! - [`launch`]: its command line.
//!
//! `fixtures/` holds recordings of the real Pi 1.8.0; see its README.

pub mod launch;
mod mapper;
mod tools;
pub mod wire;

pub use mapper::{
    CONFIRM_NO, CONFIRM_YES, PiMapper, command_list, efforts, is_thinking_level, model_list,
};
pub use tools::{normalise_input, tool_kind};

use chasm_model::RunSeq;

/// The whole output of tool call `call_id`, if `line` is the event that
/// ends it. A tool's result item points at that line when its preview is
/// cut short.
pub fn tool_output(line: &[u8], call_id: &str) -> Option<String> {
    let msg: serde_json::Value = serde_json::from_slice(line.trim_ascii_end()).ok()?;
    if msg["type"] == "tool_execution_end" && msg["toolCallId"] == call_id {
        return Some(mapper::content_text(&msg["result"]["content"]));
    }
    if msg["type"] == "tool_execution_update" {
        let details = &msg["partialResult"]["details"];
        if details["chasmSubagent"] == 1
            && details["kind"] == "tool_end"
            && let (Some(parent), Some(child)) =
                (msg["toolCallId"].as_str(), details["toolCallId"].as_str())
            && format!("{parent}:{child}") == call_id
        {
            return details["text"].as_str().map(str::to_owned);
        }
    }
    None
}

/// Image `index` of those in the output [`tool_output`] reads.
pub fn tool_image(line: &[u8], call_id: &str, index: usize) -> Option<Vec<u8>> {
    let msg: serde_json::Value = serde_json::from_slice(line.trim_ascii_end()).ok()?;
    if msg["type"] != "tool_execution_end" || msg["toolCallId"] != call_id {
        return None;
    }
    chasm_model::encoded_images(&msg["result"]["content"])
        .get(index)?
        .bytes()
}

/// The mapper of one Pi run.
pub fn mapper(run: RunSeq) -> PiMapper {
    PiMapper::new(run)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tool_s_output_is_read_from_the_line_ending_it() {
        let line = br#"{"type":"tool_execution_end","toolCallId":"c1","result":{"content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]},"isError":false}
"#;
        let out = super::tool_output(line, "c1").unwrap();
        assert!(out.contains('a') && out.contains('b'), "{out}");
        assert_eq!(super::tool_output(line, "c2"), None);
        assert_eq!(super::tool_output(b"{}", "c1"), None);
    }
}
