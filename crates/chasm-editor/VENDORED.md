# Vendored code

This crate was copied from draftmux and is maintained here. No shared
repository links them, so draftmux fixes have to be ported by hand. It was
copied with `chasm-markup`, `chasm-markup-view` and `chasm-ui` from the same
commit.

## Source

- Repository: draftmux (`https://github.com/raine/draftmux`), MIT license, same
  author
- Commit: `092b3695ff4fd34ed75c57a6572876e3f20819a8`; the last commit to touch
  `crates/editor` was `12ca4b6ae5f422dc720d0ab96f7e04f28c0c68bb`
- Crate: `crates/editor` (`editor`)

## Files

Every file of the crate but `src/highlight.rs`: `src/lib.rs`,
`src/buffer.rs`, `src/editor.rs`, `src/element.rs`, `src/movement.rs`,
`src/platform.rs` and `src/timing.rs`.

## Local changes

- The package is `chasm-editor`; dependents use `editor` as the dependency key.
- Markdown highlighting is removed: `src/highlight.rs`,
  `Editor::set_markdown`, and the heading, code, link and muted colors of
  `EditorStyle`. The editor is plain text; `comrak` is only a
  dev-dependency, for a test that indentation nests list items.
- `buffer.rs`'s atomic-undo test replaces the text with a literal instead of
  running draftmux's markdown formatter, and is renamed
  `replace_all_is_one_atomic_undo_step_between_typing_runs`.
- `platform::RICH_SANS`, the Mail style's font, is removed.
- Search tints are removed: `Editor::set_found` and the `found` and
  `found_current` colors of `EditorStyle`.
- `src/lists.rs`, `Editor::continue_lists` and `Editor::text_to_send` are
  added.
- Timings are enabled by `CHASM_TIMING` instead of `DRAFTMUX_TIMING`.
- The module doc no longer calls the editor draftmux's.
