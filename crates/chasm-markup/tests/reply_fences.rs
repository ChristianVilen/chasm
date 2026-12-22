//! Code blocks nested in a reply's markdown blocks.

use markup::github::parse_reply_part;
use markup::github::{parse, parse_file, parse_file_lines, parse_prompt, parse_reply};
use markup::{Block, Document};

/// The language and text of each code block in `doc`, in order.
fn code(doc: &Document) -> Vec<(String, String)> {
    fn walk(blocks: &[Block], out: &mut Vec<(String, String)>) {
        for block in blocks {
            match block {
                Block::Code { lang, text, .. } => {
                    out.push((lang.clone().unwrap_or_default(), text.clone()));
                }
                Block::List(list) => list.items.iter().for_each(|item| walk(&item.blocks, out)),
                Block::Quote { blocks, .. } | Block::Alert { blocks, .. } => walk(blocks, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&doc.blocks, &mut out);
    out
}

fn expect(text: &str, blocks: &[(&str, &str)]) {
    let blocks: Vec<_> = (blocks.iter())
        .map(|(lang, text)| (lang.to_string(), text.to_string()))
        .collect();
    assert_eq!(code(&parse_reply(text)), blocks, "{text}");
}

const DRAFT: &str = "Draft:\n\n```markdown\nHi,\n\n- Run it:\n  ```sh\n  just up\n  ```\n- Then stop.\n```\n\n### Notes\n\n- one\n";

#[test]
fn a_block_inside_a_markdown_block_leaves_it_open() {
    let inside = "Hi,\n\n- Run it:\n  ```sh\n  just up\n  ```\n- Then stop.";
    expect(DRAFT, &[("markdown", inside)]);
    let blocks = parse_reply(DRAFT).blocks;
    assert!(matches!(
        blocks[..],
        [
            Block::Paragraph(_),
            Block::Code { .. },
            Block::Heading { .. },
            Block::List(_)
        ]
    ));
    expect(&DRAFT.replace("markdown", "MD title=x"), &[("MD", inside)]);
}

#[test]
fn several_blocks_nest_in_each_of_several_drafts() {
    expect(
        "```md\n```sh\na\n```\nb\n```rust\nc\n```\n```\n\nText\n\n```markdown\n```md\n```sh\nd\n```\n```\ne\n```\nEnd",
        &[
            ("md", "```sh\na\n```\nb\n```rust\nc\n```"),
            ("markdown", "```md\n```sh\nd\n```\n```\ne"),
        ],
    );
}

#[test]
fn only_a_markdown_block_nests_others() {
    for text in [
        "```text\n```sh\na\n```\nb\n```\n",
        // Inside the `sh` block a fence with a language is code.
        "```sh\n```rust\na\n```\nb",
        // One without a language can't be told from the closing fence.
        "```markdown\na\n```\nb\n```\nc\n```\n",
        "````markdown\n```sh\na\n```\n````\nb",
        "```markdown\n~~~sh\na\n~~~\n```\nb",
        "```markdown\nplain\n```\n\n```sh\na\n```\n",
        // Not fences to begin with.
        "<pre>\n```markdown\n```sh\na\n```\n```\n</pre>\n",
        "    ```markdown\n    ```sh\n    ```\n    ```\n",
    ] {
        assert_eq!(parse_reply(text), parse(text), "{text}");
    }
    expect(
        "```markdown\n```sh\n```rust\na\n```\nb\n```\n",
        &[("markdown", "```sh\n```rust\na\n```\nb")],
    );
}

#[test]
fn a_draft_that_never_closes_reads_as_the_standard_has_it() {
    let open = "```markdown\n```sh\na\n```\n\nText";
    assert_eq!(parse_reply(open), parse(open));
    // Decided for each block: the first draft still nests.
    let text = format!("```md\n```sh\nx\n```\ny\n```\n\n{open}");
    expect(
        &text,
        &[("md", "```sh\nx\n```\ny"), ("markdown", "```sh\na")],
    );
    let part = parse_reply_part(open, true);
    assert!(part.provisional);
    assert_eq!(
        code(&part.document),
        [("markdown".into(), "```sh\na\n```\n\nText".into())]
    );
}

#[test]
fn longer_and_tilde_fences_nest() {
    expect(
        "~~~markdown\n~~~sh\na\n~~~\nb\n~~~\nc",
        &[("markdown", "~~~sh\na\n~~~\nb")],
    );
    expect(
        "```markdown\n`````sh\n```\na\n`````\nb\n````\nc",
        &[("markdown", "`````sh\n```\na\n`````\nb")],
    );
}

#[test]
fn crlf_text_nests() {
    let text = DRAFT.replace('\n', "\r\n");
    let [(_, inside)] = &code(&parse_reply(&text))[..] else {
        panic!("one block");
    };
    assert!(
        inside
            .replace("\r\n", "\n")
            .trim_end()
            .ends_with("```\n- Then stop.")
    );
}

#[test]
fn a_draft_nests_inside_lists_and_quotes() {
    let inside = "a\n```sh\nb\n```\nc";
    let lines = |first: &str, rest: &str| {
        format!("```markdown\n{inside}\n```")
            .lines()
            .enumerate()
            .map(|(n, line)| format!("{}{line}\n", if n == 0 { first } else { rest }))
            .collect::<String>()
    };
    for (first, rest) in [
        ("- ", "  "),
        ("- [ ] x\n\n  ", "  "),
        ("10. ", "    "),
        ("- x\n\n  ", "  "),
        ("- x\n  - y\n\n    ", "    "),
        ("- x\n\n\t", "\t"),
        ("> ", "> "),
        ("> ", ">"),
        ("> - ", ">   "),
        ("- > ", "  > "),
        ("> [!NOTE]\n> ", "> "),
    ] {
        let text = lines(first, rest) + "\nEnd";
        expect(&text, &[("markdown", inside)]);
    }
    // The list ends before the draft closes, even while the reply goes on.
    let ended = "- ```markdown\n  ```sh\n  a\n  ```\n\nEnd\n\n```\nb\n```\n";
    assert_eq!(parse_reply(ended), parse(ended));
    let part = parse_reply_part(ended, true);
    assert_eq!((part.document, part.provisional), (parse(ended), false));
}

#[test]
fn a_quote_around_a_draft_keeps_its_source() {
    let text = "> See **this**:\n>\n> ```markdown\n> ```sh\n> a\n> ```\n> b\n> ```\n\nEnd";
    let Block::Quote { source, .. } = &parse_reply(text).blocks[0] else {
        panic!("a quote");
    };
    assert_eq!(
        source,
        "See **this**:\n\n```markdown\n```sh\na\n```\nb\n```"
    );
}

#[test]
fn files_and_prompts_read_as_the_standard_has_it() {
    let closed_early = (
        "markdown".to_owned(),
        "Hi,\n\n- Run it:\n  ```sh\n  just up".to_owned(),
    );
    for doc in [parse_file(DRAFT), parse_prompt(DRAFT), parse(DRAFT)] {
        assert_eq!(code(&doc)[0], closed_early);
    }
    let lines = parse_file_lines(DRAFT).into_iter().map(|(_, block)| block);
    assert_eq!(lines.collect::<Vec<_>>(), parse_file(DRAFT).blocks);
}
