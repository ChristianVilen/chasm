# Vendored code

This crate was copied from draftmux and is maintained here. No shared
repository links them, so draftmux fixes have to be ported by hand.
`chasm-markup-view`, `chasm-ui` and `chasm-editor` were copied with it from the
same commit.

## Source

- Repository: draftmux (`https://github.com/raine/draftmux`), MIT license, same
  author
- Commit: `092b3695ff4fd34ed75c57a6572876e3f20819a8`; the last commit to touch
  `crates/markup` was `dbfb6fab3ad93f0155cd831a48c110ee82604076`
- Crate: `crates/markup` (`markup`)

## Files

| Chasm | draftmux |
| --- | --- |
| `src/lib.rs`, `src/github.rs`, `src/highlight.rs`, `src/source_map.rs` | the same paths |
| `tests/github.rs`, `tests/fixtures.rs`, `tests/common/mod.rs` | the same paths |
| `tests/fixtures/github/` | the same path |
| `tests/snapshots/github__*.snap`, `tests/snapshots/fixtures__github_*.snap` | the same paths |

## Local changes

- The package is `chasm-markup`. `[lib] name = "markup"` keeps the crate name
  the source and tests use.
- `lib.rs` declares only the copied modules and drops the
  `replace_shortcodes` re-export. Its module doc and `Block::Code`'s `lang`
  doc no longer describe Slack.
- `source_map.rs` drops `Node::shift_text`, `restore_crlf` and `restore_node`,
  which only the rich-text, Slack and plain-text parsers called. A doc
  comment on `locate` no longer mentions rich text.
- `tests/fixtures.rs` keeps only the GitHub fixtures; `tests/common/mod.rs`
  drops `posted`, the Slack outline.
- `indexmap`, `serde_yaml_ng`, `unicode-width` and the `pulldown-cmark`
  dev-dependency are removed with the modules that used them.
- `highlight.rs` returns `None` for code over `MAX_LEN` before its cache, so
  such code isn't kept there; the cache is a module-level thread local.

## Not copied

- Slack: `slack.rs`, `slack/mrkdwn.rs`, `emoji.rs` and `shiki.rs` (Slack's
  code languages).
- Mail and clipboard export: `rich.rs`, `rich_text.rs`, `texty.rs`,
  `plain.rs`.
- Draft tooling: `format.rs` (the markdown formatter) and `frontmatter.rs`.
- Tests of those modules and their fixtures and snapshots: `emoji.rs`,
  `format.rs`, `format_matrix.rs`, `rich.rs`, `rich_text.rs`, `slack.rs`,
  `fixtures/{format,mrkdwn,rich,slack}`.
- `source_map.rs`, `review_sources.rs` and `maps/` under `tests/`. They test
  source maps through a harness shared by every target, and walk draftmux's
  review corpus (`crates/draftmux/fixtures/review`). Among them are
  GitHub-only map tests (links, entities, escaped table pipes, code spans);
  `src/source_map.rs` keeps only its lexer unit tests.

## Copied but unused

The GitHub parser builds its blocks together with a source map, so
`source_map.rs` stays whole. Nothing in Chasm reads the maps yet:
`github::parse_mapped`, `parse_file_mapped`, `toggle_task` and
`SourceMap::locate` served draftmux's review and editable checkboxes.
