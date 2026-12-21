---
title: Background watches
description: Ask an agent to check for new issues, page changes, or failed CI runs and tell you in the same chat.
---

A background watch checks something on a schedule and tells you in the same chat when it finds a match. If there's nothing to report, the chat stays quiet.

Ask your agent for a watch in plain words. Say how often to check and what you want to hear about.

- "Every 15 minutes, tell me about new issues in this repo that mention a startup crash."
- "Check this status page at 9 each weekday morning and tell me if it changes."
- "Check this CI run every minute. If it fails, tell me and stop watching."

## Starting a watch

The agent proposes a watch on a card in the chat. Only you can start it.

Look over the command Chasm will run on each check. It runs as you, with access to your files and the tools you're signed in to.

Check how often the watch will run and what it will report. Ask the agent to adjust the proposal if needed.

![Setup card showing the GitHub CLI command, a 15-minute schedule, and Haiku 5.5](../../assets/screenshots/watch-setup.png)
![Setup card showing the GitHub CLI command, a 15-minute schedule, and Haiku 5.5](../../assets/screenshots/watch-setup-light.png)

<p class="media-caption">This watch skips existing issues and reports new ones that describe a startup crash.</p>

If the card asks you to choose a model, pick one from the menu. When the proposal looks right, click **Start watch**. Chasm checks right away, then follows the schedule.

Checks run only while Chasm is running and your computer is awake.

## When a watch finds something

Chasm posts a card in the chat and wakes the agent to tell you what it found. Matches from the same check appear together on one card.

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

If Chasm pauses a watch, the popover explains why. Fix the problem and click **Resume** to check again right away. If the program changed, make sure you trust the new version before resuming.

To find a watch in another chat, open the command palette and choose **Watches…**. You'll see drafts, running watches, and paused watches across your current [profile](/profiles-and-history/). Select one to open its chat.
