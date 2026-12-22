//! Syntax highlighting for fenced code, in the token classes editor themes
//! give colors to. Grammars are bat's Sublime syntaxes, bundled by
//! `two-face`. They leave many names in no class, such as most of Rust's
//! types, so [`refine`] classes those by how they are written.

use std::ops::Range;
use std::str::FromStr;
use std::sync::{Arc, OnceLock};

use syntect::highlighting::{
    Color, HighlightState, Highlighter, RangedHighlightIterator, ScopeSelectors, StyleModifier,
    Theme, ThemeItem,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

/// A class of code text. Text in no class has the code block's text
/// color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Token {
    Comment = 1,
    Keyword,
    /// A keyword that brings in or gives out names, such as `use`.
    Import,
    Return,
    /// A keyword that declares or modifies, such as `let` and `pub`.
    Declaration,
    /// A keyword that starts a function, such as `fn`.
    FunctionKeyword,
    /// Symbols such as `+` and `=>`; an operator that is a word is a keyword.
    Operator,
    /// Brackets, separators and terminators.
    Punctuation,
    /// The brackets of tags.
    TagPunctuation,
    String,
    /// An escape or placeholder in a string, and the marks around code in one.
    Escape,
    Regexp,
    /// An escape inside a regular expression, bold.
    RegexpEscape,
    Number,
    /// `true`, `null` and the like.
    Boolean,
    /// Names in capitals.
    Constant,
    Type,
    /// The language's own types, such as `u32` and `string`.
    BuiltinType,
    Function,
    /// Functions the language comes with.
    BuiltinFunction,
    Macro,
    /// A name that nothing tells more about, such as a local variable's.
    Identifier,
    /// A variable the grammar tells from other names, as by its `$`.
    Variable,
    /// `self`, `this` and `super`.
    BuiltinVariable,
    /// A parameter where it is declared, and a command's option.
    Parameter,
    /// A field or member.
    Property,
    /// A key in a data format, and a CSS property.
    Key,
    /// Tag names.
    Tag,
    /// Attributes of tags.
    Attribute,
    /// Annotations and decorators.
    Annotation,
    /// A markup heading, bold.
    Heading,
    ListMarker,
    Bold,
    Italic,
    Inserted,
    Deleted,
    Changed,
    /// A diff's hunk range, bold.
    DiffRange,
    Invalid,
}

impl Token {
    pub const ALL: [Token; 39] = [
        Token::Comment,
        Token::Keyword,
        Token::Import,
        Token::Return,
        Token::Declaration,
        Token::FunctionKeyword,
        Token::Operator,
        Token::Punctuation,
        Token::TagPunctuation,
        Token::String,
        Token::Escape,
        Token::Regexp,
        Token::RegexpEscape,
        Token::Number,
        Token::Boolean,
        Token::Constant,
        Token::Type,
        Token::BuiltinType,
        Token::Function,
        Token::BuiltinFunction,
        Token::Macro,
        Token::Identifier,
        Token::Variable,
        Token::BuiltinVariable,
        Token::Parameter,
        Token::Property,
        Token::Key,
        Token::Tag,
        Token::Attribute,
        Token::Annotation,
        Token::Heading,
        Token::ListMarker,
        Token::Bold,
        Token::Italic,
        Token::Inserted,
        Token::Deleted,
        Token::Changed,
        Token::DiffRange,
        Token::Invalid,
    ];
}

/// The red channel of text no selector names, which [`refine`] may class by
/// how it is written.
const UNNAMED: u8 = 0;
/// That of text a selector makes plain, such as the prose in JSX.
const PLAIN: u8 = u8::MAX;

/// Scope selectors and the class they give, `None` for plain text. A more
/// specific selector wins, then a later one.
const SCOPES: &[(&str, Option<Token>)] = &[
    (
        "comment, punctuation.definition.comment",
        Some(Token::Comment),
    ),
    (
        "constant, entity.name.constant, support.type.builtin.ts, \
         support.type.builtin.tsx",
        Some(Token::Constant),
    ),
    ("constant.language", Some(Token::Boolean)),
    ("constant.numeric, keyword.other.unit", Some(Token::Number)),
    (
        "constant.other.color, constant.other.rgb-value",
        Some(Token::Number),
    ),
    (
        "constant.character.escape, constant.character.entity, \
         constant.other.placeholder",
        Some(Token::Escape),
    ),
    // SQL's grammar has names of tables and columns as constants.
    (
        "constant.other.database-name, constant.other.table-name",
        None,
    ),
    ("keyword", Some(Token::Keyword)),
    ("storage, keyword.declaration", Some(Token::Declaration)),
    (
        "keyword.operator, storage.type.function.arrow",
        Some(Token::Operator),
    ),
    ("keyword.operator.type.annotation", Some(Token::Punctuation)),
    ("storage.modifier.lifetime", Some(Token::Type)),
    ("storage.modifier.package, storage.modifier.import", None),
    (
        "punctuation.separator, punctuation.terminator, punctuation.accessor, \
         punctuation.section, punctuation.definition.block, \
         punctuation.definition.parameters, punctuation.definition.generic, \
         punctuation.definition.typeparameters, punctuation.definition.table, \
         punctuation.definition.key-value, \
         punctuation.definition.array, punctuation.definition.dictionary, \
         meta.brace",
        Some(Token::Punctuation),
    ),
    ("punctuation.definition.tag", Some(Token::TagPunctuation)),
    (
        "entity.name.type, entity.name.class, entity.name.struct, \
         entity.name.enum, entity.name.union, entity.name.trait, \
         entity.name.interface, entity.name.impl, \
         entity.other.inherited-class, support.type, support.class, \
         storage.type.java, storage.type.cs, storage.type.go",
        Some(Token::Type),
    ),
    (
        "support.type.primitive, support.type.python, \
         support.type.builtin.go, storage.type.primitive, storage.type.c",
        Some(Token::BuiltinType),
    ),
    ("storage.type.string.python", Some(Token::Keyword)),
    (
        "entity.name.function, variable.function, support.function",
        Some(Token::Function),
    ),
    (
        "support.function.builtin, support.function.aggregate, \
         source.shell support.function, \
         support.function.misc.css",
        Some(Token::BuiltinFunction),
    ),
    ("support.macro, entity.name.macro", Some(Token::Macro)),
    ("variable", Some(Token::Variable)),
    (
        "variable.other.readwrite.ts, variable.other.readwrite.tsx, \
         variable.other.readwrite.js, variable.other.readwrite.jsx, \
         variable.other.readwrite.alias, variable.other.object, \
         variable.other.constant, variable.other.go, variable.declaration.go",
        None,
    ),
    (
        "variable.other.member, variable.other.property, \
         variable.object.property, meta.object-literal.key, \
         support.variable.property, support.constant.property",
        Some(Token::Property),
    ),
    ("variable.parameter", Some(Token::Parameter)),
    ("variable.language", Some(Token::BuiltinVariable)),
    ("variable.language.star.sql", Some(Token::Operator)),
    (
        "support.type.property-name, meta.property-name",
        Some(Token::Key),
    ),
    ("entity.name.table, entity.name.section", Some(Token::Type)),
    ("entity.name.tag, support.class.component", Some(Token::Tag)),
    (
        "entity.name.tag.toml, entity.name.tag.yaml",
        Some(Token::Key),
    ),
    (
        "variable.annotation, punctuation.definition.annotation, \
         punctuation.decorator, \
         meta.decorator variable.other.readwrite, \
         meta.decorator entity.name.function",
        Some(Token::Annotation),
    ),
    ("entity.other.attribute-name", Some(Token::Attribute)),
    ("string, punctuation.definition.string", Some(Token::String)),
    (
        "meta.mapping.key.json string, \
         meta.mapping.key.json punctuation.definition.string",
        Some(Token::Key),
    ),
    (
        "meta.embedded, meta.template.expression, meta.interpolation, \
         meta.jsx.expression",
        None,
    ),
    (
        "punctuation.definition.template-expression, \
         punctuation.section.interpolation, punctuation.section.embedded",
        Some(Token::Escape),
    ),
    ("source.regexp, string.regexp", Some(Token::Regexp)),
    (
        "string.regexp constant.character.escape, \
         string.regexp constant.other.character-class",
        Some(Token::RegexpEscape),
    ),
    (
        "string.regexp keyword, string.regexp punctuation",
        Some(Token::Regexp),
    ),
    (
        "invalid.broken, invalid.deprecated, invalid.illegal, \
         invalid.unimplemented, message.error",
        Some(Token::Invalid),
    ),
    (
        "punctuation.definition.list.begin.markdown, \
         punctuation.definition.list_item.markdown",
        Some(Token::ListMarker),
    ),
    (
        "markup.heading, markup.heading entity.name, \
         markup.heading punctuation.definition.heading",
        Some(Token::Heading),
    ),
    ("markup.quote", Some(Token::Comment)),
    ("markup.italic", Some(Token::Italic)),
    ("markup.bold", Some(Token::Bold)),
    ("markup.inline.raw, markup.raw", Some(Token::String)),
    (
        "markup.underline.link, constant.other.reference.link, \
         string.other.link",
        Some(Token::Function),
    ),
    (
        "markup.deleted, meta.diff.header.from-file, punctuation.definition.deleted",
        Some(Token::Deleted),
    ),
    (
        "markup.inserted, meta.diff.header.to-file, punctuation.definition.inserted",
        Some(Token::Inserted),
    ),
    (
        "markup.changed, punctuation.definition.changed",
        Some(Token::Changed),
    ),
    ("meta.diff.range", Some(Token::DiffRange)),
    (
        "meta.diff.header, meta.separator, meta.diff.range entity.name, \
         meta.toc-list.diff",
        Some(Token::Comment),
    ),
];

/// Prose between code, whose capitalized words are no types.
const PROSE_CHILDREN: &str = "meta.jsx.children";

/// Fence languages GitHub knows that no grammar lists as a name or
/// extension, and the extension of their grammar.
const ALIASES: &[(&str, &str)] = &[
    ("csharp", "cs"),
    ("docker", "Dockerfile"),
    ("golang", "go"),
    ("shell", "sh"),
    ("zsh", "sh"),
];

/// Rust's primitive type names.
const RUST_PRIMITIVES: &[&str] = &[
    "bool", "char", "str", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16",
    "u32", "u64", "u128", "usize",
];

/// Code longer than this is left plain, as highlighting it would take too
/// long.
pub const MAX_LEN: usize = 100_000;

pub type Tokens = Arc<[(Range<usize>, Token)]>;

/// The classified ranges of `text`, code in the language a fence names, in
/// order. `None` if no grammar is known for `lang`, or `text` is over
/// [`MAX_LEN`]. It takes long enough on a long text that a caller drawing
/// frames runs it on another thread.
pub fn classify(lang: &str, text: &str) -> Option<Tokens> {
    if text.len() > MAX_LEN {
        return None;
    }
    uncached(lang, text).map(Tokens::from)
}

/// Loads the grammars, which takes long enough to hold up the first
/// [`classify`] call when done there instead.
pub fn load() {
    syntaxes();
    theme();
}

fn uncached(lang: &str, text: &str) -> Option<Vec<(Range<usize>, Token)>> {
    let syntaxes = syntaxes();
    let syntax = syntax(syntaxes, lang)?;
    let highlighter = Highlighter::new(theme());
    let mut parse = ParseState::new(syntax);
    let mut state = HighlightState::new(&highlighter, ScopeStack::new());
    let mut out: Vec<(Range<usize>, Token)> = Vec::new();
    let names = Names::of(&syntax.name);
    let mut at = 0;
    let mut push = |range: Range<usize>, token: Token| match out.last_mut() {
        Some((last, last_token)) if *last_token == token && last.end == range.start => {
            last.end = range.end;
        }
        _ => out.push((range, token)),
    };
    for line in LinesWithEndings::from(text) {
        let ops = parse.parse_line(line, syntaxes).ok()?;
        for (style, _, range) in RangedHighlightIterator::new(&mut state, &ops, line, &highlighter)
        {
            let range = at + range.start..at + range.end;
            let red = style.foreground.r;
            match token(red) {
                Some(token) => {
                    let token = names.correct(token, &text[range.clone()]);
                    push(range, token);
                }
                None if red == UNNAMED => names.refine(text, range, &mut push),
                None => {}
            }
        }
        at += line.len();
    }
    Some(out)
}

/// How a language writes its names, which tells what those its grammar has
/// no scope for are.
#[derive(Clone, Copy, PartialEq)]
enum Names {
    Rust,
    /// Types are capitalized, as in Python and TypeScript.
    Capitalized,
    /// What a capital means varies, as in Go and C.
    Cased,
    /// Nothing can be told from a name.
    Unknown,
}

impl Names {
    fn of(syntax: &str) -> Self {
        match syntax {
            "Rust" => Self::Rust,
            "Python" | "TypeScript" | "TypeScriptReact" | "JavaScript" | "JavaScript (Babel)" => {
                Self::Capitalized
            }
            "C" | "C#" | "C++" | "Dart" | "Go" | "Java" | "Kotlin" | "Lua" | "Objective-C"
            | "Ruby" | "Scala" | "Swift" | "Zig" => Self::Cased,
            _ => Self::Unknown,
        }
    }

    /// The class of `word`, which its scope gives as `token`.
    fn correct(self, token: Token, word: &str) -> Token {
        match token {
            Token::Operator if word.starts_with(|c: char| c.is_ascii_alphabetic()) => {
                Token::Keyword
            }
            // Rust's grammar scopes primitive types like `let`
            // (storage.type).
            Token::Declaration if self == Self::Rust && RUST_PRIMITIVES.contains(&word) => {
                Token::BuiltinType
            }
            Token::Keyword | Token::Declaration => match word {
                "return" => Token::Return,
                "fn" | "func" | "fun" | "function" | "def" | "lambda" => Token::FunctionKeyword,
                "use" | "import" | "from" | "export" | "using" | "package" | "#include"
                | "#import"
                    // Elsewhere these can mean other things, as `from` in SQL.
                    if self != Self::Unknown =>
                {
                    Token::Import
                }
                _ => token,
            },
            _ => token,
        }
    }

    /// Classes the names in `text[range]`, which has no scope that says
    /// what they are.
    fn refine(self, text: &str, range: Range<usize>, push: &mut impl FnMut(Range<usize>, Token)) {
        if self == Self::Unknown {
            return;
        }
        let name = |c: char| c.is_alphanumeric() || c == '_';
        let mut from = range.start;
        while let Some(start) = text[from..range.end].find(name).map(|i| from + i) {
            let end = text[start..range.end]
                .find(|c| !name(c))
                .map_or(range.end, |i| start + i);
            from = end;
            if let Some(token) = self.class(&text[..start], &text[start..end], &text[end..]) {
                push(start..end, token);
            }
        }
    }

    /// The class of `word` between `before` and `after`.
    fn class(self, before: &str, word: &str, after: &str) -> Option<Token> {
        if word.starts_with(|c: char| c.is_numeric()) {
            return None;
        }
        if word.starts_with(|c: char| c.is_uppercase()) {
            let lower = word.contains(|c: char| c.is_lowercase());
            return match self {
                Self::Cased => None,
                _ if lower || word.len() == 1 => Some(Token::Type),
                _ => Some(Token::Constant),
            };
        }
        if self == Self::Rust && (after.starts_with('(') || after.starts_with("::<")) {
            return Some(Token::Function);
        }
        let member = (before.ends_with('.') && !before.ends_with("..")) || before.ends_with("->");
        Some(match member && !after.starts_with('(') {
            true => Token::Property,
            false => Token::Identifier,
        })
    }
}

fn syntax<'a>(syntaxes: &'a SyntaxSet, lang: &str) -> Option<&'a SyntaxReference> {
    let lang = ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(lang))
        .map_or(lang, |(_, token)| token);
    syntaxes.find_syntax_by_token(lang)
}

fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(two_face::syntax::extra_newlines)
}

/// A theme whose foreground's red channel is the class's [`Token`] value,
/// or [`UNNAMED`] or [`PLAIN`] for text in no class.
fn theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| Theme {
        scopes: (SCOPES.iter())
            .map(|(selectors, token)| (*selectors, token.map_or(UNNAMED, |token| token as u8)))
            .chain([(PROSE_CHILDREN, PLAIN)])
            .map(|(selectors, r)| ThemeItem {
                scope: ScopeSelectors::from_str(selectors).expect("valid scope selectors"),
                style: StyleModifier {
                    foreground: Some(Color {
                        r,
                        g: 0,
                        b: 0,
                        a: 0xff,
                    }),
                    ..StyleModifier::default()
                },
            })
            .collect(),
        ..Theme::default()
    })
}

fn token(red: u8) -> Option<Token> {
    Token::ALL.into_iter().find(|token| *token as u8 == red)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classes(lang: &str, text: &str) -> Vec<(String, Token)> {
        classify(lang, text)
            .expect("known language")
            .iter()
            .map(|(range, token)| (text[range.clone()].to_owned(), *token))
            .collect()
    }

    #[test]
    fn code_too_long_is_plain() {
        assert!(classify("rust", "fn f() {}").is_some());
        assert!(classify("rust", &"x".repeat(MAX_LEN + 1)).is_none());
    }

    #[test]
    fn rust_is_classified() {
        let tokens = classes("rust", "// hi\nfn main() { let x = \"s\"; }");
        assert!(tokens.contains(&("// hi\n".into(), Token::Comment)));
        assert!(tokens.contains(&("fn".into(), Token::FunctionKeyword)));
        assert!(tokens.contains(&("main".into(), Token::Function)));
        assert!(tokens.contains(&("\"s\"".into(), Token::String)));
        let tokens = classes("rust", "let v: Vec<u8> = Vec::new();");
        assert!(tokens.contains(&("Vec".into(), Token::Type)));
    }

    #[test]
    fn rust_primitives_are_types() {
        let tokens = classes(
            "rust",
            "fn f(s: &str, b: bool) -> u8 { let mut n: i64 = 0; 0 as usize }",
        );
        for primitive in ["str", "bool", "u8", "i64", "usize"] {
            assert!(
                tokens.contains(&(primitive.into(), Token::BuiltinType)),
                "{primitive}: {tokens:?}"
            );
        }
        for keyword in ["let", "mut"] {
            assert!(
                tokens.contains(&(keyword.into(), Token::Declaration)),
                "{keyword}: {tokens:?}"
            );
        }
        assert!(
            tokens.contains(&("as".into(), Token::Keyword)),
            "{tokens:?}"
        );
    }

    #[track_caller]
    fn assert_classes(lang: &str, text: &str, expected: &[(&str, Token)]) {
        let tokens = classes(lang, text);
        for (word, token) in expected {
            assert!(
                tokens.contains(&((*word).into(), *token)),
                "{word} is no {token:?}: {tokens:?}"
            );
        }
    }

    #[test]
    fn names_no_grammar_scopes_are_classed_by_how_they_are_written() {
        assert_classes(
            "rust",
            "fn f(at: &Path) -> Entry { let m = Entry::make(at); m.count; LIMIT }",
            &[
                ("Path", Token::Type),
                ("Entry", Token::Type),
                ("make", Token::Function),
                ("count", Token::Property),
                ("LIMIT", Token::Constant),
                ("at", Token::Parameter),
            ],
        );
        assert_classes(
            "python",
            "x: Job = self.job\n",
            &[
                ("Job", Token::Type),
                ("self", Token::BuiltinVariable),
                ("job", Token::Property),
            ],
        );
        // Go capitalizes what it exports, whatever that is.
        let go = classes("go", "func f() { Limit = count + at.size }");
        assert!(!go.iter().any(|(word, _)| word == "Limit"), "{go:?}");
        assert!(go.contains(&("count".into(), Token::Identifier)), "{go:?}");
        assert!(go.contains(&("size".into(), Token::Property)), "{go:?}");
        // Names in what may be prose are left alone.
        let plain = classes("markdown", "some words");
        assert!(plain.is_empty(), "{plain:?}");
    }

    #[test]
    fn plain_names_are_identifiers() {
        for (lang, text) in [
            ("rust", "let wait = tries;"),
            ("ts", "const wait = tries;"),
            ("python", "wait = tries\n"),
            ("java", "int wait = tries;"),
        ] {
            assert_classes(lang, text, &[("tries", Token::Identifier)]);
        }
    }

    #[test]
    fn literals_are_apart_from_names_in_capitals() {
        for (lang, text, literal) in [
            ("rust", "let a = true || LIMIT;", "true"),
            ("ts", "const a = null || LIMIT;", "null"),
            ("python", "a = None or LIMIT\n", "None"),
        ] {
            assert_classes(
                lang,
                text,
                &[(literal, Token::Boolean), ("LIMIT", Token::Constant)],
            );
        }
        assert_classes("json", "[true]", &[("true", Token::Boolean)]);
    }

    #[test]
    fn imports_are_apart_from_other_keywords() {
        assert_classes("rust", "use a::b;", &[("use", Token::Import)]);
        assert_classes("c", "#include <a.h>\n", &[("#include", Token::Import)]);
        assert_classes(
            "python",
            "from a import b\n",
            &[("from", Token::Import), ("import", Token::Import)],
        );
        assert_classes("sql", "select a from b", &[("from", Token::Keyword)]);
    }

    #[test]
    fn prose_in_jsx_is_plain() {
        let tokens = classes("tsx", "const a = <p>Hello World</p>;");
        assert!(!tokens.iter().any(|(word, _)| word.contains("Hello")));
        assert!(tokens.contains(&("p".into(), Token::Tag)), "{tokens:?}");
        assert!(
            tokens.contains(&("<".into(), Token::TagPunctuation)),
            "{tokens:?}"
        );
    }

    #[test]
    fn keywords_that_declare_are_apart_from_those_that_control() {
        for (lang, text, declares, function) in [
            (
                "ts",
                "const f = function () { return 1; }",
                "const",
                "function",
            ),
            ("rust", "pub fn f() { return; }", "pub", "fn"),
            (
                "java",
                "public class A { int f() { return 1; } }",
                "public",
                "",
            ),
            ("go", "func f() { return }", "", "func"),
            ("python", "def f():\n    return 1\n", "", "def"),
        ] {
            let mut expected = vec![("return", Token::Return)];
            expected.extend((!declares.is_empty()).then_some((declares, Token::Declaration)));
            expected.extend((!function.is_empty()).then_some((function, Token::FunctionKeyword)));
            assert_classes(lang, text, &expected);
        }
        assert_classes("js", "if (a) {}", &[("if", Token::Keyword)]);
    }

    #[test]
    fn operators_that_are_words_are_keywords() {
        assert_classes(
            "python",
            "a = not b + c\n",
            &[
                ("not", Token::Keyword),
                ("+", Token::Operator),
                ("=", Token::Operator),
            ],
        );
    }

    #[test]
    fn keys_are_apart_from_the_strings_they_name() {
        for (lang, text, key) in [
            ("json", "{\"a\": \"b\"}", "\"a\""),
            ("yaml", "a: b\n", "a"),
            ("toml", "a = \"b\"\n", "a"),
            ("css", "p { color: red; }", "color"),
        ] {
            assert_classes(lang, text, &[(key, Token::Key)]);
        }
    }

    #[test]
    fn code_in_a_string_is_no_string() {
        let tokens = classes("ts", "const a = `x ${b.c}`;");
        assert!(
            tokens.contains(&("c".into(), Token::Property)),
            "{tokens:?}"
        );
        assert!(!tokens.contains(&("b".into(), Token::String)), "{tokens:?}");
        assert_classes("rust", "println!(\"{}\\n\");", &[("{}\\n", Token::Escape)]);
    }

    #[test]
    fn aliases_and_extensions_find_grammars() {
        for lang in ["rs", "js", "TypeScript", "shell", "golang", "toml", "py"] {
            assert!(classify(lang, "x").is_some(), "{lang}");
        }
    }

    #[test]
    fn unknown_languages_are_plain() {
        assert!(classify("no-such-language", "x").is_none());
    }
}
