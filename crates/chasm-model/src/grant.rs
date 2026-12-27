//! What allowing a request for the session grants, in words: how much, and
//! for how long. Every place that offers, records or lists such a grant
//! takes its words from here.
//!
//! A rule is in Claude Code's syntax and matched by it:
//!
//! - `git *` and `git:*` both match `git` alone or with any arguments, and
//!   not `gitk`. Any other `*` in a command's rule stands for anything.
//! - Each part of a command joined with `&&`, `;` or a pipe needs a rule of
//!   its own, unless Claude Code allows it anyway.
//! - Claude Code holds a session's rules in memory. chasm records them and
//!   starts each later run with them, so they last as long as the session.
//!
//! Codex keys a grant by the exact command and its folder, by the files a
//! patch changes, or by a host. It too holds them in memory, for one thread:
//! they are gone once its process ends or a clear starts another thread.

use serde_json::Value;

use crate::{AlwaysOffer, PermissionRule, Request, Resolution};

/// The action that allows a request, and what its grant covers, for the
/// session.
pub const ALLOW_FOR_SESSION: &str = "Allow for session";
/// [`ALLOW_FOR_SESSION`], done.
pub const ALLOWED_FOR_SESSION: &str = "Allowed for session";
/// How long rules chasm gives each run of the session last.
pub const FOR_SESSION: &str = "for the rest of this session, even after it stops and resumes";
/// How long Codex keeps what it allows for its session.
pub const UNTIL_CODEX_RESTARTS: &str = "until Codex restarts or its context is cleared";
/// Codex's decision that allows calls like one for its session, as the
/// [`AlwaysOffer::Option`] of its approvals names it.
pub const CODEX_ACCEPT_FOR_SESSION: &str = "acceptForSession";

/// The longest a command or path is in a grant's name, in characters.
const NAME_CHARS: usize = 40;
/// The longest one is in a grant's words.
const WORDS_CHARS: usize = 80;

/// One thing a session grant covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// It in short, for a label. Only a grant of everything that starts
    /// with the name ends in `…`: a long name is cut in its middle.
    pub name: String,
    /// It in words that go on a sentence.
    pub words: String,
}

/// What allowing a request for the session grants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionGrant {
    /// Never empty.
    pub grants: Vec<Grant>,
    /// How long they last; `None` for an answer the agent doesn't keep.
    pub lasts: Option<&'static str>,
    /// Whether the names are commands, paths and tools, rather than words
    /// for what the request itself shows.
    pub code: bool,
}

impl SessionGrant {
    /// What `req` offers to allow for the session. `None` if it offers
    /// nothing, or an option in the agent's own words, whose reach and
    /// duration only the agent knows.
    pub fn offered(req: &Request) -> Option<Self> {
        let Request::Approval {
            tool,
            input,
            always,
            ..
        } = req
        else {
            return None;
        };
        match always.as_ref()? {
            AlwaysOffer::Rules { rules } => Self::of(rules),
            AlwaysOffer::Option { option_id, .. } if option_id == CODEX_ACCEPT_FOR_SESSION => {
                Some(codex(tool, input))
            }
            AlwaysOffer::Option { .. } => None,
        }
    }

    /// What the answer `how` to `req` allowed for the session.
    pub fn answered(req: &Request, how: &Resolution) -> Option<Self> {
        let Resolution::Approved {
            always: true,
            rules,
            ..
        } = how
        else {
            return None;
        };
        Self::of(rules)
            .or_else(|| Self::offered(req))
            .filter(|grant| grant.lasts.is_some())
    }

    /// What `rules` the session keeps allow; `None` for no rules.
    pub fn of(rules: &[PermissionRule]) -> Option<Self> {
        (!rules.is_empty()).then(|| Self {
            grants: rules.iter().map(grant).collect(),
            lasts: Some(FOR_SESSION),
            code: true,
        })
    }

    /// The grants' names in a line.
    pub fn names(&self) -> String {
        let names: Vec<_> = self.grants.iter().map(|g| g.name.as_str()).collect();
        names.join(", ")
    }

    /// Each grant's words on a line, then how long they last.
    pub fn tip(&self) -> String {
        (self.grants.iter().map(|g| g.words.as_str()))
            .chain(self.lasts)
            .map(sentence)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The grants' words and how long they last, to go on a sentence.
    pub fn clause(&self) -> String {
        let words: Vec<_> = self.grants.iter().map(|g| g.words.as_str()).collect();
        let words = words.join("; ");
        match self.lasts {
            Some(lasts) => format!("{words}, {lasts}"),
            None => words,
        }
    }
}

/// `words` with a capital first letter.
fn sentence(words: &str) -> String {
    let mut chars = words.chars();
    (chars.next()).map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// What Codex keeps for its session once `tool`'s request with `input` is
/// allowed for it.
fn codex(tool: &str, input: &Value) -> SessionGrant {
    let (name, words, lasts) = match tool {
        "Network" => {
            let host = input["host"].as_str().unwrap_or("this host");
            (
                format!("connections to {}", cut(host, NAME_CHARS)),
                format!(
                    "connections to “{}” with the same protocol and port",
                    cut(host, WORDS_CHARS)
                ),
                true,
            )
        }
        "Shell" => (
            "this command".to_owned(),
            "this exact command in the same folder, with the same permissions".to_owned(),
            true,
        ),
        "Bash" => (
            "this command".to_owned(),
            "this exact command in the same folder".to_owned(),
            true,
        ),
        // Codex gives a patch's request a reason when it retries one its
        // sandbox stopped, and keeps no answer to that.
        _ if input["reason"].is_string() => (
            "this change".to_owned(),
            "this change only: Codex asks again for the same files".to_owned(),
            false,
        ),
        _ => (
            "these files".to_owned(),
            "any change to the same files".to_owned(),
            true,
        ),
    };
    SessionGrant {
        grants: vec![Grant { name, words }],
        lasts: lasts.then_some(UNTIL_CODEX_RESTARTS),
        code: false,
    }
}

fn grant(rule: &PermissionRule) -> Grant {
    let tool = rule.tool.as_str();
    let (name, words) = match (tool, rule.content.as_deref()) {
        ("Bash" | "PowerShell", None) => ("any command".into(), "any command at all".into()),
        (_, None) => {
            let title = mcp_title(tool).unwrap_or_else(|| tool.to_owned());
            (
                format!("any {title}"),
                format!("every use of {title}, whatever its input"),
            )
        }
        ("Bash" | "PowerShell", Some(content)) => command(content),
        ("Read", Some(content)) => files("read", "reading", content),
        // Claude Code lets an agent read what it may edit.
        ("Edit", Some(content)) => files("edit", "editing or reading", content),
        ("WebFetch", Some(content)) if content.starts_with("domain:") => {
            let domain = &content["domain:".len()..];
            (
                format!("fetch {}", cut(domain, NAME_CHARS)),
                format!("fetching any page on “{}”", cut(domain, WORDS_CHARS)),
            )
        }
        ("Skill", Some(content)) => match content.strip_suffix(":*") {
            Some(skill) => (
                format!("skill {} …", cut(skill, NAME_CHARS)),
                format!(
                    "the skill “{0}” and any whose name starts with “{0}:”",
                    cut(skill, WORDS_CHARS)
                ),
            ),
            None => (
                format!("skill {}", cut(content, NAME_CHARS)),
                format!("the skill “{}”", cut(content, WORDS_CHARS)),
            ),
        },
        (_, Some(content)) => (
            format!("{tool}({})", cut(content, NAME_CHARS)),
            format!("uses of {tool} matching “{}”", cut(content, WORDS_CHARS)),
        ),
    };
    Grant { name, words }
}

/// The name and words of a rule for commands.
fn command(content: &str) -> (String, String) {
    let content = content.trim();
    let stars = unescaped(content, &['*']);
    let prefix = (content.strip_suffix(":*"))
        .or_else(|| content.strip_suffix(" *").filter(|_| stars == 1))
        .map(str::trim_end)
        .filter(|prefix| !prefix.is_empty());
    if let Some(prefix) = prefix {
        let word = match prefix.contains(char::is_whitespace) {
            true => "words",
            false => "word",
        };
        return (
            format!("{} …", cut(prefix, NAME_CHARS)),
            format!(
                "any command starting with the {word} “{}”",
                cut(prefix, WORDS_CHARS)
            ),
        );
    }
    let (name, words) = (cut(content, NAME_CHARS), cut(content, WORDS_CHARS));
    match stars {
        0 => (name, format!("the exact command “{words}”")),
        _ => (
            format!("matching {name}"),
            format!("any command matching “{words}”, where * stands for anything"),
        ),
    }
}

/// The name and words of a rule for the files at `content`, a gitignore
/// pattern that is absolute after two slashes: to `verb` them, `doing` so.
fn files(verb: &str, doing: &str, content: &str) -> (String, String) {
    let path = match content.strip_prefix("//") {
        Some(rest) => format!("/{rest}"),
        None => content.to_owned(),
    };
    let globs = &['*', '?', '['];
    let folder = path
        .strip_suffix("/**")
        .filter(|folder| unescaped(folder, globs) == 0);
    if let Some(folder) = folder {
        let folder = unescape(folder);
        let shown = match folder.as_str() {
            "" => "/",
            folder => folder,
        };
        return (
            format!("{verb} {}/…", cut(&folder, NAME_CHARS)),
            format!("{doing} any file in “{}”", cut(shown, WORDS_CHARS)),
        );
    }
    if unescaped(&path, globs) > 0 {
        return (
            format!("{verb} matching {}", cut(&path, NAME_CHARS)),
            format!("{doing} files matching “{}”", cut(&path, WORDS_CHARS)),
        );
    }
    let path = unescape(&path);
    (
        format!("{verb} {}", cut(&path, NAME_CHARS)),
        format!("{doing} “{}”", cut(&path, WORDS_CHARS)),
    )
}

/// How many of `chars` are in `text` with no backslash escaping them.
fn unescaped(text: &str, chars: &[char]) -> usize {
    let mut escaped = false;
    text.chars()
        .filter(|c| {
            let counts = !escaped && chars.contains(c);
            escaped = *c == '\\' && !escaped;
            counts
        })
        .count()
}

/// `path` without the backslashes that escape its characters.
fn unescape(path: &str) -> String {
    let mut chars = path.chars();
    let mut out = String::with_capacity(path.len());
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => chars.next().unwrap_or(c),
            c => c,
        });
    }
    out
}

/// `text` on a line, cut in its middle to at most `max` characters.
fn cut(text: &str, max: usize) -> String {
    let chars: Vec<char> = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.len() <= max {
        return chars.into_iter().collect();
    }
    let tail = (max - 1) / 2;
    let head = max - 1 - tail;
    (chars[..head].iter())
        .chain(&['…'])
        .chain(&chars[chars.len() - tail..])
        .collect()
}

/// The server and tool an MCP tool `name` names, in words, as "github ·
/// list issues": Claude's and Codex's `mcp__<server>__<tool>`, or agy's and
/// Pi's `mcp_<tool>`, which may run the server into the tool. `None` for a
/// tool not from MCP.
pub fn mcp_title(name: &str) -> Option<String> {
    let words = |s: &str| s.replace(['_', '-'], " ").trim().to_owned();
    if let Some(rest) = name.strip_prefix("mcp__") {
        let (server, tool) = rest.split_once("__")?;
        // Claude names a claude.ai connector's server `claude_ai_<name>`.
        let server = server.strip_prefix("claude_ai_").unwrap_or(server);
        let (server, tool) = (words(server), words(tool));
        return (!server.is_empty() && !tool.is_empty()).then(|| format!("{server} · {tool}"));
    }
    let tool = words(name.strip_prefix("mcp_")?);
    (!tool.is_empty()).then_some(tool)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn rule(tool: &str, content: Option<&str>) -> PermissionRule {
        PermissionRule {
            tool: tool.into(),
            content: content.map(Into::into),
        }
    }

    fn asks(tool: &str, input: Value, always: Option<AlwaysOffer>) -> Request {
        Request::Approval {
            tool: tool.into(),
            input,
            item: None,
            always,
            options: None,
            subagent: None,
            flagged: None,
        }
    }

    fn option(option_id: &str) -> Option<AlwaysOffer> {
        Some(AlwaysOffer::Option {
            option_id: option_id.into(),
            label: "Allow for this session".into(),
            warning: None,
        })
    }

    #[test]
    fn a_rule_says_what_it_covers() {
        let cases = [
            // Commands: exact, starting with, and matching.
            (
                "Bash",
                Some("git status"),
                "git status",
                "the exact command “git status”",
            ),
            (
                "Bash",
                Some("git *"),
                "git …",
                "any command starting with the word “git”",
            ),
            (
                "Bash",
                Some("git:*"),
                "git …",
                "any command starting with the word “git”",
            ),
            (
                "Bash",
                Some("cargo test *"),
                "cargo test …",
                "any command starting with the words “cargo test”",
            ),
            (
                "Bash",
                Some("rm *.txt"),
                "matching rm *.txt",
                "any command matching “rm *.txt”, where * stands for anything",
            ),
            (
                "Bash",
                Some("cp * b *"),
                "matching cp * b *",
                "any command matching “cp * b *”, where * stands for anything",
            ),
            (
                "Bash",
                Some(r#"python3 -c "print('a', \"b\")""#),
                r#"python3 -c "print('a', \"b\")""#,
                r#"the exact command “python3 -c "print('a', \"b\")"”"#,
            ),
            (
                "Bash",
                Some(r"echo \*"),
                r"echo \*",
                r"the exact command “echo \*”",
            ),
            ("Bash", Some("a\nb"), "a b", "the exact command “a b”"),
            // Whole tools.
            ("Bash", None, "any command", "any command at all"),
            (
                "WebSearch",
                None,
                "any WebSearch",
                "every use of WebSearch, whatever its input",
            ),
            (
                "mcp__claude_ai_github__list_issues",
                None,
                "any github · list issues",
                "every use of github · list issues, whatever its input",
            ),
            // Files.
            (
                "Read",
                Some("//private/tmp/**"),
                "read /private/tmp/…",
                "reading any file in “/private/tmp”",
            ),
            (
                "Read",
                Some(r"//w/a\[1\]/**"),
                "read /w/a[1]/…",
                "reading any file in “/w/a[1]”",
            ),
            ("Read", Some("//**"), "read /…", "reading any file in “/”"),
            (
                "Edit",
                Some("~/notes/**"),
                "edit ~/notes/…",
                "editing or reading any file in “~/notes”",
            ),
            (
                "Edit",
                Some("//w/a.rs"),
                "edit /w/a.rs",
                "editing or reading “/w/a.rs”",
            ),
            (
                "Read",
                Some("src/*.rs"),
                "read matching src/*.rs",
                "reading files matching “src/*.rs”",
            ),
            // The rest.
            (
                "WebFetch",
                Some("domain:example.com"),
                "fetch example.com",
                "fetching any page on “example.com”",
            ),
            ("Skill", Some("docs"), "skill docs", "the skill “docs”"),
            (
                "Skill",
                Some("docs:*"),
                "skill docs …",
                "the skill “docs” and any whose name starts with “docs:”",
            ),
            ("Other", Some("x"), "Other(x)", "uses of Other matching “x”"),
        ];
        for (tool, content, name, words) in cases {
            let said = grant(&rule(tool, content));
            assert_eq!((said.name.as_str(), said.words.as_str()), (name, words));
        }
    }

    #[test]
    fn a_long_rule_still_says_whether_it_is_a_prefix() {
        let long = format!("tool {}end", "é".repeat(400));
        let exact = grant(&rule("Bash", Some(&long)));
        assert_eq!(exact.name.chars().count(), NAME_CHARS);
        assert!(exact.name.ends_with("end"), "{}", exact.name);
        assert!(exact.words.starts_with("the exact command “tool é"));
        let prefix = grant(&rule("Bash", Some(&format!("{long} *"))));
        assert_eq!(prefix.name, format!("{} …", exact.name));
        let folder = grant(&rule("Read", Some(&format!("//{long}/**"))));
        assert!(folder.name.ends_with("end/…"), "{}", folder.name);
    }

    #[test]
    fn several_rules_are_each_named_and_last_as_long_as_the_session() {
        let rules = vec![
            rule("Bash", Some("git tag *")),
            rule("Bash", Some("touch")),
            rule("Read", None),
        ];
        let req = asks("Bash", json!({}), Some(AlwaysOffer::Rules { rules }));
        let grant = SessionGrant::offered(&req).unwrap();
        assert_eq!(grant.names(), "git tag …, touch, any Read");
        assert_eq!(
            grant.tip(),
            "Any command starting with the words “git tag”\n\
             The exact command “touch”\n\
             Every use of Read, whatever its input\n\
             For the rest of this session, even after it stops and resumes"
        );
        assert_eq!(
            grant.clause(),
            "any command starting with the words “git tag”; the exact command “touch”; every \
             use of Read, whatever its input, for the rest of this session, even after it stops \
             and resumes"
        );
        assert_eq!(SessionGrant::of(&[]), None);
    }

    #[test]
    fn codex_s_grant_is_for_what_the_request_shows() {
        let offered = |tool: &str, input: Value| {
            let req = asks(tool, input, option(CODEX_ACCEPT_FOR_SESSION));
            let grant = SessionGrant::offered(&req).unwrap();
            assert!(!grant.code);
            (grant.names(), grant.tip())
        };
        let until = "Until Codex restarts or its context is cleared";
        assert_eq!(
            offered("Bash", json!({"command": "ls", "reason": "why"})),
            (
                "this command".to_owned(),
                format!("This exact command in the same folder\n{until}")
            )
        );
        assert_eq!(
            offered("Network", json!({"host": "example.com"})),
            (
                "connections to example.com".to_owned(),
                format!("Connections to “example.com” with the same protocol and port\n{until}")
            )
        );
        assert_eq!(
            offered("Write", json!({"file_path": "/w/a"})),
            (
                "these files".to_owned(),
                format!("Any change to the same files\n{until}")
            )
        );
        assert_eq!(
            offered("Write", json!({"file_path": "/w/a", "reason": "retry"})),
            (
                "this change".to_owned(),
                "This change only: Codex asks again for the same files".to_owned()
            )
        );
    }

    #[test]
    fn an_answer_says_what_it_added_rather_than_what_was_offered() {
        let approved = |always, rules| Resolution::Approved {
            action: None,
            always,
            rules,
            mode: None,
        };
        let offer = AlwaysOffer::Rules {
            rules: vec![rule("Bash", Some("ls"))],
        };
        let req = asks("Bash", json!({}), Some(offer));
        let names = |req: &Request, how: &Resolution| {
            SessionGrant::answered(req, how).map(|grant| grant.names())
        };
        let added = approved(true, vec![rule("Bash", Some("git *"))]);
        assert_eq!(names(&req, &added).as_deref(), Some("git …"));
        assert_eq!(names(&req, &approved(true, vec![])).as_deref(), Some("ls"));
        assert_eq!(names(&req, &approved(false, vec![])), None);
        // An answer Codex doesn't keep, and an agent's own option.
        let retried = asks(
            "Edit",
            json!({"reason": "retry"}),
            option(CODEX_ACCEPT_FOR_SESSION),
        );
        assert_eq!(names(&retried, &approved(true, vec![])), None);
        let own = asks("Bash", json!({}), option("allow_always"));
        assert_eq!(names(&own, &approved(true, vec![])), None);
    }
}
