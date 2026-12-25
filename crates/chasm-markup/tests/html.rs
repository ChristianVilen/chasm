//! The HTML of Markdown files, as the blocks it becomes.

mod common;

use std::time::{Duration, Instant};

use common::outline;
use markup::github::{parse_file, parse_file_lines, parse_prompt, parse_reply};
use markup::quote::{self, Part};
use markup::{Alignment, Block, Length};

fn file(markdown: &str) -> String {
    outline(&parse_file(markdown))
}

/// The text of every leaf, in reading order.
fn texts(markdown: &str) -> Vec<String> {
    (parse_file(markdown).blocks.iter())
        .flat_map(|b| quote::leaves(b, Part::Block))
        .map(|l| l.text)
        .collect()
}

#[test]
fn inline_tags_style_their_text() {
    insta::assert_snapshot!(file(
        "Press <kbd>Ctrl</kbd>+<kbd>K</kbd>, H<sub>2</sub>O, x<sup>2</sup>, <b>b</b> \
         <strong>s</strong> <i>i</i> <em>e</em> <del>d</del> <s>s</s> <code>c&lt;d</code>.\n\n\
         **bold <i>both</i>** <b>and `code` in it</b> [link <b>text</b>](x.md)\n\n\
         <a href=\"https://a.example?a=1&amp;b=2\">site</a> <a href='#top'>top</a> <a name=x>none</a>\n\n\
         one<br>two<br/>\nthree <BR />four\n"
    ));
}

#[test]
fn a_centered_paragraph_with_an_image_and_a_caption() {
    insta::assert_snapshot!(file(
        "<p align=\"center\">\n  <img src=\"assets/a.webp\" alt=\"Shot\" />\n  \
         <br /><sub><a href=\"#screenshots\">More   screenshots\n below ↓</a></sub>\n</p>\n\n## Next\n"
    ));
}

#[test]
fn a_picture_offers_a_dark_and_a_light_source() {
    let doc = parse_file(
        "# <picture><source media=\"(prefers-color-scheme: dark)\" srcset=\"d.svg 1x, d2.svg 2x\">\
         <source media=\"(prefers-color-scheme:light)\" srcset=\"l.svg\">\
         <source type=\"image/webp\" srcset=\"x.webp\">\
         <img src=\"i.svg\" alt=\"Logo\" width=\"224\" height=50%></picture>\n",
    );
    let [Block::Heading { level: 1, spans }] = &doc.blocks[..] else {
        panic!("{doc:?}");
    };
    assert_eq!(spans[0].text, "Logo");
    assert_eq!(spans[0].image.as_deref(), Some("i.svg"));
    let picture = spans[0].picture.as_ref().unwrap();
    assert_eq!(picture.dark.as_deref(), Some("d.svg"));
    assert_eq!(picture.light.as_deref(), Some("l.svg"));
    assert_eq!(picture.width, Some(Length::Pixels(224)));
    assert_eq!(picture.height, Some(Length::Percent(50)));

    // The same in an HTML block, over lines; remote sources aren't kept.
    let doc = parse_file(
        "<picture>\n  <source media=\"(prefers-color-scheme: dark)\" srcset=\"https://x.example/d.svg\">\n  \
         <img src=\"i.svg\">\n</picture>\n",
    );
    let [Block::Paragraph(spans)] = &doc.blocks[..] else {
        panic!("{doc:?}");
    };
    assert_eq!(spans[0].image.as_deref(), Some("i.svg"));
    assert!(spans[0].picture.is_none());
}

#[test]
fn images_follow_the_rules_of_markdown_images() {
    for (html, markdown) in [
        ("<img src=\"a.png\" alt=\"A\">", "![A](a.png)"),
        ("<img src=\"a.png\">", "![](a.png)"),
        (
            "<img src=\"https://x.example/a.png\" alt=\"A\">",
            "![A](https://x.example/a.png)",
        ),
        (
            "<img src=\"//x.example/a.png\" alt=\"A\">",
            "![A](//x.example/a.png)",
        ),
        (
            "<a href=\"b.md\"><img src=\"a.png\" alt=\"A\"></a>",
            "[![A](a.png)](b.md)",
        ),
    ] {
        assert_eq!(parse_file(html), parse_file(markdown), "{html}");
        let text = format!("Text {html} more");
        let same = format!("Text {markdown} more");
        assert_eq!(parse_file(&text), parse_file(&same), "{text}");
    }
    assert_eq!(texts("<img alt=\"no source\">"), ["no source"]);
    assert_eq!(texts("<img src=\"data:image/png;base64,AAAA\">"), ["image"]);
}

#[test]
fn headings_and_images_keep_their_order() {
    insta::assert_snapshot!(file(
        "<h1 align=\"center\">\n  <img src=\"logo.svg\" width=\"100\"><br>\n  Name\n</h1>\n\n\
         <div align=\"center\">\n\n## Part *two*\n\nText\n\n\
         <img src=\"a.png\" width=\"45%\">\n<img src=\"b.png\" width=\"45%\">\n\n</div>\n\nAfter <hr> rule\n\n<hr>\n"
    ));
}

#[test]
fn details_hold_the_markdown_up_to_their_end() {
    insta::assert_snapshot!(file(
        "<details>\n<summary>Full <b>list</b> &amp; more</summary>\n\n**a**\n\n\
         | x |\n|---|\n| y |\n\n<details open><summary><h3>In</h3></summary>\n\n- one\n\n</details>\n\n\
         last</details>\n\nafter\n\n<details>\n\nno summary\n\n</details>\n"
    ));
}

#[test]
fn tables_with_images_are_grids() {
    insta::assert_snapshot!(file(
        "<table>\n  <tr>\n    <td width=\"50%\" valign=\"top\">\n      <img src=\"a.webp\" alt=\"A\" />\n      \
         <br /><sub><strong>One.</strong> Text <code>Esc</code></sub>\n    </td>\n    <td width=\"50%\">\n\n\
         **markdown** in it\n\n- item\n\n    </td>\n  </tr>\n  <tr><td colspan=2 align=right>wide</tr>\n  \
         <tr><td>short\n</table>\n\nafter\n"
    ));
}

#[test]
fn a_table_of_text_is_as_markdowns() {
    assert_eq!(
        parse_file(
            "<table>\n<thead>\n<tr><th>A</th><th>B</th></tr>\n</thead>\n<tbody>\n\
             <tr><td>1</td><td align=\"right\"><b>2</b></td></tr>\n<tr><td></td><td>4</td></tr>\n</tbody>\n</table>"
        ),
        parse_file("| A | B |\n|---|--:|\n| 1 | **2** |\n| | 4 |")
    );
}

#[test]
fn lists_quotes_and_code() {
    insta::assert_snapshot!(file(
        "<ul>\n<li>one\n<li><b>two</b>\n  <ol start=3><li>deep</li></ol>\n</li>\n<ul><li>stray</li></ul>\n</ul>\n\n\
         <blockquote>\nquoted <i>text</i>\n\n- md\n\n</blockquote>\n\n\
         <pre lang=\"sh\"><code>a  &lt;b&gt;\n\n  <b>c</b>\n</code></pre>\n\n\
         | a |\n|---|\n| <ul><li>x</li><li>y</li></ul> |\n"
    ));
}

#[test]
fn an_html_quote_copies_as_markdown() {
    let doc = parse_file("<blockquote>a <code>b</code><ul><li>c</li><li>d</li></ul></blockquote>");
    let [Block::Quote { source, .. }] = &doc.blocks[..] else {
        panic!("{doc:?}");
    };
    assert_eq!(source, "a `b`\n\n- c\n- d");
}

#[test]
fn scripts_and_styles_vanish_with_their_contents() {
    for html in [
        "a\n\n<script>\nalert(1)\n\nmore()\n</script>\n\nb",
        "a\n\n<style>p { color: red }</style>\n\nb",
        "a\n\n<div><style>\np {}\n\nq {}\n</style></div>\n\nb",
        "a\n\n<iframe src=\"https://x.example\">inside</iframe>\n\nb",
        "a\n\n<svg viewBox=\"0 0 1 1\"><title>t</title><path d=\"M0 0\"/></svg>\n\nb",
        "a\n\n<!-- one\n\ntwo -->\n\nb",
        "a\n\n<div><!-- one\n\ntwo --></div>\n\nb",
    ] {
        assert_eq!(texts(html), ["a", "b"], "{html}");
    }
    assert_eq!(texts("a <script>alert(1)</script>b"), ["a b"]);
    assert_eq!(
        parse_file("<p onclick=\"x()\" style=\"color:red\" class=\"y\" id=\"z\">text</p>"),
        parse_file("text")
    );
}

#[test]
fn unknown_tags_drop_and_placeholders_stay() {
    assert_eq!(
        texts("<font color=\"red\">a</font> <span>b</span> <u>c</u> <marquee>d</marquee>"),
        ["a b c d"]
    );
    assert_eq!(
        texts("run `x` <name> in <my-dir> with </name>, a < b, 1 <2, <a@b.example>"),
        ["run x <name> in <my-dir> with </name>, a < b, 1 <2, a@b.example"]
    );
    // Alone on a line, where Markdown takes it for an HTML block.
    assert_eq!(
        texts("<name>\n\n<path to=\"x\">\n"),
        ["<name>", "<path to=\"x\">"]
    );
    assert_eq!(
        texts("<div>\nchasm open <name>\n</div>"),
        ["chasm open <name>"]
    );
}

/// Every word of broken HTML shows.
#[test]
fn broken_html_loses_no_text() {
    for html in [
        "<details>\n\nword",
        "<details><summary>word",
        "<table><tr><td>word",
        "<table>word<tr></table>",
        "<table><tr>word<td></td></tr></table>",
        "<ul>word",
        "<tr><td>word</td></tr>",
        "<li>word</li>",
        "</div></p></td>word",
        "<h1>word",
        "<pre>word",
        "<b><i>word</b></i>",
        "<div <p>word",
        "<div title=\"word",
        "<p>word</div></table></details></p>",
        "<script>word",
        "a <script>word",
        "<div>\n\n<style>\n\nword",
        "<!-- word",
        "<!-- a\n\nword",
        "<a href=\"x>word",
        "<blockquote>\n\n> word",
        "<summary>word</summary>",
        "<details><summary><table><tr><td>word</td></tr></table></summary></details>",
    ] {
        let all = texts(html).join(" ");
        assert!(all.contains("word"), "{html:?} shows {all:?}");
    }
}

#[test]
fn an_unclosed_element_does_not_swallow_a_long_file() {
    let rest: String = (0..200).map(|n| format!("word{n}\n\n")).collect();
    for open in [
        "<details>",
        "<blockquote>",
        "<ul><li>",
        "<table><tr><td>",
        "<div>",
    ] {
        let lines = parse_file_lines(&format!("{open}\n\n{rest}"));
        assert!(lines.len() >= 200, "{open}: {}", lines.len());
        assert!(lines.is_sorted_by_key(|(line, _)| *line), "{open}");
        let words: Vec<String> = (lines.iter())
            .flat_map(|(_, b)| quote::leaves(b, Part::Block))
            .map(|l| l.text)
            .filter(|t| t.starts_with("word"))
            .collect();
        let wanted: Vec<String> = (0..200).map(|n| format!("word{n}")).collect();
        assert_eq!(words, wanted, "{open}");
    }
}

#[test]
fn blocks_know_their_lines() {
    let source = "# T\n\n<p align=\"center\">\n  first\n</p>\n<p>\n\n  second</p>\n\ntext\n\n\
                  <details>\n<summary>s</summary>\n\ninside\n\n</details>\n\nlast\n";
    let starts: Vec<u32> = parse_file_lines(source).iter().map(|(l, _)| *l).collect();
    assert_eq!(starts, [1, 4, 8, 10, 12, 19]);
}

#[test]
fn folds_name_the_leaves_they_hide() {
    let doc = parse_file(
        "<details>\n<summary>a</summary>\n\none\n\n<details open>\n<summary>b</summary>\n\ntwo\n\n\
         </details>\n\nthree\n\n</details>\n",
    );
    let folds = quote::folds(&doc.blocks[0]);
    let folds: Vec<_> = (folds.iter())
        .map(|f| (f.summary.as_str(), f.open, f.leaves.clone()))
        .collect();
    assert_eq!(folds, [("a", false, 1..5), ("b", true, 3..4)]);
}

/// A closing tag indented as far as a list above it is in the list to
/// Markdown, yet closes the element around the list.
#[test]
fn a_tag_in_a_list_closes_what_is_around_the_list() {
    assert_eq!(
        file(
            "<details>\n<summary>s</summary>\n\n- one\n- two\n\n  </details>\n\n  after\n\n- three\n\n  \
             > quote\n\nlast\n"
        ),
        "details\n  \"s\"\n  list bullet loose\n    item\n      paragraph\n        \"one\"\n    item\n      \
         paragraph\n        \"two\"\n    item\n      paragraph\n        \"three\"\n      quote\n        \
         paragraph\n          \"quote\"\nparagraph\n  \"after\"\nparagraph\n  \"last\"\n"
    );
    assert_eq!(
        texts("<div>\n\n> - a</div>\n>\n>   b\n\nc"),
        ["a", "b", "c"]
    );
}

fn depth(blocks: &[Block]) -> usize {
    (blocks.iter())
        .map(|block| {
            1 + match block {
                Block::Quote { blocks, .. } | Block::Details { blocks, .. } => depth(blocks),
                Block::Aligned { block, .. } => depth(std::slice::from_ref(block)),
                Block::List(list) => list
                    .items
                    .iter()
                    .map(|i| depth(&i.blocks))
                    .max()
                    .unwrap_or(0),
                Block::Grid(grid) => (grid.rows.iter().flatten())
                    .map(|c| depth(&c.blocks))
                    .max()
                    .unwrap_or(0),
                _ => 0,
            }
        })
        .max()
        .unwrap_or(0)
}

#[test]
fn hostile_html_is_quick_and_shallow() {
    let many = |s: &str| s.repeat(400_000 / s.len());
    for (name, html) in [
        ("quotes", many("<blockquote>")),
        ("quotes over blocks", many("<blockquote>\n\n")),
        ("details", many("<details><summary>x")),
        ("tables", many("<table><tr><td>")),
        ("lists", many("<ul><li>")),
        ("divs", many("<div align=center><p align=right>")),
        ("bold", format!("<p>{}", many("<b>x"))),
        ("closers", format!("<p>{}", many("</div></b>"))),
        ("open tags", format!("<div>{}>", many("<a b=\""))),
        ("mixed quotes", format!("<div>{}>", many("<a b='<a c=\""))),
        ("angles", format!("<div>{}>", many("<"))),
        ("declarations", format!("<div>{}>", many("<?<!a"))),
        ("comments", format!("<div>{}", many("<!--"))),
        ("scripts", many("<div>\n<style>\n\n")),
        ("inline svg", format!("x {}", many("<svg></svg>y"))),
        ("spaces", format!("<div>{}", many("</a   "))),
        ("attributes", format!("<img {}>", many("a=b "))),
        ("entities", format!("<p>{}", many("&amp;&lt"))),
        ("cells", format!("<table><tr>{}", many("<td>x"))),
        (
            "spans",
            format!("<table>{}", many("<tr><td colspan=99999>x")),
        ),
        (
            "long link",
            format!(
                "<p><a href=\"{}\">{}",
                "x".repeat(200_000),
                many("<b>x</b>")
            ),
        ),
    ] {
        let start = Instant::now();
        let doc = parse_file(&html);
        let took = start.elapsed();
        // Far above what any takes even unoptimized, far below what a
        // quadratic one would.
        assert!(took < Duration::from_secs(8), "{name} took {took:?}");
        assert!(depth(&doc.blocks) <= 66, "{name}: {}", depth(&doc.blocks));
        for block in &doc.blocks {
            if let Block::Grid(grid) = block {
                assert!(grid.widths.len() <= 64, "{name}");
            }
        }
    }
}

#[test]
fn elements_around_markdown_containers_count_toward_the_depth() {
    let mut text = String::new();
    for level in 0..12 {
        let quote = "> ".repeat(level);
        text.push_str(&format!("{quote}<ul><li><ul><li><ul><li>\n{quote}\n"));
    }
    text.push_str(&format!("{}word", "> ".repeat(12)));
    assert!(depth(&parse_file(&text).blocks) < 50);
    assert!(texts(&text).concat().contains("word"));
}

#[test]
fn alignment_is_set_once_and_undone() {
    let doc =
        parse_file("<div align=\"center\">\n\na\n\n<p align=\"left\">b</p>\n\n> c\n\n</div>\n\nd");
    let aligns: Vec<_> = (doc.blocks.iter())
        .map(|b| match b {
            Block::Aligned { align, block } => {
                (Some(*align), matches!(**block, Block::Quote { .. }))
            }
            _ => (None, false),
        })
        .collect();
    assert_eq!(
        aligns,
        [
            (Some(Alignment::Center), false),
            (Some(Alignment::Left), false),
            (Some(Alignment::Center), true),
            (None, false)
        ]
    );
}

/// Agents write tags they mean to be read.
#[test]
fn replies_and_prompts_show_html_as_written() {
    let text = "Use <kbd>K</kbd>\n\n<details>\n<summary>s</summary>\n</details>";
    let html = "paragraph\n  \"Use <kbd>K</kbd>\"\nhtml \"<details>\\n<summary>s</summary>\\n</details>\"\n";
    assert_eq!(outline(&parse_reply(text)), html);
    assert_eq!(outline(&parse_prompt(text)), html);
}

/// A file without HTML has the blocks its Markdown says.
#[test]
fn markdown_reads_as_it_did() {
    let text = "# A `b`\n\ntext *em*\n  \n> q\n\n- a\n\n  b\n- [x] c\n\n| a | b |\n|---|:-:|\n| 1 | 2 |\n\n\
                ```rs\nx\n```\n\n---\n\n![i](a.png)\n\nend &amp; \\*\n";
    assert_eq!(parse_file(text), markup::github::parse(text));
}
