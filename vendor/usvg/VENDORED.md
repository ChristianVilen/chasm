# Vendored code

This is the published `usvg` crate, which reads every SVG chasm draws, with
a local patch. The workspace uses it in place of the crates.io release
through `[patch.crates-io]` in the root `Cargo.toml`; gpui and `resvg`
depend on it. A `usvg` release newer than 0.46.0 required anywhere in the
graph would bypass the patch, so a gpui bump that moves it needs the patch
applied to the new release. The tests in `chasm-app` named
`opens_no_file` fail without it.

## Source

- Repository: resvg (`https://github.com/linebender/resvg`), Apache-2.0 or
  MIT license
- Crate: `usvg` 0.46.0 from crates.io, published from commit
  `b8e58f5ae69d5ee5033e31549e5dd8310b836a56` (path `crates/usvg`)

## Files

`src/`, `Cargo.toml`, `LICENSE-APACHE`, `LICENSE-MIT` and `README.md` are
the published crate's. Not copied: `src/main.rs` (the command line tool),
`docs/`, `Cargo.toml.orig` and the published `Cargo.lock`; the workspace's
`Cargo.lock` pins the dependencies.

## Local changes

- `src/parser/image.rs`: the default resolver for a picture an SVG links to
  (`ImageHrefResolver::default_string_resolver`) resolves nothing. Upstream
  reads whatever file the SVG names, whole, so a drawing that names an
  endless file such as `/dev/zero` never finishes and fills memory. gpui
  reads SVGs with the default and offers no way to set another. Pictures an
  SVG holds as `data:` URLs are read as upstream reads them.
- `Cargo.toml` drops the `usvg` program and `pico-args`, which only it uses,
  and `once_cell`, which only tests that aren't in the published crate use.

Each modified file carries a "Modified for chasm" comment, which the
Apache-2.0 license asks for; a file changed later gets one too.

Files here are committed without the pre-commit hook (`--no-verify`) so
they keep upstream formatting.
