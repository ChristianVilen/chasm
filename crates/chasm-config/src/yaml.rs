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

/// Parses a YAML mapping's top-level scalar fields into a `BTreeMap<String, String>`.
/// Non-scalar values, null scalars, non-mapping documents, and malformed YAML
/// return an empty map (or skip non-scalar entries).
pub fn flat_mapping(text: &str) -> BTreeMap<String, String> {
    let Ok((
        Some(Node {
            kind: Kind::Map(entries),
            ..
        }),
        _,
    )) = parse(text)
    else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for entry in entries {
        if entry.value.is_null() {
            continue;
        }
        if let Kind::Scalar { text, .. } = entry.value.kind {
            out.insert(entry.key, text);
        }
    }
    out
}

/// The first document of `text`, `None` if it has none. Later documents
/// are not read; the bool says whether there were any.
pub(crate) fn parse(text: &str) -> Result<(Option<Node>, bool), SyntaxError> {
    let mut reader = Reader {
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
    events: Parser<'a, saphyr_parser::StrInput<'a>>,
    anchors: HashMap<usize, Node>,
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

    fn node(&mut self, event: Event<'a>, span: Span) -> Result<Node, SyntaxError> {
        let line = line(span.start.line());
        let (node, anchor) = match event {
            Event::Scalar(text, style, anchor, _) => (
                Node {
                    line,
                    kind: Kind::Scalar {
                        text: text.into_owned(),
                        plain: style == ScalarStyle::Plain,
                    },
                },
                anchor,
            ),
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
                let mut node = self.anchors.get(&id).cloned().ok_or(SyntaxError {
                    line: Some(line),
                    message: "an alias to an unknown anchor".to_owned(),
                })?;
                node.line = line;
                return Ok(node);
            }
            event => return Err(unexpected(&event, span)),
        };
        if anchor != 0 {
            self.anchors.insert(anchor, node.clone());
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
