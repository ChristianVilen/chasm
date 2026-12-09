//! The MCP stdio servers an agent CLI starts in a session of their own,
//! which the session alone can't tell from its tool calls.
//!
//! Claude, Codex and agy start an MCP server in their own session, so it
//! is their runtime by the session rule. Pi starts each one detached, a
//! direct child leading a session of its own, like the background
//! commands its tools and extensions start. A child is Pi's MCP server
//! when its arguments are those of a stdio server Pi's configuration
//! names: `mcp.json` in Pi's agent directory, and `.pi/mcp.json` in the
//! session's directory if Pi trusts that project. A server that execs into
//! another program no longer shows its configured arguments and stays a
//! command, as does anything else unnamed.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

/// A stdio MCP server as configured: its program and arguments, `~`
/// expanded.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Server {
    pub command: String,
    pub args: Vec<String>,
}

impl Server {
    /// Whether `argv`, a process's arguments, its program first, runs this
    /// server: the program and the arguments as configured, or a script's
    /// interpreter running the program as its script with them.
    pub fn runs(&self, argv: &[String]) -> bool {
        let Some(at) = argv.len().checked_sub(self.args.len() + 1) else {
            return false;
        };
        if argv[at + 1..] != self.args[..] {
            return false;
        }
        // An interpreter's own options come between it and its script.
        if at > MAX_INTERPRETER_ARGS {
            return false;
        }
        let program = &argv[at];
        match self.command.contains('/') {
            true => *program == self.command,
            // Found on PATH: the process names it as given or as found.
            false => *program == self.command || base(program) == self.command,
        }
    }
}

/// The most words an interpreter's line puts before its script: the
/// interpreter, `env` and an option or two.
const MAX_INTERPRETER_ARGS: usize = 3;

fn base(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Pi's configured MCP servers, read again only when a file changed.
#[derive(Default)]
pub(crate) struct PiConfigs {
    files: HashMap<PathBuf, (Stamp, Value)>,
}

/// A file's modification time and length; `None` if it can't be read.
type Stamp = Option<(SystemTime, u64)>;

impl PiConfigs {
    /// The stdio servers a Pi run in `cwd` starts, Pi's own environment
    /// `env` naming its agent directory and home.
    pub fn servers(&mut self, env: &BTreeMap<String, String>, cwd: &Path) -> Vec<Server> {
        let agent = crate::slash::disk::pi_agent_dir(env);
        let home = env.get("HOME").map(PathBuf::from);
        let mut servers = stdio_servers(self.read(&agent.join("mcp.json")), home.as_deref());
        if trusted(self.read(&agent.join("trust.json")), cwd) {
            let project = self.read(&cwd.join(".pi").join("mcp.json"));
            servers.extend(stdio_servers(project, home.as_deref()));
        }
        servers
    }

    /// `path` as JSON, `Null` if it can't be read or parsed.
    fn read(&mut self, path: &Path) -> &Value {
        let stamp = std::fs::metadata(path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        let entry = self
            .files
            .entry(path.to_owned())
            .or_insert((None, Value::Null));
        if entry.0 != stamp {
            entry.0 = stamp;
            entry.1 = std::fs::read_to_string(path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(Value::Null);
        }
        &entry.1
    }
}

/// The servers of an `mcp.json` that run a command: a URL's server is no
/// process.
fn stdio_servers(config: &Value, home: Option<&Path>) -> Vec<Server> {
    let Some(servers) = config.get("mcpServers").and_then(Value::as_object) else {
        return Vec::new();
    };
    let expand = |s: &str| match (s.strip_prefix('~'), home) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{rest}", home.display())
        }
        _ => s.to_owned(),
    };
    (servers.values())
        .filter_map(|server| {
            let command = server.get("command")?.as_str()?;
            let args = (server.get("args").and_then(Value::as_array))
                .map(|a| a.iter().filter_map(Value::as_str).map(expand).collect())
                .unwrap_or_default();
            Some(Server {
                command: expand(command),
                args,
            })
        })
        .collect()
}

/// Whether Pi's `trust.json` trusts the project at `cwd`: the entry for it
/// or its nearest ancestor with one says so.
fn trusted(trust: &Value, cwd: &Path) -> bool {
    let Some(entries) = trust.as_object() else {
        return false;
    };
    let entry = |dir: &Path| {
        let key = dir.to_str()?;
        entries
            .get(key)
            .or_else(|| entries.get(key.trim_end_matches('/')))?
            .as_bool()
    };
    cwd.ancestors().find_map(entry).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn argv(words: &str) -> Vec<String> {
        words.split(' ').map(str::to_owned).collect()
    }

    fn server(command: &str, args: &str) -> Server {
        Server {
            command: command.into(),
            args: args.split_whitespace().map(str::to_owned).collect(),
        }
    }

    #[test]
    fn a_server_runs_as_configured_or_as_its_interpreter_s_script() {
        let node = server("/opt/node/bin/node", "/srv/mcp/index.js");
        assert!(node.runs(&argv("/opt/node/bin/node /srv/mcp/index.js")));
        assert!(!node.runs(&argv("/opt/node/bin/node /srv/mcp/index.js --port 1")));
        assert!(!node.runs(&argv("/opt/node/bin/node /srv/app/index.js")));
        assert!(!node.runs(&argv("node /srv/mcp/index.js")));

        let script = server("/srv/bin/probe-mcp", "--flag x");
        assert!(script.runs(&argv("/bin/sh /srv/bin/probe-mcp --flag x")));
        assert!(script.runs(&argv("/usr/bin/env -S node /srv/bin/probe-mcp --flag x")));
        assert!(!script.runs(&argv("/bin/sh /srv/bin/probe-mcp --flag")));
        assert!(!script.runs(&argv("/srv/bin/probe-mcp")));

        // A program found on PATH is named as given or by its path.
        let tool = server("tool-mcp", "serve");
        assert!(tool.runs(&argv("tool-mcp serve")));
        assert!(tool.runs(&argv("/usr/local/bin/tool-mcp serve")));
        assert!(!tool.runs(&argv("/usr/local/bin/other serve")));
        assert!(!tool.runs(&argv("serve")));
    }

    #[test]
    fn only_command_servers_are_read_with_home_expanded() {
        let config = json!({"mcpServers": {
            "a": {"command": "~/bin/a", "args": ["~/data", "x~/y", 3]},
            "b": {"url": "https://mcp.example.com"},
            "c": {"command": "c"},
        }});
        assert_eq!(
            stdio_servers(&config, Some(Path::new("/home/u"))),
            vec![
                server("/home/u/bin/a", "/home/u/data x~/y"),
                server("c", ""),
            ]
        );
        assert_eq!(stdio_servers(&json!({}), None), Vec::new());
        assert_eq!(
            stdio_servers(&json!({"mcpServers": {"a": {"command": "~/a"}}}), None),
            vec![server("~/a", "")]
        );
    }

    #[test]
    fn the_nearest_trust_entry_decides() {
        let trust = json!({"/code": true, "/code/secret": false});
        assert!(trusted(&trust, Path::new("/code/web")));
        assert!(trusted(&trust, Path::new("/code")));
        assert!(!trusted(&trust, Path::new("/code/secret/app")));
        assert!(!trusted(&trust, Path::new("/elsewhere")));
        assert!(!trusted(&Value::Null, Path::new("/code")));
    }

    #[test]
    fn a_project_s_servers_count_only_when_pi_trusts_it() {
        let root = tempfile::tempdir().unwrap();
        let (agent, home) = (root.path().join("agent"), root.path().join("home"));
        let project = root.path().join("code/web");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::create_dir_all(project.join(".pi")).unwrap();
        let write = |path: PathBuf, v: Value| std::fs::write(path, v.to_string()).unwrap();
        write(
            agent.join("mcp.json"),
            json!({"mcpServers": {"g": {"command": "~/g"}}}),
        );
        write(
            project.join(".pi/mcp.json"),
            json!({"mcpServers": {"p": {"command": "p", "args": ["1"]}}}),
        );
        let env = BTreeMap::from([
            (
                "PI_CODING_AGENT_DIR".to_owned(),
                agent.display().to_string(),
            ),
            ("HOME".to_owned(), home.display().to_string()),
        ]);
        let mut configs = PiConfigs::default();
        let global = server(&format!("{}/g", home.display()), "");
        assert_eq!(configs.servers(&env, &project), vec![global.clone()]);
        write(
            agent.join("trust.json"),
            json!({root.path().join("code").display().to_string(): true}),
        );
        assert_eq!(
            configs.servers(&env, &project),
            vec![global, server("p", "1")]
        );
    }
}
