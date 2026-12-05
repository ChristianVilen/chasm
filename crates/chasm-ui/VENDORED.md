# Vendored code

This crate was copied from draftmux and is maintained here. No shared
repository links them, so draftmux fixes have to be ported by hand. It was
copied with `chasm-markup`, `chasm-markup-view` and `chasm-editor` from the same
commit.

## Source

- Repository: draftmux (`https://github.com/raine/draftmux`), MIT license, same
  author
- Commit: `092b3695ff4fd34ed75c57a6572876e3f20819a8`; the last commit to touch
  `crates/ui` was `556d9acdb1cdad0d3d0064b82b874d5d61ddd1bd`
- Crate: `crates/ui` (`draftmux-ui`)

## Files

| Chasm | draftmux |
| --- | --- |
| `src/lib.rs`, `src/assets.rs`, `src/inline_text.rs`, `src/menu.rs`, `src/selectable.rs`, `src/system.rs`, `src/system_other.rs`, `src/theme.rs` | the same paths |
| `assets/icons/check.svg`, `assets/icons/alert-*.svg` | the same paths |

The alert icons are GitHub's octicons (Primer, MIT).

## Local changes

- The package is `chasm-ui`. `editor` is a dependency key for `chasm-editor`.
- `lib.rs` declares only the copied modules, and its module doc no longer
  calls the crate draftmux's.
- `assets.rs` keeps only the checkbox and alert icons, which the markdown
  renderer draws.
- The `tempfile` dev-dependency is removed with `file_watch`.
- `tokens.rs` is Chasm's own: the prototype's design tokens. `theme.rs` has
  one dark `Palette` built from them, pruned to the fields Chasm's widgets
  read, without draftmux's light palette or Reduce Transparency tints, and
  `menu.rs` draws menus with the prototype's colours, edge, shadow, radii
  and text size.

## Copied but unused

`inline_text.rs` is unchanged. Its layout, hit-testing and painting carry
features only draftmux's removed renderer paths used: review marks
(`Segment::mark`, `SegmentMark`, `MarkHandlers`, `HunkClick`,
`InlineText::marks`), Slack's blank-line height (`InlineText::blank_line`)
and chip icons (`Chip::icon`, `Icon`). Removing them would mean editing the
element's layout and paint code rather than deleting whole features.
`selectable.rs` likewise keeps draftmux's tracked ranges, find highlights,
flashes and marks.

## Not copied

- `activity.rs`, `bounce.rs` (rubber-band scrolling), `file_watch.rs`,
  `fold.rs`, `scrollbar.rs` and `tooltip.rs`: nothing in Chasm uses them yet.
- Every other icon, with its constant and `ASSETS` entry: agent logos, tool,
  toast, spinner, Slack and window chrome icons.
