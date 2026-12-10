# Vendored code

This crate was copied from draftmux and is maintained here. No shared
repository links them, so draftmux fixes have to be ported by hand. It was
copied with `chasm-markup`, `chasm-ui` and `chasm-editor` from the same commit.

## Source

- Repository: draftmux (`https://github.com/raine/draftmux`), MIT license, same
  author
- Commit: `092b3695ff4fd34ed75c57a6572876e3f20819a8`; the last commit to touch
  `crates/markup-view` was `e068c06f71e4626a2e2ed3e6fd1c6e3a7becfbef`
- Crate: `crates/markup-view` (`draftmux-markup-view`)

## Files

| Chasm | draftmux |
| --- | --- |
| `src/lib.rs` | `src/lib.rs`, without the parts listed below |

## Local changes

- The package is `chasm-markup-view`. `markup` and `editor` are dependency
  keys for `chasm-markup` and `chasm-editor`; `draftmux_ui` paths are
  `chasm_ui`.
- `MarkupStyle` has only the GitHub style. Removed with the Slack and Mail
  styles: `MarkupStyle::slack` and `rich_text`, the fields `margins`,
  `mention`, `url_slug`, `smart_quotes`, `blank_line`, `language_code`,
  `slack_fallbacks`, `notes` and `redline`, and the types `Margins`,
  `NoteColors` and `LanguageCode`.
- Slack's inline rendering is removed: `smart_quotes`, `mention_label`,
  `preview_user_name`, `bracketed_mention`, `url_label`, the `language_code`
  method (Slack's code block) and `Run::Mention`. `runs` splits only emoji.
- Mail's block margins are removed: `Renderer::margin` and the
  `tight_item` state it read. `gap_before` keeps only the gap rules.
- The review redline is removed: `Redline`, `RedlineColors`, `Mark`,
  `TextMark`, `Marks`, `POINT`, `field_value`, `field_segments`,
  `redline_marks`, and the renderer's `Placed` segments, `marked`,
  `shown_chars`, `trim_end`, `unreplaced` and mark bookkeeping. `segments`
  returns plain `Segment`s. `decorated_blocks` is folded into `blocks`, and
  `inline` into `InlineText::new` calls.
- `render_preview`, its footnotes (`Footnotes`, `Flash`, `jump`, `reveal`)
  and `cached_block` are removed. Code blocks and tables no longer register
  scroll handles with a block cache (`scrolls`, `scroll_handle`).
- `looks_wrapped` (a GitHub file-view heuristic) is removed.
- Clickable task checkboxes are removed: `MarkupStyle::on_task`,
  `TaskClick` and the renderer's `path`. Checkboxes only show their state.
- `init` only starts loading the highlighting grammars; the Lato and Roboto
  Mono fonts were for the Slack style.
- Tests of removed code are removed (`reveal`, mentions, URL labels);
  `splits_emoji` replaces `splits_emoji_and_mentions`.
- `drawn`, the `test-support` feature that exposed it, and the `gpui`
  test-support dev-dependency are removed; nothing in Chasm used them.

## Not copied

- `src/block_cache.rs`: measured blocks for the preview pane, which skip
  layout of unchanged offscreen blocks. A long chat list may want it.
- `assets/fonts/`: Lato and Roboto Mono, used by the Slack style.
