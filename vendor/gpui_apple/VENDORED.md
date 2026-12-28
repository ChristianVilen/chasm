# Vendored code

This is gpui's Metal renderer, which draws every frame on macOS, with a
local patch. The workspace uses it in place of the crate of the same name in
the pinned zed revision through `[patch."https://github.com/zed-industries/zed"]`
in the root `Cargo.toml`. A gpui bump needs the patch applied to the new
revision's crate, or this directory and its `[patch]` entry removed if
upstream no longer needs a texture of the window's size for paths.

## Source

- Repository: zed (`https://github.com/zed-industries/zed`), this crate under
  the Apache-2.0 license
- Crate: `crates/gpui_apple` at `b5cd310b3b54dfc659fcc06453e6358843dfe216`,
  the revision `gpui` is pinned to

## Files

`src/`, `build.rs`, `Cargo.toml` and `LICENSE-APACHE` are the crate's.

## Local changes

- `src/metal_renderer.rs` and `src/shaders.metal`: paths are drawn into a
  texture that covers the region the frame's paths take up, in steps of 256
  pixels, and is let go when no frame has needed its size for a while.
  Upstream's has the window's size, and the first path drawn, however small,
  makes it take real memory: 109 MB in a 6016×3322 window with what the GPU
  keeps beside it. The test `the_vendored_renderer_draws_the_app` in
  `chasm-app` fails if the patch is no longer used.
  The tests in this file are left out.
- `build.rs`: finds the `gpui` crate, whose types the shader header is
  generated from, with `cargo metadata`, as it isn't in a directory beside
  this one. On a host that isn't a Mac, where Metal shaders can't be compiled,
  it writes an empty `shaders.metallib`, so that `scripts/clippy-darwin` can
  type-check the crate there. A Mac host always compiles the real ones and
  fails if it can't.
- `Cargo.toml`: the dependencies the zed workspace gives are written out, and
  the tests and what only they use are left out. cargo-machete is told that
  `build.rs` uses `cbindgen`.

Each modified file carries a "Modified for chasm" comment, which the
Apache-2.0 license asks for; a file changed later gets one too.

Files here are committed without the pre-commit hook (`--no-verify`) so
they keep upstream formatting.
