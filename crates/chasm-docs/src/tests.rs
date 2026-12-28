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
fn links_with_code_in_their_label() {
    assert_eq!(
        rewrite_links("See [`chasm pane`](/popups/) and [run `x` now](/w/#h), not ``[`y`](/w/)``."),
        "See `chasm pane` (`chasm docs popups`) and run `x` now (`chasm docs w#h`), not ``[`y`](/w/)``."
    );
    assert_eq!(rewrite_links("[a](/w/ `)`"), "[a](/w/ `)`");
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
