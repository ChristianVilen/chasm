# Vendored code

This is the published `alacritty_terminal` crate with local patches. The
workspace uses it in place of the crates.io release through
`[patch.crates-io]` in the root `Cargo.toml`, and `chasm-shim` requires
exactly `=0.26.0`, so a newer release can't bypass the patch. Upstream fixes
have to be ported by hand.

## Source

- Repository: alacritty (`https://github.com/alacritty/alacritty`),
  Apache-2.0 license
- Crate: `alacritty_terminal` 0.26.0 from crates.io, published from commit
  `94e7c8874e526b1e67b349d9ba30ddf81669119e` (path `alacritty_terminal`)

## Files

`src/`, `Cargo.toml`, `LICENSE-APACHE` and `README.md` are the published
crate's. Not copied: `tests/` (the ref tests and their fixtures),
`CHANGELOG.md`, `Cargo.toml.orig` and the published `Cargo.lock`; the
workspace's `Cargo.lock` pins the dependencies.

## Local changes

- `src/term/mod.rs`: `Term::primary_grid` and `Term::primary_grid_mut`
  return the primary screen's grid whichever screen is active. `Term` keeps
  the inactive grid private, so without them nothing outside it can read
  primary scrollback while the alternate screen is up; the PTY shim serves
  history pages from it.
- `src/grid/row.rs`: `Row` carries a content stamp (`Row::stamp`,
  `Row::set_stamp`). The embedder sets it; every mutable access to the
  row (indexing, iteration, reset, resize helpers) clears it, and moving
  the row keeps it. The PTY shim stamps each row it renders, so after a
  scroll it re-renders only rows whose contents changed, not every row
  that moved.
- `src/grid/storage.rs`: `Storage::swap` uses `Vec::swap`. Upstream's
  version copies exactly four machine words, which no longer covers a
  whole `Row` once it has the stamp.
- `src/grid/mod.rs`: `Grid::history_dropped` counts lines removed from
  history (rotated out past the limit, cleared, or replaced with the screen
  by a reset) and `Grid::history_clears` counts clears and shortenings of
  history. The PTY shim reads them after parsing a batch of output to keep
  absolute line numbers, however many lines that batch scrolled.
- `src/event.rs`, `src/term/mod.rs`: `Event::UnhandledOsc` carries an OSC
  sequence the terminal doesn't handle (OSC 7, 9, 777 and 133 for the PTY
  shim), and `Term` answers `CSI 16 t` with the cell size in pixels. Both
  implement handler hooks of the patched `vte` in `vendor/vte`, so the shim
  reads these sequences in the terminal's own parse.
- `Cargo.toml` drops the `ref` test target, whose fixtures aren't copied,
  and adds a `cargo-machete` ignore for `rustix`, a dependency listed only to
  set its features.

Files here are committed without the pre-commit hook (`--no-verify`) so
they keep upstream formatting.
