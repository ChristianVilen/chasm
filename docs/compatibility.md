# Version compatibility and upgrades

What each Chasm process does when it meets one from another build. An
upgrade replaces processes at different times:

- **chasm-app** is replaced when the user quits and reopens it.
- **chasmd** can restart at any time; a newer client replaces an older one.
- **chasm-shim**, one per agent run or terminal, is never replaced: it runs
  the build that started it until its run ends. After an upgrade an older
  shim routinely talks to a newer chasmd and app.
- **chasm**, the CLI, is one process per command.

Wire rules are in the rustdoc of `chasm-protocol` (app and CLI to chasmd) and
`chasm-shim-protocol` (chasmd and app to a shim).

| Version | Where | Role |
| --- | --- | --- |
| Build ID | `chasm_build::BUILD_ID` | Diagnostic only; never refuses or replaces anything. |
| Build sequence | `chasm_build::BUILD_SEQ` | Orders builds: a newer client may replace an older chasmd, never the reverse. |
| chasmd protocol | `chasm_protocol::PROTOCOL` | Bumped for any change the previous version can't read. |
| Shim protocol | `chasm_shim_protocol::PROTOCOL` | Kept at 1; new messages are negotiated per connection with `Features` bits. |
| Database schema | `PRAGMA user_version` | Migrations only go forward. |

## App or CLI and chasmd

chasmd speaks one protocol and refuses a `Hello` whose range lacks it with
`Refused { Protocol { .. } }`. The client then:

| Client | Build vs chasmd | What happens |
| --- | --- | --- |
| App | Same or newer | Sends `ShutdownForUpgrade`; chasmd exits leaving every shim running, and the app starts its own chasmd. Once per retry, so a stale chasmd beside the app can't loop. |
| App | Older | Offers Restart Chasm (⌘R), reopening the app at its path as the new build. Never stops a newer chasmd. |
| `chasm ctl start`, `stop`, `restart` | Same or newer | As the app: chasmd is asked to exit, and `start` starts this build's. |
| `chasm ctl start`, `stop`, `restart` | Older | chasmd refuses with `OlderBuild` and keeps running. |
| Any other command | Any | Fails with the refusal. |

chasmd accepts `ShutdownForUpgrade` only from a build sequence at least its
own, on a welcomed connection or right after refusing its `Hello`. Plain
`Shutdown` works between builds of the same protocol. `Hello`, `Refused` and
`ShutdownForUpgrade` never change shape, so any later client can ask any
earlier chasmd to make way. A chasmd that finds a newer database schema
refuses to start. Downgrades aren't supported.

## chasmd or app and a shim

On start, chasmd recovers every run: it finds each live shim by its lock and
attaches with a new epoch. New runs use the `chasm-shim` beside the running
chasmd. `chasm ctl status` shows each run's shim `build_id=`.

- Both sides ignore unknown fields and send new ones only after negotiating
  their `Features` bit, so any pairing of shim protocol 1 builds works.
- A shim refuses a `Hello` from another channel, for another run, or of a
  protocol it doesn't speak (`chasm_shim_protocol::speaks`). chasmd shows a
  run whose shim it can't attach as blocked; the child keeps running and is
  never killed to make way.
- A shim protocol 2 must ship with a chasmd and app that still speak 1.

## Channels and the bundle

Binaries on different channels never talk; `chasm_core::channel` says how a
process picks its channel.

- Replace an installed bundle in one rename (`scripts/assemble-bundle` uses
  `renamex_np(RENAME_SWAP)`). Never copy over a binary inside a signed
  bundle: macOS kills the next launch of an executable whose signed pages
  changed. Running processes keep the old files.
- The LaunchAgent restarts chasmd after a crash but leaves it stopped after a
  clean exit, including `ShutdownForUpgrade`. While it's loaded, clients
  start the replacement with `launchctl kickstart`, so it stays supervised.
- `just install`, `just signing-identity` and `just upgrade-test` document
  themselves (`--help`). After a chasmd protocol bump, move
  `scripts/upgrade-test`'s default `--old` to the commit before it.
