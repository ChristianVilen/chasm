---
title: Install
description: Installation instructions, coming with the first official release.
---

TODO: installation instructions will be added with Chasm's first official release, starting with macOS.

## Updating

A release installation of Chasm (`Chasm.app` on macOS, a tree the Linux archive's `install` made) updates itself:

```sh
chasm update            # show the release notes of every newer release, then install the latest
chasm update --yes      # install without asking
chasm update --check    # only say whether a newer release exists (exit 0 if one does, 1 if not)
chasm changelog         # the release notes of this Chasm and the releases before it
chasm changelog --since 0.2.0
```

`chasm update` checks the release's signature and checksums before installing, replaces the installation in one step, and restarts `chasmd` into the new build. Agents and terminals keep running. If the app is open, quit and reopen it to use the new version.

A Chasm built from source updates from its checkout instead: `git pull`, then `just install`.
