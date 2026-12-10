# Version compatibility and upgrades

Chasm runs as four kinds of process, and an upgrade replaces them at
different times:

- **chasm-app**: the window. It is replaced when the user quits and reopens it.
- **chasmd**: the daemon behind every client. It can be restarted at any time,
  and a newer client restarts it.
- **chasm-shim**: one per agent run or terminal, holding the child process. A
  shim is never replaced. It keeps running the build that started it until
  its run ends.
- **chasm**: the CLI, one process per command.

So after an upgrade, an older shim routinely talks to a newer chasmd and app.
This page says what each process does when it meets one from another
build. The wire rules that make this work are in the rustdoc of
`chasm-protocol` (app and CLI to chasmd) and `chasm-shim-protocol` (chasmd and
app to a shim).

## Versions

| What | Where | Changes when |
| --- | --- | --- |
| Build ID | `chasm_build::BUILD_ID` | Any source changes. Diagnostic only: a different build ID alone never refuses or replaces anything. |
| Build sequence | `chasm_build::BUILD_SEQ` | Every build. Orders builds, so that a newer client can replace an older chasmd and an older one can't replace a newer chasmd. |
| chasmd protocol | `chasm_protocol::PROTOCOL` | Any change a client of the previous version can't read, such as a removed or retyped field. Within a version, messages only gain optional fields. |
| Shim protocol | `chasm_shim_protocol::PROTOCOL` | The same rule. New messages are negotiated per connection with `Features` bits rather than by a version bump. |
| Database schema | `PRAGMA user_version` of `chasm.sqlite` | Migrations only go forward. |

## On a mismatch

### App or CLI and chasmd

Every connection starts with `Hello`, which carries the client's protocol
range and build sequence. chasmd speaks one protocol version. It refuses a
`Hello` whose range lacks it with `Refused { Protocol { min, max, build_id,
build_seq } }`, and the client then acts on that:

| Client | Its build compared with chasmd's | What happens |
| --- | --- | --- |
| App | Same or newer | It connects again, repeats `Hello` and, refused again, sends `ShutdownForUpgrade`. chasmd stops, leaving every shim running, and the app starts the new chasmd and connects to it. It does this once until the user retries, so a stale chasmd binary beside the app can't make it loop. |
| App | Older | It says Chasm was updated and offers Restart Chasm (⌘R), which opens the app at its path, now the new build, and quits this one. It never stops a newer chasmd. Drafts are saved only through chasmd, so edits it hasn't saved hold the restart once, with a notice. |
| `chasm ctl start`, `chasm ctl stop`, `chasm ctl restart` | Same or newer | The same as the app: chasmd is asked to exit. `start` then starts this build's chasmd and waits for it to recover. `restart` leaves a chasmd of another protocol to `start`, so it follows the same build-sequence rules. |
| `chasm ctl start`, `chasm ctl stop`, `chasm ctl restart` | Older | chasmd refuses with `OlderBuild` and keeps running, and the command fails. |
| Any other `chasm` command that contacts chasmd | Any | The command fails with the refusal. It doesn't replace chasmd. |

chasmd accepts `ShutdownForUpgrade` from a connection it welcomed, or right
after refusing that connection's `Hello` for its protocol, and only from a
build sequence at least its own. Plain `chasm ctl stop` against a chasmd of
the same protocol sends `Shutdown`, which any build may send. A chasmd that
finds a database schema newer than it knows refuses to start, so an older
chasmd never runs on data a newer one has migrated.

`just package` takes the build sequence from `CHASM_BUILD_SEQ`, or the commit
time of `HEAD`. Packages meant to replace each other need increasing values.

The `Hello`, `Refused` and `ShutdownForUpgrade` messages keep their shape
across protocol versions, so any later client can still ask any earlier
chasmd to make way.

### chasmd or app and a shim

A shim outlives the chasmd and the app that started it. When chasmd starts it
recovers every run: it finds each live shim by its lock and attaches to it
with a new epoch, and the shim keeps running its own build for the rest of
the run. New runs start with the `chasm-shim` beside the running chasmd, which
after an upgrade is the new one. `chasm ctl status` shows each run's shim
build as `build_id=`.

- Within shim protocol 1 both sides ignore fields they don't know. They send
  a new message or field only when the connection negotiated its `Features`
  bit, so every pairing of builds works, whichever side is newer.
- A shim refuses a `Hello` from another channel or for another run.
- A shim refuses a `Hello` of a protocol it doesn't speak with
  `UnsupportedProtocol`, and chasmd and the app don't attach to a shim whose
  `HelloAck` names one they don't speak; chasmd shows its run as blocked.
  `chasm_shim_protocol::speaks` says which versions a build speaks.
- A shim protocol 2 must ship with a chasmd and app that still speak 1 to the
  shims already running. A shim that can't be attached keeps its child
  running, and chasmd shows the run as blocked; it is never killed to make
  way.

### Channels

Every binary resolves its channel, and binaries on different channels never
talk to each other. A process takes the first of:

1. `CHASM_CHANNEL`. The app, `chasm ctl start` and the LaunchAgent set it for
   the chasmd they start, and chasmd sets it for the shims and commands it
   starts, so a `chasm` run inside a session reaches that session's chasmd.
2. `ChasmChannel` in the `Info.plist` of the `.app` bundle holding the
   executable, symlinks resolved. `just package` sets it to `stable`.
3. The build default: `stable` for a release build, `dev-<checkout>` for a
   debug build.

A shim takes its channel from its run's `intent.json` instead, so it stays
on the channel it started on.

## Installing

`just install` builds the release bundle and installs it at
`~/Applications/Chasm.app`, and running it again upgrades it: it puts the
bundle in place as below, then installs or refreshes the LaunchAgent,
which restarts chasmd as the new build, and waits until chasmd has
recovered the sessions, listing any it couldn't. If `~/.local/bin` exists, it links the bundle's CLI there
as `chasm`, unless that name is taken by something else. `--channel NAME`
installs `Chasm (NAME).app` with a `chasm-NAME` link, `--dest DIR` and
`--bin-dir DIR` move the bundle and the link, and `--no-build` packages
the binaries already in `target/release`.

`just uninstall`, with the same options, unloads the LaunchAgent, stops
chasmd, and removes the link and the bundle. Running sessions keep going,
and the channel's data stays where `chasm ctl channel` says.

### Signing

macOS keys privacy permissions (Documents, Desktop, iCloud Drive, the
media library and so on) to an app's designated requirement, and the
agents and shells that Chasm starts ask as Chasm. An ad hoc signed
bundle's requirement is the hash of that build,
so macOS asks again after every install. Run this once per Mac:

```sh
just signing-identity
```

It creates a self-signed code signing certificate, "chasm local signing",
in the login keychain, and lets `codesign` use its key without asking.
`just install`, `just package` and `scripts/dev-bundle` then sign every
executable in the bundle with it, so each build's requirement is the same
(its identifier and that certificate) and permissions granted once carry
over to later builds. The first launch after switching from ad hoc
signing asks for each permission one last time. Without the identity the
bundle is signed ad hoc and the build says so.
`CHASM_SIGNING_IDENTITY` names another identity, and
`CHASM_SIGNING_IDENTITY=-` signs ad hoc.

## Crash reports

Every Chasm binary writes a panic's message and backtrace to stderr and to
`<data>/crashes/<time>-<binary>-<pid>.txt`, whatever `RUST_BACKTRACE`
says; the channel keeps the newest 50. Release builds have line tables,
and the bundle ships each binary's `.dSYM` next to it in
`Contents/MacOS`, so frames name `file:line`. `just install-lean`
(`--no-symbols`) leaves them out, for a bundle about 270 MB smaller
whose frames name only functions; the panic's own `file:line` is still
recorded. The app shows a banner at
its next launch for reports it hasn't shown, and `chasm ctl crashes` lists
them, followed by macOS's reports of Chasm crashes that aren't panics
(abort, SIGSEGV) from `~/Library/Logs/DiagnosticReports`.
`CHASM_TEST_PANIC=<binary>` makes that binary panic at startup, to test
this.

## Upgrading an installed bundle

Replace the whole bundle in one rename. `scripts/assemble-bundle`, which
`just package` uses, does this with `renamex_np(RENAME_SWAP)`. Running
processes keep the old bundle's files, and the next launch at the same path
gets the new one. Don't copy over a binary inside a signed bundle: macOS
kills the next launch of an executable whose signed pages changed in place.

After the swap, the next app launch or `chasm ctl start` finds the old chasmd
refusing its protocol, or serving it if the protocol didn't change, and
proceeds as in the table above. Sessions keep running throughout.

The optional LaunchAgent (`chasm ctl launch-agent install`) starts chasmd at
login and restarts it after any unsuccessful exit, such as a crash or `kill
-9`. It runs the chasmd at the bundle's path, so a swapped bundle needs no
new registration. It leaves chasmd stopped after a clean exit, which includes
`ShutdownForUpgrade`. While it is loaded, the app and `chasm ctl start` start
the replacement through it with `launchctl kickstart`, so the new chasmd is
supervised too. Without it, they start chasmd as their own detached child.

Downgrades aren't supported. An older chasmd refuses a migrated database, and
an older client of another protocol can't stop a newer chasmd.

## Testing an upgrade

`just upgrade-test` builds the binaries of the last commit before the
latest chasmd protocol bump in a temporary worktree, starts an agent session
and a terminal with them on a throwaway channel, and swaps this checkout's
binaries into their place. It then checks that the new `chasm ctl start`
replaces the old chasmd, that both runs reattach with their original shims
and children, that a new prompt gets a fresh answer from the old agent, and
that the old `chasm` can't take the channel back. After the next protocol
bump, point its default `--old` at the commit before that bump.
