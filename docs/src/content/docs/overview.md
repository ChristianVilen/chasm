---
title: Overview
description: Start a chat in your project, review the changes, and run a second task on another branch.
---

Chasm puts your coding agents, terminals, and diffs in one window. You can close it while an agent works and come back to the same chat and running shells.

![Chasm with a project sidebar, an agent chat above a terminal, and a diff on the right](../../../../assets/screenshot.webp)

## First session

1. [Install Chasm](/install/) and one of the [supported agents](/agents/#harnesses-and-modes).
2. Run `chasm open` in a Git repository, or choose **File → Open Project…**.
3. Click **+** beside the tabs and choose **New agent**. Pick an agent and give it a small task, like “Add a test for an empty search query.”
4. Open the [changes panel](/workspace/#changes-panel) with `⌘B` on macOS or `Ctrl+Shift+B` on Linux. Click a file to review the diff and leave comments.

Want to start a second task before the first one finishes? [Create a worktree](/worktrees/#creating-worktrees) so each agent can edit its own copy of the files on a separate branch.

## Find a shortcut or setting

See [Keys](/keys/) for keyboard shortcuts and [Configuration](/configuration/) for settings. You can also read these guides offline:

```sh
chasm docs                   # list pages
chasm docs keys              # read a page
chasm docs --search "theme"  # find a topic
```

## Troubleshooting

Run `chasm doctor` to [check your installation](/install/#check-your-installation). To share a diagnostic report, choose **Copy support info** in the command palette and paste it into a bug report. Chasm sends nothing automatically.

### Agent CLIs

If an installed agent is missing, make sure its command is on your login shell's `PATH`. Then run `chasm ctl restart` so Chasm picks up the change. Running agents and shells stay alive.

### Daemon and channels

Chasm starts a background process called `chasmd` when you open the app. If you have multiple installations, run `chasm ctl channel` to see which one your terminal is using. Each channel has its own sessions and logs, but they share [one config file](/configuration/#channel-overrides).
