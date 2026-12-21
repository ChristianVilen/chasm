---
title: Background watches
description: Ask an agent to check issues, pages, or CI runs on a schedule and wake the chat when something matches.
---

A background watch checks something on a schedule and tells you in the same chat when it finds a match. Checks that find nothing stay silent and do not add sessions to the sidebar or History.

Ask your agent in plain words, for example:

- "Every 15 minutes, tell me about new issues in this repo that mention a startup crash."
- "Check this status page every weekday at 9:00 and let me know when it changes."
- "Watch this CI run every minute and tell me if it fails. Stop after the first report."

If you only want to see CI status for a worktree's PR, the sidebar tracks it automatically without a watch (see [Worktrees](/worktrees/)). Use a watch when you want the agent woken on a failure.

## Proposing and reviewing a watch

An agent can propose a watch, but only you can start it. When you ask for one, the agent creates a draft and shows a setup card in the chat.

Review the setup card before clicking **Start watch**:

- **Sources:** The exact command Chasm will run (resolved executable path and literal arguments), what one scan covers, and which fields reach the checking model. Without a model, it shows what fields it compares or how items are told apart (including when the whole output counts as one item and reports at most once).
- **Reports** and **Match:** What triggers a report and, when a model judges results, the one-sentence condition an item must meet.
- **Checks** and **Ends:** How often checks run and when the watch stops (when you stop it, after its first report, after a fixed number of checks, or after a set duration).
- **Model:** The Claude Code, Codex, or Pi model that evaluates non-empty scans. When the draft leaves the model unset or the chosen model is unavailable, pick one from the menu on the card. When **Model** shows **None**, the command filters results without a checking model, though any findings still go to the chat's agent.
- **Known** and **Replaces:** Any already-seen or ignored items, and an earlier running watch that starting this one will replace. Any caveats the agent flagged about the source appear as warnings below the fields.

Each source command runs directly (no shell) as your user account, in an empty scratch directory outside your worktree, using the environment of the chat's [profile](/profiles-and-history/) (without agent logins or `CHASM_*` variables) and a 90-second limit per check. Because it runs as you, it can still read your files and use tools you are signed in to, so check what the command can access before starting.

If something blocks starting, such as a missing program or an unset model, the card lists the problem and disables **Start watch**. Once fixed, click **Check again** to re-verify, click **Cancel** to discard the draft, or ask the agent in chat to revise it.

## Schedules and what gets reported

Watches run on either a fixed interval (from 1 minute to 30 days) or clock times in your machine's local time zone, such as weekdays at 9:00. Clock-time watches adjust automatically if your system time zone changes.

Every watch runs its first check right when you start it, then follows its schedule. Whether that first successful check can report immediately depends on what the watch tracks, shown under **Reports** on the setup card. Watches without a model drop "that match" (for example, **New items**).

| Reports | First successful check | Later checks |
| --- | --- | --- |
| New items that match | Records current items silently as a starting point | Reports newly seen items that qualify, once each |
| Each matching item once, current ones too | Reports items that already qualify | Reports each remaining item the first time it qualifies |
| Changes to items that match | Records current items silently | Reports known items whose tracked fields changed and qualify |
| Items that start to match | Records current state silently | Reports items that previously did not match and now do |

## When a watch finds something

When a check finds matching items, Chasm posts a finding card in the chat with the watch title, the match or change count, the time, each item's summary, and, when a model judged it, why it matched. If more than three items matched in one check, click **Show N more** to expand the rest. While the watch is still running, the card includes a **Stop watch** button.

Chasm also wakes the chat's agent with the findings so it can tell you what came in. If the agent is busy with a turn, the wake waits in the queue until that turn finishes, and findings arriving meanwhile join the same wake. If you send a message first or the agent cannot start right now, the findings go with your next message. The agent's reply brings the chat to your attention like any finished turn.

## Checking status and managing watches

When a chat has an active or paused watch, a search icon with the watch count appears in the chat header and changes to a warning color if a watch paused because of a problem. Click it to open the watch popover, which shows:

- Current state and the next scheduled check time (or **Checking now** while a check runs)
- Schedule, check count, model, and up to five recent check outcomes
- **Pause**, **Resume**, and **Stop** controls for each watch

To see drafts, active watches, and paused watches across every chat in the active profile, open the command palette (`⇧⌘P` on macOS, `Ctrl+Shift+P` on Linux/Windows) and run **Watches…**. When any watch in the profile is paused, the palette shows the paused count beside the entry. Selecting a watch opens its chat and, for running watches, opens its header popover.

You can also ask the agent in chat to pause, resume, stop, or replace a running watch. Asking to change a running watch creates a new draft that replaces the current one once you start it. Only **Resume** in the popover accepts a program that changed since review.

Archiving a chat ends all of its watches.

## Why a watch pauses and how to resume

Chasm retries temporary failures before pausing. It pauses immediately when a source needs a sign-in, a program changes, the checking model is unavailable, or a source setup is unsupported.

| Why it paused | What happened | How to resume |
| --- | --- | --- |
| Failed checks | Three checks in a row failed (command errors, network issues, rate limits, timeouts, or invalid output). Chasm retries after 1 minute and again after 5 minutes (or on the next scheduled check if sooner) before pausing. | Fix the failing command or wait out the outage, then click **Resume**. |
| Uncertain results | Three complete scans in a row returned only uncertain results from the checking model. | Ask the agent for a replacement with tighter criteria, or click **Resume** to try again. |
| Source is blocked | A source command exited with a recognized sign-in error (such as `unauthorized` or `not logged in`). | Sign in to that tool for the chat's profile, then click **Resume**. |
| Program changed | A source's pinned executable changed or went missing on disk since review, such as after a CLI upgrade. | Confirm the updated binary is expected, then click **Resume** to accept and re-pin it. If the program was removed, ask the agent to propose a replacement. |
| Checking model unavailable | The chosen harness or model could not run or needed a sign-in. | Fix the harness login or installation and click **Resume**, or ask the agent to propose a replacement with another model. |
| Source isn't supported | A source setup could not be used. | Ask the agent to propose a fixed replacement. |

Clicking **Resume** runs a check right away, keeps the watch's memory of previously seen items, and re-pins any changed executable to its current file on disk. If a paused watch has already expired or reached its check limit, **Resume** is unavailable; ask the agent to propose a new watch.

## Limits

- **Daemon running and machine awake:** Checks are run by `chasmd`, so closing the Chasm window does not stop watches, while stopping `chasmd` or sleeping your computer does. Checks missed while asleep or stopped collapse into a single check. After waking from sleep, checks wait 2 minutes so the network can reconnect.
- **Binary-only pinning:** Chasm verifies the top-level program's path and contents before each check, not scripts passed as arguments to an interpreter such as `sh` or `python`.
- **One scan's reach:** Each check sees only what its source command returns (listed under **Covers** on the setup card). If more items arrive between checks than one scan retrieves, older items can be missed.
- **Item memory:** A watch remembers up to 50,000 seen items. Older items it forgets can trigger another report if they reappear.
