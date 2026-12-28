---
title: Background watches
description: Ask an agent to check for new issues, page changes, or failed CI runs and tell you in the same chat.
---

A background watch checks something on a schedule. When it finds a match, it tells you in the same chat and wakes the agent, which can act on it right away. If there's nothing to report, the chat stays quiet and the agent isn't used.

Ask your agent for a watch in plain words. Say how often to check, what you want to hear about, and what the agent should do then.

- "Every 15 minutes, tell me about new issues in this repo that mention a startup crash."
- "Check my open issues every 10 minutes. When one gets an answer, rebuild and test again."
- "Check this status page at 9 each weekday morning and tell me if it changes."
- "Check this CI run every minute. If it fails, tell me and stop watching."

A watch belongs to its chat and stops if you archive it. To compare watches, [automations](/automations/), and [heartbeats](/agents/#heartbeats-and-wake-ups), see [Agents that start later](/agents/#agents-that-start-later).

## Starting a watch

The agent starts the watch. It checks right away, then follows the schedule. A card in the chat shows how often it checks, what it reports, and the command Chasm runs. The command runs as you, with access to your files and the tools you're signed in to.

![Watch card showing a 15-minute schedule, Haiku 5.5, and the GitHub CLI command](../../assets/screenshots/watch-card.png)
![Watch card showing a 15-minute schedule, Haiku 5.5, and the GitHub CLI command](../../assets/screenshots/watch-card-light.png)

<p class="media-caption">This watch skips existing issues and reports new ones that describe a startup crash.</p>

Click **Pause** or **Stop** on the card at any time. To change what a watch checks or how often, ask the agent. It replaces the watch with a new one.

Some watches use a model to decide what matches. Name one if you have a preference. Otherwise Chasm picks a small, cheap one that your agent offers.

Checks run in Chasm's background daemon, so closing the window doesn't stop them. While your computer sleeps, checks pause and run once about two minutes after waking. After a restart, checks resume once you open Chasm. Watches in a chat on a [server](/servers/) keep running while your computer is asleep or offline.

## When a watch finds something

Chasm posts a card in the chat and wakes the agent to tell you what it found or act on it. Matches from the same check appear together on one card.

![Finding card for issue #482, a crash on first launch after upgrading to 2.4](../../assets/screenshots/watch-finding.png)
![Finding card for issue #482, a crash on first launch after upgrading to 2.4](../../assets/screenshots/watch-finding-light.png)

<p class="media-caption">The card shows why the issue matched. Use Stop watch to end the checks.</p>

You can follow up in the same chat. For example, ask "Does this look like the crash we fixed last week?"

## Managing watches

Click the magnifying glass next to the watch count in the chat header to see recent checks and when the next one is due.

![Watch popover with five recent checks and Pause and Stop controls](../../assets/screenshots/watch-status.png)
![Watch popover with five recent checks and Pause and Stop controls](../../assets/screenshots/watch-status-light.png)

<p class="media-caption">The watch reported issue #482 at 15:15. It saw the same issue at 15:30 and stayed quiet.</p>

- **Pause** suspends checks until you click **Resume**.
- **Stop** ends the watch.
- **Archiving the session** stops its watches too. Undo the archive or [restore the session](/profiles-and-history/#restoring-archived-sessions) and they go on from their next check.

A small clock in the sidebar marks every session with a watch, CI watch, heartbeat or wake-up running, so you know its agent may start by itself. Rest the pointer on it to see which, such as "Wakes at 14:30" or "Watching CI". Paused ones don't count.

To find a watch in another chat, open the command palette and choose **Watches…**. You'll see running and paused watches across your current [profile](/profiles-and-history/). Select one to open its chat.

## When a check fails

A watch keeps going when you're offline, a service limits requests, or a check takes too long. It tries again after a minute, then after five, then at its usual times. Updating a program that a watch runs doesn't interrupt it.

Chasm pauses a watch when it needs you or the agent:

- A command or the checking model needs you to sign in.
- The checking model isn't available.
- Checks keep failing for another reason, such as an error in the command or output Chasm can't read. A new watch pauses after three failures. One that has worked before pauses only after failing for a day.
- The model stays unsure about everything it finds for as long.

The chat shows a card with the reason, and Chasm wakes the agent once so it can fix the problem or tell you what to do. Click **Resume** to check again right away.
