//! Whether the agent that answered `initialize` is an agy chasm can run.

use std::fmt;

use serde_json::Value;

/// The `agentInfo.name` agy's ACP server reports.
pub const AGENT_NAME: &str = "Antigravity ACP Server";

/// The oldest agy whose ACP server chasm runs: the first whose sessions
/// resume and list.
pub const MIN_VERSION: (u64, u64, u64) = (1, 5, 5);

/// Why chasm can't run the agent that answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateError {
    /// Another protocol version than chasm's.
    Protocol(Option<u64>),
    /// Another agent, by the name it reported.
    NotAgy(Option<String>),
    /// An agy older than [`MIN_VERSION`], or with no version chasm reads.
    TooOld(Option<String>),
    /// agy without `session/resume`.
    NoResume,
}

impl fmt::Display for GateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (major, minor, patch) = MIN_VERSION;
        match self {
            Self::Protocol(v) => write!(
                f,
                "agy speaks ACP version {}, not chasm's {}",
                v.map_or("unknown".to_owned(), |v| v.to_string()),
                chasm_acp::wire::PROTOCOL_VERSION
            ),
            Self::NotAgy(name) => write!(
                f,
                "the agent is {}, not agy",
                name.as_deref().unwrap_or("unnamed")
            ),
            Self::TooOld(v) => write!(
                f,
                "agy {} is too old; chasm needs {major}.{minor}.{patch} or later",
                v.as_deref().unwrap_or("of an unknown version")
            ),
            Self::NoResume => f.write_str("this agy can't resume sessions"),
        }
    }
}

/// Checks agy's `initialize` result.
pub fn check(result: &Value) -> Result<(), GateError> {
    let protocol = result["protocolVersion"].as_u64();
    if protocol != Some(chasm_acp::wire::PROTOCOL_VERSION) {
        return Err(GateError::Protocol(protocol));
    }
    let info = &result["agentInfo"];
    let name = info["name"].as_str();
    if name != Some(AGENT_NAME) {
        return Err(GateError::NotAgy(name.map(str::to_owned)));
    }
    let version = info["version"].as_str();
    if version
        .and_then(parse_version)
        .is_none_or(|v| v < MIN_VERSION)
    {
        return Err(GateError::TooOld(version.map(str::to_owned)));
    }
    let caps = &result["agentCapabilities"]["sessionCapabilities"];
    if !caps
        .get("resume")
        .is_some_and(|r| r.is_object() || r == true)
    {
        return Err(GateError::NoResume);
    }
    Ok(())
}

/// `major.minor.patch`, ignoring a pre-release or build suffix.
fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn init(version: &str) -> Value {
        json!({
            "protocolVersion": 1,
            "agentInfo": {"name": AGENT_NAME, "version": version},
            "agentCapabilities": {"loadSession": true, "sessionCapabilities": {"resume": {}}},
        })
    }

    #[test]
    fn the_recorded_agy_and_later_pass() {
        for v in ["1.5.5", "1.5.25", "1.6.0", "2.0.0-beta.1"] {
            assert_eq!(check(&init(v)), Ok(()), "{v}");
        }
    }

    #[test]
    fn older_or_unreadable_versions_fail() {
        for v in ["1.5.4", "1.4.99", "0.9.0", "1.5", "one", "1.5.5.1"] {
            assert_eq!(
                check(&init(v)),
                Err(GateError::TooOld(Some(v.into()))),
                "{v}"
            );
        }
        let mut no_version = init("1.5.5");
        no_version["agentInfo"]["version"] = Value::Null;
        assert_eq!(check(&no_version), Err(GateError::TooOld(None)));
    }

    #[test]
    fn another_agent_protocol_or_no_resume_fails() {
        let mut other = init("1.5.25");
        other["agentInfo"]["name"] = json!("Gemini CLI");
        assert_eq!(
            check(&other),
            Err(GateError::NotAgy(Some("Gemini CLI".into())))
        );
        let mut protocol = init("1.5.25");
        protocol["protocolVersion"] = json!(2);
        assert_eq!(check(&protocol), Err(GateError::Protocol(Some(2))));
        let mut no_resume = init("1.5.25");
        no_resume["agentCapabilities"]["sessionCapabilities"] = json!({"load": {}});
        assert_eq!(check(&no_resume), Err(GateError::NoResume));
        assert_eq!(
            GateError::TooOld(Some("1.4.0".into())).to_string(),
            "agy 1.4.0 is too old; chasm needs 1.5.5 or later"
        );
    }
}
