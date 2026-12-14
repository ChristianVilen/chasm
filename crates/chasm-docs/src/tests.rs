use super::*;

fn page(group: &'static str, slug: &'static str, body: &'static str) -> Page {
    Page {
        group,
        slug,
        title: "Title",
        description: "What it covers.",
        source: body,
        body_start: 0,
    }
}

const WORKTREES: &str = "\
Intro about [config](/configuration/).

## Hooks

Run `post_create` after creating. See [popups](/configuration/#popups).

### Remove on merge

Set `remove_on_merge: true`.

```sh
# not a heading
see [x](/configuration/)
```

## Hooks

Second hooks section.
";

fn pages() -> Vec<Page> {
    vec![
        page("Guides", "worktrees", WORKTREES),
        page(
            "Reference",
            "configuration",
            "## Popups\n\nPopups open beside a chat.\n",
        ),
    ]
}

fn slugs(texts: &[&str]) -> Vec<String> {
    let mut seen = HashMap::new();
    texts
        .iter()
        .map(|t| github_slug(&plain_text(t), &mut seen))
        .collect()
}

#[test]
fn slugs_follow_github() {
    assert_eq!(
        slugs(&[
            "Remove on merge",
            "`chasm docs --search`",
            "What's new?",
            "Keys & bindings",
            "Ünïcode Straße",
            "snake_case-and-dash",
            "[Linked](/x/) heading",
        ]),
        [
            "remove-on-merge",
            "chasm-docs---search",
            "whats-new",
            "keys--bindings",
            "ünïcode-straße",
            "snake_case-and-dash",
            "linked-heading",
        ]
    );
}

#[test]
fn duplicate_slugs_get_numbers() {
    assert_eq!(
        slugs(&["Hooks", "Hooks", "Hooks-1", "Hooks"]),
        ["hooks", "hooks-1", "hooks-1-1", "hooks-2"]
    );
}

#[test]
fn headings_skip_code_blocks_and_closing_hashes() {
    let found: Vec<_> =
        headings("# A #\n```\n# no\n```\n~~~~\n```\n# no\n~~~~\n    # indented code\n#no\n## B\n")
            .into_iter()
            .map(|h| (h.level, h.anchor))
            .collect();
    assert_eq!(found, [(1, "a".to_owned()), (2, "b".to_owned())]);
}

#[test]
fn the_index_lists_pages_by_group() {
    assert_eq!(
        index_of(&pages()),
        "Guides\n  worktrees      Title: What it covers.\nReference\n  configuration  Title: What it covers.\n"
            .to_owned()
            + HOW_TO_READ
    );
    assert_eq!(index_of(&[]), "There are no docs pages yet.\n");
}

#[test]
fn a_page_prints_its_title_and_body_with_links_rewritten() {
    let text = show_in(&pages(), "worktrees").unwrap();
    assert!(
        text.starts_with("# Title\n\nIntro about config (`chasm docs configuration`).\n"),
        "{text}"
    );
    assert!(
        text.contains("See popups (`chasm docs configuration#popups`)."),
        "{text}"
    );
    // Code blocks keep their links.
    assert!(text.contains("see [x](/configuration/)"), "{text}");
}

#[test]
fn the_body_starts_after_the_frontmatter() {
    let source = "---\ntitle: T\ndescription: D.\n---\n\nBody\n";
    let p = Page {
        body_start: source.find("\n\nBody").unwrap(),
        ..page("G", "p", source)
    };
    assert_eq!(p.body(), "Body\n");
}

#[test]
fn a_section_runs_to_the_next_heading_at_its_level_or_higher() {
    let text = show_in(&pages(), "worktrees#hooks").unwrap();
    assert!(text.starts_with("## Hooks\n"), "{text}");
    assert!(text.contains("### Remove on merge"), "{text}");
    assert!(text.ends_with("```\n"), "{text}");
    assert_eq!(
        show_in(&pages(), "worktrees#remove-on-merge").unwrap(),
        "### Remove on merge\n\nSet `remove_on_merge: true`.\n\n```sh\n# not a heading\nsee [x](/configuration/)\n```\n"
    );
    assert_eq!(
        show_in(&pages(), "worktrees#hooks-1").unwrap(),
        "## Hooks\n\nSecond hooks section.\n"
    );
}

#[test]
fn an_unknown_anchor_lists_the_page_s_anchors() {
    assert_eq!(
        show_in(&pages(), "worktrees#hook").unwrap_err(),
        "`worktrees` has no section `hook`. Its sections:\n  worktrees#hooks\n  \
         worktrees#remove-on-merge\n  worktrees#hooks-1"
    );
}

#[test]
fn an_unknown_page_names_the_closest_ones() {
    assert_eq!(
        show_in(&pages(), "worktree").unwrap_err(),
        "There is no docs page `worktree`. Did you mean `worktrees`? Run `chasm docs` for the list of pages."
    );
    assert_eq!(
        show_in(&pages(), "configuratoin#popups").unwrap_err(),
        "There is no docs page `configuratoin`. Did you mean `configuration`? Run `chasm docs` for the list of pages."
    );
    assert_eq!(
        show_in(&pages(), "zzz").unwrap_err(),
        "There is no docs page `zzz`. Run `chasm docs` for the list of pages."
    );
}

#[test]
fn search_needs_every_word_in_one_section() {
    assert_eq!(
        search_in(&pages(), "REMOVE merge"),
        "chasm docs worktrees#remove-on-merge  Remove on merge: Set `remove_on_merge: true`.\n"
    );
    assert_eq!(
        search_in(&pages(), "popups"),
        "chasm docs worktrees#hooks  Hooks: Run `post_create` after creating. See popups (`chasm docs configuration#popups`).\n\
         chasm docs configuration#popups  Popups: Popups open beside a chat.\n"
    );
    // Words split across sections don't match.
    assert!(search_in(&pages(), "post_create second").starts_with("No docs section has all of"));
    // The title and description count for the page's intro.
    assert_eq!(
        search_in(&pages(), "covers intro"),
        "chasm docs worktrees  Title: Intro about config (`chasm docs configuration`).\n"
    );
}

#[test]
fn links_to_pages_become_commands() {
    assert_eq!(
        rewrite_links("[A](/a/) [B](/b/#c) [I](/) [W](https://x.dev/a/) ![img](/a/) [R](./rel)\n"),
        "A (`chasm docs a`) B (`chasm docs b#c`) I (`chasm docs`) [W](https://x.dev/a/) ![img](/a/) [R](./rel)\n"
    );
}

#[test]
fn a_line_starting_with_a_code_span_is_no_fence() {
    assert_eq!(headings("```foo``` is code\n## Hooks\n").len(), 1);
}

#[test]
fn code_spans_titles_and_empty_anchors_in_links() {
    assert_eq!(
        rewrite_links("Write `[H](/w/#h)` or ``[H](/w/)`` [H](/w/#h \"T\") [W](/w/#)"),
        "Write `[H](/w/#h)` or ``[H](/w/)`` H (`chasm docs w#h`) W (`chasm docs w`)"
    );
}

#[test]
fn links_with_code_in_their_label() {
    assert_eq!(
        rewrite_links("See [`chasm pane`](/popups/) and [run `x` now](/w/#h), not ``[`y`](/w/)``."),
        "See `chasm pane` (`chasm docs popups`) and run `x` now (`chasm docs w#h`), not ``[`y`](/w/)``."
    );
    assert_eq!(rewrite_links("[a](/w/ `)`"), "[a](/w/ `)`");
}

#[test]
fn html_tags_are_left_out_of_slugs() {
    assert_eq!(
        slugs(&["<kbd>Ctrl</kbd>+<kbd>C</kbd>", "a < b"]),
        ["ctrlc", "a--b"]
    );
}

#[test]
fn an_empty_page_name_suggests_nothing() {
    assert_eq!(
        show_in(&pages(), "").unwrap_err(),
        "There is no docs page ``. Run `chasm docs` for the list of pages."
    );
}

#[test]
fn search_shows_lines_as_pages_print_them() {
    // The code block's link stays; the hit line isn't the raw heading.
    assert_eq!(
        search_in(&pages(), "see configuration"),
        "chasm docs worktrees#hooks  Hooks: Run `post_create` after creating. See popups (`chasm docs configuration#popups`).\n\
         chasm docs worktrees#remove-on-merge  Remove on merge: see [x](/configuration/)\n"
    );
    assert_eq!(
        search_in(&pages(), "hooks second"),
        "chasm docs worktrees#hooks-1  Hooks: Second hooks section.\n"
    );
}

#[test]
fn the_changelog_page_is_the_repository_s_changelog() {
    let page = PAGES.iter().find(|p| p.slug == "changelog").unwrap();
    let changelog = include_str!("../../../CHANGELOG.md");
    assert_eq!(
        page.body(),
        changelog
            .strip_prefix("# Changelog\n")
            .unwrap()
            .trim_start_matches('\n')
    );
    assert!(
        show("changelog#unreleased")
            .unwrap()
            .starts_with("## Unreleased\n")
    );
    assert!(index().contains("changelog"));
}
