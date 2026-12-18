//! A YAML document read into a tree of nodes that remember their lines, so
//! a problem with a value can name the line it is on.

use std::collections::{BTreeMap, HashMap};

use saphyr_parser::{Event, Parser, ScalarStyle, ScanError, Span};

/// A node and the line it starts on, from 1.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Node {
    pub line: u32,
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Kind {
    /// A scalar's text; `plain` unless it was quoted or a block scalar.
    Scalar {
        text: String,
        plain: bool,
    },
    Seq(Vec<Node>),
    Map(Vec<Entry>),
}

/// A mapping's entry, its scalar key on `line`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub key: String,
    pub line: u32,
    pub value: Node,
}

impl Node {
    /// A plain `~`, `null` or nothing, which YAML reads as no value.
    pub fn is_null(&self) -> bool {
        matches!(&self.kind, Kind::Scalar { text, plain: true }
            if matches!(text.as_str(), "" | "~" | "null" | "Null" | "NULL"))
    }

    pub fn kind_name(&self) -> &'static str {
        match &self.kind {
            Kind::Scalar { .. } => "a scalar",
            Kind::Seq(_) => "a list",
            Kind::Map(_) => "a mapping",
        }
    }
}

/// A syntax error and its line.
#[derive(Debug, PartialEq)]
pub(crate) struct SyntaxError {
    pub line: Option<u32>,
    pub message: String,
}

impl From<ScanError> for SyntaxError {
    fn from(e: ScanError) -> Self {
        Self {
            line: Some(line(e.marker().line())),
            message: e.info().to_owned(),
        }
    }
}

/// Maximum nesting depth allowed when streaming untrusted flat YAML mappings.
const MAX_FLAT_DEPTH: usize = 32;
/// Maximum parser events allowed when streaming untrusted flat YAML mappings.
const MAX_FLAT_EVENTS: usize = 4096;

enum FlatError {
    /// Rejects aliases, excessive nesting, or event-count exhaustion without
    /// falling back.
    Rejected,
    /// A YAML scan error; callers fall back to a line-level `key: value` pass.
    Scan,
}

fn is_plain_null(text: &str, style: ScalarStyle) -> bool {
    style == ScalarStyle::Plain && matches!(text, "" | "~" | "null" | "Null" | "NULL")
}

/// Parses a YAML mapping's top-level scalar fields (and flat scalar sequences
/// like `argument-hint: [filename]`) into a `BTreeMap<String, String>`.
///
/// Streams `saphyr_parser::Parser` events iteratively with explicit depth and
/// event caps and rejects all YAML aliases, so untrusted frontmatter cannot
/// trigger alias expansion or deep recursion. On YAML scan errors, falls back
/// to a line-level `key: value` pass so a single unquoted `:` or `>` does not
/// wipe sibling fields such as `user-invocable: false`.
pub fn flat_mapping(text: &str) -> BTreeMap<String, String> {
    match stream_flat_mapping(text) {
        Ok(map) => map,
        Err(FlatError::Rejected) => BTreeMap::new(),
        Err(FlatError::Scan) => fallback_flat_mapping(text),
    }
}

fn next_flat_event<'a>(
    parser: &mut Parser<'a, saphyr_parser::StrInput<'a>>,
    events_seen: &mut usize,
) -> Result<Option<Event<'a>>, FlatError> {
    *events_seen += 1;
    if *events_seen > MAX_FLAT_EVENTS {
        return Err(FlatError::Rejected);
    }
    match parser.next() {
        Some(Ok((event, _))) => Ok(Some(event)),
        Some(Err(_)) => Err(FlatError::Scan),
        None => Ok(None),
    }
}

fn stream_flat_mapping(text: &str) -> Result<BTreeMap<String, String>, FlatError> {
    let mut parser = Parser::new_from_str(text);
    let mut events_seen = 0usize;

    loop {
        match next_flat_event(&mut parser, &mut events_seen)? {
            Some(Event::StreamStart | Event::Nothing) => {}
            Some(Event::DocumentStart(_)) => break,
            Some(Event::StreamEnd) | None => return Ok(BTreeMap::new()),
            Some(_) => return Ok(BTreeMap::new()),
        }
    }

    match next_flat_event(&mut parser, &mut events_seen)? {
        Some(Event::MappingStart(_, _)) => {}
        Some(Event::Alias(_)) => return Err(FlatError::Rejected),
        _ => return Ok(BTreeMap::new()),
    }

    let mut out = BTreeMap::new();
    loop {
        let key = match next_flat_event(&mut parser, &mut events_seen)? {
            Some(Event::MappingEnd) => return Ok(out),
            Some(Event::Alias(_)) => return Err(FlatError::Rejected),
            Some(Event::Scalar(text, _, _, _)) => Some(text.into_owned()),
            Some(Event::SequenceStart(_, _) | Event::MappingStart(_, _)) => {
                skip_nested(&mut parser, &mut events_seen)?;
                None
            }
            _ => return Ok(BTreeMap::new()),
        };

        match next_flat_event(&mut parser, &mut events_seen)? {
            Some(Event::Alias(_)) => return Err(FlatError::Rejected),
            Some(Event::Scalar(text, style, _, _)) => {
                if let Some(key) = key
                    && !is_plain_null(text.as_ref(), style)
                {
                    out.insert(key, text.into_owned());
                }
            }
            Some(Event::SequenceStart(_, _)) => {
                if let Some(formatted) = read_flat_sequence(&mut parser, &mut events_seen)?
                    && let Some(key) = key
                {
                    out.insert(key, formatted);
                }
            }
            Some(Event::MappingStart(_, _)) => {
                skip_nested(&mut parser, &mut events_seen)?;
            }
            _ => return Ok(BTreeMap::new()),
        }
    }
}

/// Reads a sequence at depth 2. If it consists solely of non-empty scalar
/// items, returns them formatted as `[a, b]`; if it contains nested
/// collections, skips the rest of the sequence and returns `Ok(None)`.
fn read_flat_sequence(
    parser: &mut Parser<'_, saphyr_parser::StrInput<'_>>,
    events_seen: &mut usize,
) -> Result<Option<String>, FlatError> {
    let mut items = Vec::new();
    let mut flat = true;
    let mut depth = 2usize;
    while depth > 1 {
        *events_seen += 1;
        if *events_seen > MAX_FLAT_EVENTS {
            return Err(FlatError::Rejected);
        }
        let event = match parser.next() {
            Some(Ok((event, _))) => event,
            Some(Err(_)) => return Err(FlatError::Scan),
            None => return Err(FlatError::Scan),
        };
        match event {
            Event::Alias(_) => return Err(FlatError::Rejected),
            Event::SequenceStart(_, _) | Event::MappingStart(_, _) => {
                flat = false;
                depth += 1;
                if depth > MAX_FLAT_DEPTH {
                    return Err(FlatError::Rejected);
                }
            }
            Event::SequenceEnd | Event::MappingEnd => {
                depth -= 1;
            }
            Event::Scalar(text, style, _, _) if depth == 2 && flat => {
                if !is_plain_null(text.as_ref(), style) {
                    items.push(text.into_owned());
                }
            }
            Event::StreamEnd | Event::DocumentEnd => return Err(FlatError::Scan),
            _ => {}
        }
    }
    if flat && !items.is_empty() {
        Ok(Some(format!("[{}]", items.join(", "))))
    } else {
        Ok(None)
    }
}

/// Skips a nested mapping or sequence starting at depth 2, enforcing
/// [`MAX_FLAT_DEPTH`], [`MAX_FLAT_EVENTS`], and alias rejection.
fn skip_nested(
    parser: &mut Parser<'_, saphyr_parser::StrInput<'_>>,
    events_seen: &mut usize,
) -> Result<(), FlatError> {
    let mut depth = 2usize;
    while depth > 1 {
        *events_seen += 1;
        if *events_seen > MAX_FLAT_EVENTS {
            return Err(FlatError::Rejected);
        }
        let event = match parser.next() {
            Some(Ok((event, _))) => event,
            Some(Err(_)) => return Err(FlatError::Scan),
            None => return Err(FlatError::Scan),
        };
        match event {
            Event::Alias(_) => return Err(FlatError::Rejected),
            Event::SequenceStart(_, _) | Event::MappingStart(_, _) => {
                depth += 1;
                if depth > MAX_FLAT_DEPTH {
                    return Err(FlatError::Rejected);
                }
            }
            Event::SequenceEnd | Event::MappingEnd => {
                depth -= 1;
            }
            Event::StreamEnd | Event::DocumentEnd => return Err(FlatError::Scan),
            _ => {}
        }
    }
    Ok(())
}

/// Line-level fallback used when frontmatter has a YAML scan error (for
/// example an unquoted `:` or `>`). Reads top-level `key: value` lines so
/// sibling fields such as `user-invocable: false` are preserved.
fn fallback_flat_mapping(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if line.is_empty()
            || line.starts_with(char::is_whitespace)
            || line.trim_start().starts_with('#')
        {
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        if key.is_empty()
            || key.chars().any(char::is_whitespace)
            || !key
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        let val = raw_val.trim();
        if let Some(parsed) = parse_fallback_value(val) {
            out.insert(key.to_owned(), parsed);
        }
    }
    out
}

fn parse_fallback_value(val: &str) -> Option<String> {
    if val.is_empty() {
        return None;
    }
    if let Some(rest) = val.strip_prefix('\'') {
        let mut out = String::new();
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    return Some(out);
                }
            } else {
                out.push(c);
            }
        }
        return Some(out);
    }
    if let Some(rest) = val.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => out.push(other),
                    None => break,
                },
                '"' => return Some(out),
                other => out.push(other),
            }
        }
        return Some(out);
    }
    let stripped = strip_inline_comment(val).trim();
    if matches!(stripped, "" | "~" | "null" | "Null" | "NULL") {
        return None;
    }
    Some(stripped.to_owned())
}

fn strip_inline_comment(val: &str) -> &str {
    let bytes = val.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'#' && i > 0 && bytes[i - 1].is_ascii_whitespace() {
            return &val[..i];
        }
    }
    val
}

/// Preflight a diagnostic parse without constructing or cloning subtrees.
/// Charge scalar bytes and a fixed cost per node, including each copy made
/// for an anchor or alias. Let the normal parser report syntax errors.
pub fn within_diagnostic_limits(text: &str) -> bool {
    let mut anchors = HashMap::new();
    let mut stack = Vec::new();
    let mut total = 0;
    for event in Parser::new_from_str(text) {
        let Ok((event, _)) = event else { break };
        let (anchor, cost, depth) = match event {
            Event::DocumentEnd => break,
            Event::MappingStart(id, _) | Event::SequenceStart(id, _) => {
                if stack.len() >= MAX_DEPTH {
                    return false;
                }
                stack.push((id, 128usize, 1usize));
                total += 128;
                if total > MAX_COST {
                    return false;
                }
                continue;
            }
            Event::MappingEnd | Event::SequenceEnd => {
                let Some(node) = stack.pop() else { break };
                node
            }
            Event::Scalar(text, _, id, _) => {
                total += 128 + text.len();
                (id, 128 + text.len(), 1)
            }
            Event::Alias(id) => {
                let Some(&(cost, depth)) = anchors.get(&id) else {
                    break;
                };
                total += cost;
                (0, cost, depth)
            }
            _ => continue,
        };
        if anchor != 0 {
            total += cost;
            anchors.insert(anchor, (cost, depth));
        }
        if total > MAX_COST || stack.len() + depth > MAX_DEPTH {
            return false;
        }
        if let Some((_, parent_cost, parent_depth)) = stack.last_mut() {
            *parent_cost += cost;
            *parent_depth = (*parent_depth).max(depth + 1);
        }
    }
    true
}

/// The first document of `text`, `None` if it has none. Later documents
/// are not read; the bool says whether there were any.
pub(crate) fn parse(text: &str) -> Result<(Option<Node>, bool), SyntaxError> {
    parse_document(text, false)
}

pub(crate) fn parse_project(text: &str) -> Result<(Option<Node>, bool), SyntaxError> {
    parse_document(text, true)
}

fn parse_document(text: &str, project: bool) -> Result<(Option<Node>, bool), SyntaxError> {
    let mut reader = Reader {
        project,
        depth: 0,
        nodes: 0,
        cost: 0,
        events: Parser::new_from_str(text),
        anchors: HashMap::new(),
    };
    loop {
        match reader.next()? {
            (Event::StreamStart | Event::Nothing, _) => {}
            (Event::StreamEnd, _) => return Ok((None, false)),
            (Event::DocumentStart(_), _) => break,
            (event, span) => return Err(unexpected(&event, span)),
        }
    }
    let (event, span) = reader.next()?;
    let root = reader.node(event, span)?;
    let more = loop {
        match reader.next()? {
            (Event::DocumentEnd | Event::Nothing, _) => {}
            (Event::DocumentStart(_), _) => break true,
            _ => break false,
        }
    };
    Ok((Some(root), more))
}

struct Reader<'a> {
    project: bool,
    depth: usize,
    nodes: usize,
    /// What the nodes read so far cost, outside project files: a fixed
    /// amount each, their scalars' bytes, and each alias's copy.
    cost: usize,
    events: Parser<'a, saphyr_parser::StrInput<'a>>,
    /// Each anchored node with its cost and its height.
    anchors: HashMap<usize, (Node, usize, usize)>,
}

const NODE_COST: usize = 128;
const MAX_COST: usize = 4 * 1024 * 1024;
const MAX_DEPTH: usize = 32;

fn height(node: &Node) -> usize {
    1 + match &node.kind {
        Kind::Scalar { .. } => 0,
        Kind::Seq(items) => items.iter().map(height).max().unwrap_or(0),
        Kind::Map(entries) => entries.iter().map(|e| height(&e.value)).max().unwrap_or(0),
    }
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<(Event<'a>, Span), SyntaxError> {
        match self.events.next() {
            Some(Ok(event)) => Ok(event),
            Some(Err(e)) => Err(e.into()),
            None => Err(SyntaxError {
                line: None,
                message: "the document ends early".to_owned(),
            }),
        }
    }

    fn too_big(line: u32) -> SyntaxError {
        SyntaxError {
            line: Some(line),
            message: "the document is too deeply nested or too large".into(),
        }
    }

    fn node(&mut self, event: Event<'a>, span: Span) -> Result<Node, SyntaxError> {
        let line = line(span.start.line());
        let start_cost = self.cost;
        if self.project {
            self.nodes += 1;
            if self.depth >= 16 || self.nodes > 65536 || matches!(event, Event::Alias(_)) {
                return Err(SyntaxError {
                    line: Some(line),
                    message: "use a small, shallow project mapping without YAML aliases".into(),
                });
            }
        } else {
            self.cost += NODE_COST;
            if self.depth >= MAX_DEPTH || self.cost > MAX_COST {
                return Err(Self::too_big(line));
            }
        }
        self.depth += 1;
        let (node, anchor) = match event {
            Event::Scalar(text, style, anchor, _) => {
                self.cost += text.len();
                (
                    Node {
                        line,
                        kind: Kind::Scalar {
                            text: text.into_owned(),
                            plain: style == ScalarStyle::Plain,
                        },
                    },
                    anchor,
                )
            }
            Event::SequenceStart(anchor, _) => {
                let mut items = Vec::new();
                loop {
                    match self.next()? {
                        (Event::SequenceEnd, _) => break,
                        (event, span) => items.push(self.node(event, span)?),
                    }
                }
                (
                    Node {
                        line,
                        kind: Kind::Seq(items),
                    },
                    anchor,
                )
            }
            Event::MappingStart(anchor, _) => {
                let mut entries = Vec::new();
                loop {
                    let (event, span) = self.next()?;
                    if event == Event::MappingEnd {
                        break;
                    }
                    let key = self.node(event, span)?;
                    let Kind::Scalar { text, .. } = key.kind else {
                        return Err(SyntaxError {
                            line: Some(key.line),
                            message: format!("a key must be a scalar, not {}", key.kind_name()),
                        });
                    };
                    let (event, span) = self.next()?;
                    let value = self.node(event, span)?;
                    entries.push(Entry {
                        key: text,
                        line: key.line,
                        value,
                    });
                }
                (
                    Node {
                        line,
                        kind: Kind::Map(entries),
                    },
                    anchor,
                )
            }
            Event::Alias(id) => {
                let (node, cost, node_height) = self.anchors.get(&id).ok_or(SyntaxError {
                    line: Some(line),
                    message: "an alias to an unknown anchor".to_owned(),
                })?;
                self.cost = self.cost.saturating_add(*cost);
                if self.cost > MAX_COST || self.depth - 1 + node_height > MAX_DEPTH {
                    return Err(Self::too_big(line));
                }
                let mut node = node.clone();
                node.line = line;
                self.depth -= 1;
                return Ok(node);
            }
            event => return Err(unexpected(&event, span)),
        };
        self.depth -= 1;
        if !self.project && anchor != 0 {
            let cost = self.cost - start_cost;
            let node_height = height(&node);
            self.anchors
                .insert(anchor, (node.clone(), cost, node_height));
        }
        Ok(node)
    }
}

fn unexpected(event: &Event, span: Span) -> SyntaxError {
    SyntaxError {
        line: Some(line(span.start.line())),
        message: format!("unexpected {event:?}"),
    }
}

fn line(line: usize) -> u32 {
    u32::try_from(line).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_files_reject_deep_nesting_and_alias_bombs() {
        let deep = "a:\n".to_owned()
            + &(1..40)
                .map(|i| format!("{}a:\n", "  ".repeat(i)))
                .collect::<String>();
        assert!(parse(&deep).is_err());
        let mut bomb = String::from("l0: &l0 [x, x, x, x, x, x, x, x, x, x]\n");
        for i in 1..12 {
            let prev = format!("*l{}", i - 1);
            bomb += &format!("l{i}: &l{i} [{}]\n", vec![prev; 10].join(", "));
        }
        assert!(parse(&bomb).is_err());
        assert!(parse("a: &x [1, 2]\nb: *x\n").is_ok());
    }

    fn scalar(line: u32, text: &str) -> Node {
        Node {
            line,
            kind: Kind::Scalar {
                text: text.to_owned(),
                plain: true,
            },
        }
    }

    #[test]
    fn nodes_keep_their_lines() {
        let (root, more) = parse("# a comment\na: 1\nb:\n  c: [x, y]\n").unwrap();
        assert!(!more);
        let Kind::Map(entries) = root.unwrap().kind else {
            panic!()
        };
        assert_eq!(entries[0].key, "a");
        assert_eq!(entries[0].line, 2);
        assert_eq!(entries[0].value, scalar(2, "1"));
        assert_eq!(entries[1].line, 3);
        let Kind::Map(inner) = &entries[1].value.kind else {
            panic!()
        };
        assert_eq!(inner[0].line, 4);
        assert_eq!(
            inner[0].value.kind,
            Kind::Seq(vec![scalar(4, "x"), scalar(4, "y")])
        );
    }

    #[test]
    fn quoted_scalars_are_not_plain() {
        let (root, _) = parse("'~'").unwrap();
        let root = root.unwrap();
        assert!(!root.is_null());
        assert!(parse("~").unwrap().0.unwrap().is_null());
    }

    #[test]
    fn aliases_copy_their_anchor() {
        let (root, _) = parse("a: &x { k: v }\nb: *x\n").unwrap();
        let Kind::Map(entries) = root.unwrap().kind else {
            panic!()
        };
        assert_eq!(entries[0].value.kind, entries[1].value.kind);
        assert_eq!(entries[1].value.line, 2);
    }

    #[test]
    fn syntax_errors_name_their_line() {
        let e = parse("a: 1\nb: [1, 2\nc: 3\n").unwrap_err();
        assert!(e.line.is_some_and(|l| l >= 2), "{e:?}");
    }
}
