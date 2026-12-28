//! Structural snapshots of the block tree produced by the GitHub parser.

mod common;

use common::outline;
use markup::{Block, github};

fn snapshot(markdown: &str) -> String {
    outline(&github::parse(markdown))
}

#[test]
fn fence_metadata_labels_only_the_header() {
    for (meta, expected) in [
        ("", None),
        (" linenos {1,3} other=foo.ts", None),
        (" filename=\"unfinished", None),
        (" filename=''", None),
        (" src/index.ts", Some("src/index.ts")),
        (
            " filename=\"src/my file.ts\" linenos",
            Some("src/my file.ts"),
        ),
        (" file=index.ts", Some("index.ts")),
        (" a.ts title='<b>plain text</b>'", Some("<b>plain text</b>")),
        (" data='see hidden.ts here'", None),
    ] {
        let doc = github::parse(&format!("```ts{meta}\nlet a = 1;\n```"));
        let [
            Block::Code {
                lang,
                filename,
                text,
                ..
            },
        ] = doc.blocks.as_slice()
        else {
            panic!("expected code for {meta}");
        };
        assert_eq!(lang.as_deref(), Some("ts"));
        assert_eq!(filename.as_deref(), expected, "{meta}");
        assert_eq!(text, "let a = 1;");
    }
}

#[test]
fn line_breaks() {
    insta::assert_snapshot!(snapshot(
        "soft\nbreak\n\nhard  \nbreak\n\nbackslash\\\nbreak\n"
    ));
}

#[test]
fn file_line_breaks() {
    assert_eq!(
        github::parse_file("soft\nbreak\n\n- wrapped\n  item\n"),
        github::parse("soft break\n\n- wrapped item\n")
    );
    let hard = "hard  \nbreak\n\nbackslash\\\nbreak\n";
    assert_eq!(github::parse_file(hard), github::parse(hard));
}

#[test]
fn image_sources_survive_links_and_empty_alt_text() {
    let doc = github::parse("[![my **plot**](a.png)](https://example.org)![](b.png)");
    let markup::Block::Paragraph(spans) = &doc.blocks[0] else {
        panic!()
    };
    assert_eq!(spans[0].text, "my plot");
    assert_eq!(spans[0].image.as_deref(), Some("a.png"));
    assert_eq!(spans[0].link.as_deref(), Some("https://example.org"));
    let markup::Block::Paragraph(next) = &doc.blocks[1] else {
        panic!()
    };
    assert_eq!(next[0].image.as_deref(), Some("b.png"));
    assert_eq!(next[0].text, "b.png");
}

#[test]
fn images() {
    insta::assert_snapshot!(snapshot(
        "![alt text](https://img.example/a.png)\n\n\
         [![CI](https://img.example/badge.svg)](https://ci.example)\n"
    ));
}

#[test]
fn alerts() {
    insta::assert_snapshot!(snapshot(
        "> [!NOTE]\n> Note body\n\n\
         > [!TIP]\n> Tip body\n\n\
         > [!IMPORTANT]\n> Important body\n\n\
         > [!WARNING]\n> Warning body\n\n\
         > [!CAUTION]\n> Caution **body**\n> - list in alert\n"
    ));
}

#[test]
fn non_alert_markers_stay_quotes() {
    insta::assert_snapshot!(snapshot(
        "> [!FOO]\n> unknown kind\n\n> [!NOTE] Custom title\n> body\n"
    ));
}

#[test]
fn code_blocks() {
    insta::assert_snapshot!(snapshot(
        "```rust title=x\nfn main() {\n    println!(\"hi\");\n}\n```\n\n\
         ```\nno lang\n\n```\n\n    indented code\n\n```\nunclosed fence\n"
    ));
}

#[test]
fn tables() {
    insta::assert_snapshot!(snapshot(
        "| Left | Center | Right | None |\n|:-----|:------:|------:|------|\n\
         | `a\\|b` | **c** | 3 | |\n| ragged |\n"
    ));
}

#[test]
fn br_tags_break_lines_only_in_table_cells() {
    let Block::Table(table) = &github::parse(
        "| a |\n|---|\n| one<br>two<br/>three<BR />four `x<br>y` **b<br>c** <b>d</b> |\n",
    )
    .blocks[0] else {
        panic!("not a table");
    };
    let cell: Vec<(&str, bool)> = table.rows[0][0]
        .iter()
        .map(|s| (&*s.text, s.style.code))
        .collect();
    assert_eq!(
        cell,
        [
            ("one\ntwo\nthree\nfour ", false),
            ("x<br>y", true),
            (" ", false),
            ("b\nc", false),
            (" <b>d</b>", false),
        ]
    );
    // Elsewhere a `<br>` is HTML shown as written.
    assert_eq!(snapshot("one<br>two\n"), "paragraph\n  \"one<br>two\"\n");
}

#[test]
fn rule_and_html() {
    insta::assert_snapshot!(snapshot(
        "above\n\n---\n\n<details>\n<summary>More</summary>\n</details>\n\n\
         <!-- template comment -->\n\ninline <b>tag</b> and <!-- hidden --> comment\n"
    ));
}

/// The text of a prompt's blocks, one per line, as it reads.
fn prompt(text: &str) -> String {
    outline(&github::parse_prompt(text))
}

#[test]
fn a_prompts_tables_are_in_its_quotes() {
    let table = "> | a | b |\n> |---|--:|\n> | `x` | 2 |";
    let blocks = |text: &str| github::parse_prompt(text).blocks;
    let [
        Block::Paragraph(_),
        Block::Quote { blocks: held, .. },
        Block::Paragraph(_),
    ] = &blocks(&format!("see\n{table}\nso"))[..]
    else {
        panic!("a quote between text")
    };
    assert!(matches!(&held[..], [Block::Table(t)] if t.rows.len() == 1));
    // What a table wouldn't show stays as typed.
    for text in [
        table.replace("2 |", "2 | 3 |"),
        table.replace("> ", ""),
        format!("> said\n\n{}", table.replace("> ", "")),
    ] {
        assert!(
            !outline(&github::parse_prompt(&text)).contains("table"),
            "{text}"
        );
    }
}

#[test]
fn a_prompts_line_that_is_no_quote_stays_in_its_paragraph() {
    for text in ["run\n>out", "a\n>out\n>more"] {
        assert_eq!(github::parse_prompt(text).blocks.len(), 1, "{text}");
    }
}

#[test]
fn prompt_fenced_code() {
    assert_eq!(
        prompt("look:\n```sh\nls *.rs\n```\nafter"),
        "paragraph\n  \"look:\"\ncode lang=Some(\"sh\") \"ls *.rs\"\nparagraph\n  \"after\"\n"
    );
    assert_eq!(
        prompt("run\n\n    cargo test\n\n`x` too"),
        "paragraph\n  \"run\"\ncode lang=None \"cargo test\"\nparagraph\n  \"x\" code\n  \" too\"\n"
    );
}

#[test]
fn prompt_code_hides_only_trailing_blank_lines() {
    assert_eq!(
        prompt("```sh\r\n\r\nfirst\r\n\r\n  last  \r\n \t\r\n\r\n```\r\nafter"),
        "code lang=Some(\"sh\") \"\\r\\nfirst\\r\\n\\r\\n  last  \"\nparagraph\n  \"after\"\n"
    );
    assert_eq!(prompt("```\n\n \t\n\n"), "code lang=None \"\"\n");
}

#[test]
fn prompt_keeps_line_breaks_and_indentation() {
    assert_eq!(
        prompt("error: boom\n  at a (x.js:1)\n    at b"),
        "paragraph\n  \"error: boom\\n  at a (x.js:1)\\n    at b\"\n"
    );
    assert_eq!(
        prompt("  indented\nnext"),
        "paragraph\n  \"  indented\\nnext\"\n"
    );
}

#[test]
fn prompt_keeps_every_character() {
    for text in [
        "see src/*.rs, lib/*.rs and __init__.py or foo_bar_baz",
        "x*y*z and a_b_c and **/node_modules or **/dist",
        "make \\\nall",
        "\\*not em\\* &amp; &lt;div&gt; <b>tag</b> <!-- note -->",
        "a ~b~ c ~~d~~",
        "| a | b |\n|---|---|\n| 1 | 2 |",
    ] {
        assert_eq!(prompt(text), format!("paragraph\n  {text:?}\n"), "{text}");
    }
}

#[test]
fn prompt_shows_what_markdown_would_hide() {
    // Headings, rules, comments and link reference definitions.
    assert_eq!(
        prompt("# title\n\n---\n\n<!-- c -->\n\n[1]: https://x.y\ntext\n\n[a]: b"),
        "paragraph\n  \"# title\"\nparagraph\n  \"---\"\nhtml \"<!-- c -->\"\n\
         paragraph\n  \"[1]: https://x.y\\ntext\"\nparagraph\n  \"[a]: b\"\n"
    );
    assert_eq!(prompt("setext\n==="), "paragraph\n  \"setext\\n===\"\n");
}

#[test]
fn prompt_formats_what_was_meant() {
    assert_eq!(
        prompt("**bold**: *em*, (_x_). [link](http://x)"),
        "paragraph\n  \"bold\" strong\n  \": \"\n  \"em\" emph\n  \", (\"\n  \"x\" emph\n  \"). \"\n  \"link\" -> http://x\n"
    );
    assert_eq!(
        prompt("- one *two*\n- three\n\n> quoted"),
        "list bullet tight\n  item\n    paragraph\n      \"one \"\n      \"two\" emph\n  item\n    paragraph\n      \"three\"\nquote\n  paragraph\n    \"quoted\"\n"
    );
}

#[test]
fn prompt_answers_under_a_quote_are_not_quoted() {
    assert_eq!(
        prompt("> q\n> more\nanswer\n\n> r\n\nok"),
        "quote\n  paragraph\n    \"q\\nmore\"\nparagraph\n  \"answer\"\n\
         quote\n  paragraph\n    \"r\"\nparagraph\n  \"ok\"\n"
    );
}

#[test]
fn prompt_lines_shown_as_typed_stay_on_their_lines() {
    assert_eq!(
        prompt("log:\n# comment\nmore\n---\n\nnext"),
        "paragraph\n  \"log:\\n# comment\\nmore\\n---\"\nparagraph\n  \"next\"\n"
    );
}

#[test]
fn prompt_quotes_need_a_space() {
    assert_eq!(
        prompt(">not a quote\n>out.txt"),
        "paragraph\n  \">not a quote\\n>out.txt\"\n"
    );
    assert_eq!(
        prompt(">\n> a\n>> b"),
        "quote\n  paragraph\n    \"a\"\n  quote\n    paragraph\n      \"b\"\n"
    );
}

#[test]
fn prompt_blank_lines_part_paragraphs() {
    let parted = "paragraph\n  \"a\"\nparagraph\n  \"b\"\n";
    assert_eq!(prompt("a\r\n\r\nb"), parted);
    assert_eq!(prompt("a\n   \nb"), parted);
}

#[test]
fn prompt_fenced_quotes_stay_code() {
    assert_eq!(prompt("```\n> x\ny\n```"), "code lang=None \"> x\\ny\"\n");
}

#[test]
fn prompt_positions_off_by_a_definition_keep_the_text() {
    assert_eq!(
        prompt("[1]: https://x.y\n🎉 *a*"),
        "paragraph\n  \"[1]: https://x.y\\n🎉 *a*\"\n"
    );
}

#[test]
fn prompt_lists_and_quotes_keep_their_text() {
    for text in [
        "> [id]: https://x.y",
        "- [id]: https://x.y",
        "008) got it\n005) next",
        "2. b\n1. a",
    ] {
        assert_eq!(prompt(text), format!("paragraph\n  {text:?}\n"), "{text}");
    }
    assert_eq!(
        prompt("1. a\n2. b"),
        "list ordered start=1 tight\n  item\n    paragraph\n      \"a\"\n  item\n    paragraph\n      \"b\"\n"
    );
}

/// The copy source of every quote in `markdown`, in reading order, inner
/// quotes and quotes in list items included.
fn quote_sources(markdown: &str) -> Vec<String> {
    fn walk(blocks: &[markup::Block], out: &mut Vec<String>) {
        for block in blocks {
            match block {
                markup::Block::Quote { blocks, source } => {
                    out.push(source.clone());
                    walk(blocks, out);
                }
                markup::Block::Alert { blocks, .. } => walk(blocks, out),
                markup::Block::List(list) => {
                    for item in &list.items {
                        walk(&item.blocks, out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&github::parse(markdown).blocks, &mut out);
    out
}

#[test]
fn a_quote_keeps_its_markdown_without_markers() {
    let md = "Draft:\n\n\
              > Hi team,\n\
              >\n\
              > The fix is in [#42](https://example.com/42): run `just check`\n\
              > and **then** merge.\n\
              >\n\
              > | Step | Who |\n\
              > |:-----|----:|\n\
              > | `build` | *me* |\n\
              >\n\
              > Thanks!\n\
              \n\
              After.\n";
    assert_eq!(
        quote_sources(md),
        ["Hi team,\n\
          \n\
          The fix is in [#42](https://example.com/42): run `just check`\n\
          and **then** merge.\n\
          \n\
          | Step | Who |\n\
          |:-----|----:|\n\
          | `build` | *me* |\n\
          \n\
          Thanks!"]
    );
}

#[test]
fn a_quote_keeps_its_lists_and_lazy_lines() {
    let md = ">- one\n>   - nested\n> 2. two\n>\n>Lazy start\ncontinued\n";
    assert_eq!(
        quote_sources(md),
        ["- one\n  - nested\n2. two\n\nLazy start\ncontinued"]
    );
}

#[test]
fn an_inner_quote_copies_one_level_less_deep_with_the_outer() {
    let md = "> outer\n>\n> > inner\n> > more\n>\n> after\n";
    assert_eq!(quote_sources(md), ["outer\n\n> inner\n> more\n\nafter", ""]);
}

#[test]
fn a_quote_in_a_list_item_drops_the_items_indentation() {
    let md = "- item\n\n  > quoted `code`\n  > - point\n- > first line\n  > second\n";
    assert_eq!(
        quote_sources(md),
        ["quoted `code`\n- point", "first line\nsecond"]
    );
}
