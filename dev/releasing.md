# Releasing and self-update

Chasm updates itself from GitHub releases (`crates/chasm-update`). This page
covers what a release must contain for that to work, the keys that make it
trustworthy, and how to test the updater against a local feed.

## Before the first release

**No release key is compiled in yet.** `chasm_update::verify::RELEASE_PUBLIC_KEY`
is `None`, so every build refuses to check for updates ("this Chasm has no
release signing key"). Before the first release:

1. Generate the release key pair (`minisign -G`, or
   `cargo run -p chasm-release -- keygen DIR`).
2. Put the public key, the base64 line of the `.pub` file, in
   `RELEASE_PUBLIC_KEY`.
3. Store the secret key as a secret of the GitHub environment the release
   workflow runs in. Never commit it.

`verify::RELEASE_CODESIGN_REQUIREMENT` names Chasm's Developer ID team. Check
that it matches the certificate that signs release bundles.

### Trust model

The manifest's minisign signature protects against tampering with release
assets after publishing and with the download path. It doesn't protect
against someone who can run the release workflow, since the key lives in that
workflow's environment. On macOS the staged bundle must also satisfy the
code signing requirement, so a release key alone can't install an arbitrary
bundle.

## Versions

Every crate inherits the workspace version in the root `Cargo.toml`. A source
build reports `X.Y.Z+<hash>`. A release build is made with `CHASM_RELEASE=1`
and `CHASM_BUILD_ID=X.Y.Z` (`scripts/package` and the Linux release builder
read both), and reports exactly `X.Y.Z`. `CHASM_BUILD_SEQ` orders builds, and
an update needs both a higher version and a higher build sequence than the
running build.

Release builds never enable the `update-test` feature: it lets environment
variables replace the trust roots.

## A release

Before tagging, rename `## Unreleased` in `CHANGELOG.md` to
`## vX.Y.Z (YYYY-MM-DD)` and start a new empty `## Unreleased` above it. The
manifest takes the release date from that heading.

A release `vX.Y.Z` publishes these files as assets of the GitHub release with
tag `vX.Y.Z`, marked latest:

| File | Contents |
| --- | --- |
| `chasm-X.Y.Z-macos-aarch64.tar.gz` | `Chasm.app/` at the root, signed and notarized |
| `chasm-X.Y.Z-linux-x86_64.tar.gz` | `chasm-linux/` from `scripts/release-linux` |
| `CHANGELOG.md` | the repository's changelog at the tag |
| `manifest.json`, `manifest.json.sig` | from `chasm-release manifest` |

Create the macOS archive with the system `tar` (bsdtar):

```sh
COPYFILE_DISABLE=1 /usr/bin/tar -czf chasm-X.Y.Z-macos-aarch64.tar.gz -C <dir> Chasm.app
```

The bundle's helper script `chasm-file-picker` keeps its code signature in
`com.apple.cs.*` extended attributes. bsdtar stores them as PAX records, and
the updater restores exactly those. `COPYFILE_DISABLE=1` keeps AppleDouble
`._` files out. An archive without these records fails code signature
verification once staged. Release archives
must contain only directories and regular files: the updater refuses links
and devices.

Then, in a directory holding the archives and `CHANGELOG.md`:

```sh
cargo run -p chasm-release -- manifest DIR --version X.Y.Z \
  --build-seq "$CHASM_BUILD_SEQ" --key release.key
```

This writes `manifest.json` (version, build sequence, date, protocol, and
each file's name, size and SHA-256) and `manifest.json.sig`. It checks the
changelog's format and refuses a key other than the compiled-in release key
unless given `--test-key`.

## How clients find releases

The updater reads `https://github.com/raine/chasm/releases/latest/download/manifest.json`
only for the latest version, then fetches every file pinned to that tag
(`releases/download/vX.Y.Z/…`). It verifies the signature before parsing
the manifest, and each file's size and SHA-256 before using it. A missing
latest manifest means no release yet. State lives in the channel's data
directory under `update/` (`state.json`, `update.lock`, `downloads/`).

On macOS only a stable-channel `Chasm.app` in a writable directory updates
itself. The release is extracted next to it, checked (Info.plist, code
signature, each binary's `--version`), and swapped in with
`renamex_np(RENAME_SWAP)`. The previous bundle waits in
`.chasm-update-previous/` until the new build next runs. On Linux the
release's own `install` reinstalls the tree with the options recorded in
`.chasm-channel` and `.chasm-links`. Then the new build's `chasm ctl upgrade`
replaces chasmd. Shims keep running.

## Testing against a local feed

Build with the test feature and a release identity:

```sh
CHASM_RELEASE=1 CHASM_BUILD_ID=0.2.1 CHASM_BUILD_SEQ=<n> \
  cargo build --release -p chasm -p chasm-daemon -p chasm-shim --features chasm/update-test
```

Lay a feed out as GitHub does (`latest/download/manifest.json` and
`download/vX.Y.Z/<files>`), sign it with a key from `chasm-release keygen`
and `--test-key`, and point the build at it:

```sh
CHASM_UPDATE_FEED=http://127.0.0.1:8000  # or file:///path; plain http only on loopback
CHASM_UPDATE_PUBKEY=<public key line>
CHASM_UPDATE_CODESIGN_REQUIREMENT='identifier "fi.zendit.chasm"'  # macOS, for locally signed bundles
```

`CHASM_UPDATE_FEED` works in every build, since the signature still applies.
The other two only work with `update-test`. Use a throwaway `CHASM_CHANNEL`
and bundle path, never the installed Chasm.

`crates/chasm-update/tests/update.rs` does this in-process with a loopback
server, stub executables and temporary installations.
