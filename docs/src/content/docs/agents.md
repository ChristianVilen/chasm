---
title: Agents
description: Run Claude Code, Codex, Antigravity, Pi, and OpenCode in one native chat UI, with queued prompts, approvals, rewind, forks, and side chats.
---

Chasm puts Claude Code, Codex, Antigravity, Pi, and OpenCode behind a single native chat interface. Every harness shares the same composer, shortcuts, [changes panel](/changes/), and session tools, so switching between agents feels like switching models rather than switching apps.

Session transcripts are stored locally and stay visible and searchable at all times, while the underlying agent process starts only when needed, such as when you send a prompt or a [background watch](/watches/) wakes it. You can keep dozens of sessions open across [worktrees](/worktrees/) without idle agents eating memory.

On macOS, agents can also build, launch, and test iOS apps on a per-worktree [device](/devices/) shown beside the chat.

## Harness, model and permissions

Before sending your first message in a new session, pick which harness to run from the agent selector in the composer. Once a conversation is underway, you can still change settings from the composer footer or the command palette:

- **Model:** switch models mid-session without losing context.
- **Permission mode:** choose how much autonomy the agent has (such as Default, Accept edits, Plan, Auto, or Bypass permissions, depending on the harness).
- **Reasoning effort & speed:** adjust thinking effort and speed tiers where supported by the model.

### What new chats start with

A new chat starts with the model and reasoning effort you last picked for its harness, in any project. A pick in a running chat counts too, so a one-off switch carries over to the next new chat. An effort is remembered with the model you picked it for. Until you pick, a new chat follows the harness's own settings, and picking the harness's default model or effort again goes back to them. If a remembered model is no longer available, new chats use the harness's default. Each [profile](/profiles-and-history/) remembers its own picks.

Agents started with `chasm agent new`, by another agent or from a GitHub action don't use your last pick: without a model or effort of their own, they follow the harness's settings.

## Working in the composer

Type `/` at the start of a prompt for harness commands, skills, and Chasm's built-in commands like `/clear`, `/new`, `/compact`, `/merge`, `/rebase`, `/pr`, `/worktree`, and `/coordinator`.

To quote an agent's reply, highlight the text and press `>` (or click the floating quote button). It goes into your draft as a blockquote.

### Files, images and long text

Drag and drop files, paste screenshots, or use the file picker to attach images and videos. Type `@` to reference files in the current worktree. The first match is chosen: `Enter` adds it, and `Tab` opens a folder. You can also [add text you select in a terminal](/terminals/#send-output-to-an-agent).

Long pasted text collapses into a chip. Press `⇧⌘V` (macOS) or `Ctrl+Shift+V` (Linux/Windows) to paste it inline as plain text. When a prompt's text and pastes come to more than 100,000 bytes together, its largest pastes go to the agent as files with a short excerpt, and their chips say **Goes as a file**; a message longer than that by itself does too. The agent can read these files without asking.

### Chats and worktrees

The `@` list also has other chats and worktrees, after the first few files, so the agent can look them up. It starts with the current project's, latest first. Typing filters by name and also finds those of other projects. Archived chats aren't listed. Leave out the spaces of a name with several: `@fixlogin` finds "Fix the login page". `⌘`-clicking a chat or worktree in the sidebar (`Ctrl`-click on Linux/Windows) adds the same reference.

### Issues and pull requests

Type `#` to refer to one of the project's own GitHub repository. The open ones Chasm has read show at once. Type a number, as in `#123`, or words from the title, with `-` for a space: `#invoice-total`. When you pause, Chasm looks on GitHub for others, closed and merged ones too. Press `↑` or `↓` to choose one and `Enter` to add it, or `Tab` to add the first. Until you choose, `Enter` sends the prompt as you typed it, so you can write `fixes #123`. The agent receives the number, title and link, and whether it is an issue or a pull request. Click the reference in a sent message to open it on GitHub. This needs `gh` signed in, and a project whose [GitHub setting](/configuration/#github-issues-and-pull-requests) isn't `off`.

### Image markup

Click any pasted or dropped image in your draft to open Chasm's markup overlay before sending. You can annotate screenshots with:

- **Arrows, boxes, and highlights** to point at specific UI elements
- **Numbered callouts** with text notes that are sent alongside the image so the agent knows what each mark refers to

Marks stay editable until you send the prompt, so you can reopen an attached image and tweak your annotations at any time. Inside the markup overlay, single-key shortcuts switch tools (`V` move, `A` arrow, `R` box, `H` highlight, `T` callout, `C` color) and `⌘↩` (`Ctrl+Enter` on Linux/Windows) saves your edits.

### Queued prompts

While an agent is running, `⌥Enter` (`Alt+Enter`) queues your message. Queued prompts are listed above the composer and sent one by one as turns end. You can reorder them, send one right away or remove one. After removing one, **Undo** puts it back in its place.

To change a prompt you've queued, click **Edit** on its row, or press `⌥⇧Enter` (`Alt+Shift+Enter`) to edit the latest one. The composer shows the prompt, attachments included, and sets your draft aside until you're done. `Enter` saves the prompt in its place and `Esc` cancels. Saving never answers an open request.

If the prompt's turn comes while you're editing it, it waits, along with the prompts behind it. Prompts ahead of it are sent as usual. After 10 minutes without a change, the queue moves on and the prompt is sent as it was before the edit. This also applies if you switch to another chat or quit Chasm. If a prompt is sent or removed while you have unsaved changes to it, your version goes to the session's stashed drafts.

You can only edit your own prompts, not those queued by other agents or by Chasm.

### Context and usage

Hover over the context meter beside the send button to see how full the context window is and how many tokens the chat has used over all its turns. With agents that report a cost, it also shows their estimate at API prices, which isn't what a subscription charges.

### Run a command from a reply

When a reply has a code block of shell commands, click **Run in terminal** (▷) at its top right. A terminal opens to the right of the chat, in the chat's directory, and runs the commands in your usual shell. The keyboard goes to the terminal, so you can answer if a command asks for something, such as a password. The shell stays open afterwards, with the commands in its history.

- The next command you run from the same chat goes to the same terminal if its shell is waiting at an empty prompt. Otherwise, a new terminal opens below it, so nothing is typed into a program that's still running.
- If the block shows `$ ` prompts and output, only the commands run. Comments are left out too.
- Several commands run in order, as if you'd pasted them.
- In a chat on a server, the commands run on that server.

The button is on blocks marked as a POSIX-style shell or fish, such as `sh`, `bash`, `zsh`, `fish` or `console`, once the block is complete. It's missing when Chasm can't tell commands from output, when a command isn't finished, such as an open quote, and when the block has something you might not see, such as invisible characters or a very long line. It's also missing when the chat's worktree is gone.

To run a command somewhere else, [copy it](/keyboard-shortcuts/#copying-the-agents-last-command) instead.

## Approvals and questions

When an agent wants to run a shell command or edit files outside its current permission mode, Chasm pauses the turn and shows an inline approval card right above the composer. You can approve or deny the action directly from the card, or with `<prefix> y` and `<prefix> u` (see [Keyboard shortcuts](/keyboard-shortcuts/#answering-approval-requests)). You can also adjust the session's permission mode in the composer footer to grant more autonomy.

![Agent chat showing an inline command approval prompt and composer controls](../../assets/screenshots/approval.png)

<p class="media-caption">Approve or deny commands inline, with model and mode controls right below.</p>

### Allow for session

**Allow for session** also lets similar calls through without asking, in this chat only. The button names what it allows, and its tooltip says it in words:

- `git push …`: any command starting with `git push`, whatever follows it.
- `git status`: that exact command.
- `matching rm *.txt`: commands of that shape, where `*` stands for anything.
- `read /tmp/…`: any file in that folder.
- `any WebSearch`: every use of that tool.

When commands are joined with `&&`, `;` or a pipe, each one has to be allowed.

How long it lasts depends on the agent:

- **Claude Code:** for the rest of the session. It stays after you stop and resume it, rewind it, clear its context or move it to another worktree. A fork starts without it.
- **Codex:** for the same command in the same folder, or the same files, until Codex restarts or you clear its context. Codex also restarts after a rewind, a move and an [idle stop](/configuration/).

Other agents label this option themselves, such as **Always allow**, and decide how long it lasts.

### Questions

When an agent asks a multiple-choice question, press `1`–`9` to pick an option directly (`Esc` leaves the composer if you're typing so digits pick again). A question shown inside the conversation doesn't pause the agent, so `Esc` still stops the turn there: press `Tab` in the composer to move to the question, then a digit to answer it.

### Answer from the composer

The composer can answer a request too. Its placeholder and button say what sending does:

- **Deny:** with an approval open, a message denies it. Claude gets your message as the reason. Other agents get it as a prompt after the denial. For a plan, the button says **Keep planning**.
- **Answer:** with a single question open, a message answers it in your own words. If the question only takes its listed options, the button says **Deny**: the question is turned down and your message is sent after it.
- **Steer** or **Queue:** the message goes to the agent as usual, and the request stays open. This is also what happens when an agent asks several questions at once.

A message only answers a request that was on screen for half a second before you started writing, or was already there when you opened the chat. If a request comes in while you're writing, your draft is sent as a normal message and the request stays open. Send or clear the draft, and the next message answers it. Claude, Codex and Pi get a message sent this way right after you answer. For Antigravity and OpenCode, Chasm keeps it in the queue until then.

### Bypass permissions

In **Bypass permissions** mode, agents run commands and edit files without asking. Claude Code still stops at a shell command it thinks might delete something it can't pin down, such as `rm -rf $DIR/*` when `$DIR` could be empty. Chasm sends such a command back to Claude without running it, so Claude can check it and write it more safely; the chat shows it as **Sent back to Claude**. If Claude, or one of its subagents, has three commands sent back in a row in one turn, Chasm asks you about the next one.

## Notifications

Chasm notifies you in the sidebar and via system notifications when an agent finishes a turn or is waiting for your approval or input. You can [show banners only when an agent needs you](/configuration/#notification-banners) or [mute a project](/worktrees/#mute-a-project). A worker that reports to the agent that started it [doesn't notify you when it finishes](/coordinating-agents/#when-youre-notified). An [automation](/automations/#results-and-notifications) notifies you when a run finds something, leaves changes, needs you or fails.

## Agents that start later

Chasm has three ways to have an agent act later without leaving a prompt running. Ask in any chat in plain words and the agent picks the right one for what you want, or name the one you prefer.

- **[Automation](/automations/):** Runs a saved prompt on a repeating schedule, starting a new agent in its own chat each time.
- **[Background watch](/watches/):** Runs a read-only command on a schedule (and optionally a one-shot call to a small model to judge matches) and wakes this chat's agent only when it finds something.
- **Heartbeat (or wake-up):** Wakes this chat's agent at a set time or on a repeating schedule, whether or not anything changed. A one-time one appears as a **wake-up**; a repeating one as a **heartbeat**.

For GitHub Actions checks on a pull request, branch, tag, or run, an agent can also watch CI directly (`chasm agent ci watch`).

| | Automation | Background watch | Heartbeat / wake-up |
| --- | --- | --- | --- |
| **Started by** | Repeating schedule (interval or cron) | Schedule running a lookup command (and optionally a small checking model); wakes the agent on a match | One time (`--in`, `--at`) or repeating schedule (`--every`, `--cron`) |
| **What runs** | A new agent in its own chat (or a new worktree) | This chat's agent | This chat's agent |
| **Created by** | Ask in chat, or `chasm automation add` | Ask in chat, or `chasm agent watch add` | Usually the agent, or ask in chat (`chasm agent heartbeat add`) |
| **Cost when nothing happened** | One full agent run each scheduled time | No turn in this chat (lookup command only, plus a one-shot small model call if it judges matches) | One agent turn each scheduled time |
| **How long it lives** | Repeats until paused or deleted; keeps running after you archive the chat you made it in | Once or repeating (optional check limit or expiry); stops when its chat is archived | Once (wake-up) or repeating (optional run limit or expiry); stops when its chat is archived |
| **See, pause and remove** | **Automations** in the sidebar, its page, or **Automations…** in the command palette; pause or delete | Card in the chat, magnifying glass in the chat header, or **Watches…** in the command palette; pause or stop | Clock or loop button in the chat header, or hover the sidebar clock; cancel or stop (can't pause) |

All three run in Chasm's background daemon, so closing the window doesn't stop them. While your computer sleeps, nothing runs; about two minutes after waking, any missed times collapse into one run, check, or wake. After a restart, nothing runs until you open Chasm (or until the daemon starts at login on a server), and missed times again run once. On a connected [server](/servers/), they run on the server's clock even while your computer sleeps or is offline.

### Which one to choose

- **"Every night at 2, find a flaky test and fix it."** Use an [automation](/automations/). It needs a fresh agent and its own worktree every time, and should keep running regardless of this chat.
- **"Every 15 minutes, tell me about new issues that mention a startup crash."** Use a [background watch](/watches/). It checks often, avoids waking an agent when nothing matches, and posts findings in this chat so you can follow up there.
- **"Check the staging deploy in 15 minutes"** (or **"Every 10 minutes until the migration finishes, check its status"**). Use a wake-up or heartbeat. It needs this chat's context and tools to inspect the result, and ends once the task is done.

### Heartbeats and wake-ups

Ask your agent to check back later, or run `chasm agent heartbeat add` from a shell:

- `--in` and `--at` set a one-time **wake-up**, which ends after it fires.
- `--every` (at least 1 minute) and `--cron` (5-field local time) set a repeating **heartbeat**, which runs until you stop it or until `--max-runs` or `--expires-in` ends it.

A wake waits until the agent is idle, has no open approval or question, and has nothing you typed queued ahead of it. If another scheduled time arrives while a wake is already waiting, they fold into one wake.

A small clock icon on the session in the sidebar marks chats with an active wake-up, heartbeat, watch, or CI watch; rest the pointer on it to see when it next runs. Inside the chat, click the clock (wake-ups) or loop (heartbeats) button in the header to read the prompts and click **Cancel** or **Stop**. One-time wake-ups also show an inline row in the chat with **Cancel**. From a shell, run `chasm agent heartbeat list` and `chasm agent heartbeat rm`.

Heartbeats and wake-ups can't be paused, only cancelled or stopped. Archiving the chat stops them; restoring it brings back repeating heartbeats from their next scheduled time and fires an overdue wake-up once right away (see [Restoring archived sessions](/profiles-and-history/#watches-and-wake-ups)). Inside an automation run, only one-time wake-ups (`--in`, `--at`) and CI watches are available, because the automation's own schedule handles repeating.

## Rewind, branch off or hand over

### Rewind (including files)

Made a wrong turn or want to try a different approach? Press `Esc Esc` while the agent is idle (or open **Rewind…** from the Session menu or command palette) to bring up a timeline of your earlier prompts above the composer.

As you step through prompts, Chasm dims the later turns in the transcript and previews what rewinding to that point will affect: the conversation, running background tasks, and any files modified since. You can rewind just the conversation, or press `Tab` (or `Shift+Enter`) to restore the modified files back to how they were before that prompt. After rewinding, an **Undo** button appears in the notice so you can revert the rewind until you send another prompt.

![Rewind panel showing the prompt timeline, dimmed later turn, and chat, agent, and file impact preview](../../assets/screenshots/rewind.png)

<p class="media-caption">The rewind timeline dims later turns and previews what will be reverted.</p>

After a [move to another worktree](/worktrees/#moving-a-session-to-a-worktree), rewinding to a prompt from before it takes back only the conversation.

### Fork

Use **Fork** from the Session menu or command palette to branch a conversation from its latest reply into a new session. Both sessions keep their own independent history from that point on, making it easy to explore an alternative direction without losing your original thread.

### Side chats

When you have a quick tangent or question while an agent is working, or just don't want to pollute the main thread's context, type `/side <question>` (or `/btw <question>`) in the composer.

Chasm opens a side chat right beside your main session so you can get an answer in parallel. It knows the main session's conversation and what the agent there has done since.

To write a longer prompt or attach images, send `/side` or `/btw` on its own. An empty side chat opens with the cursor in its composer, and anything attached to your draft moves there. It doesn't start an agent until you send the first prompt, and it picks up the main session as it is at that moment. If you close it without writing anything, it's gone.

Closing a side chat you've used, or one with a draft, tucks it away without cluttering the sidebar, and you can reopen it later from the pane header or the **Reopen side chat** command.

### Hand over to another agent

To continue with a different harness, use **Hand over to…** from the session menu (or **Continue in another agent…** in the command palette). Chasm starts a new session with the target harness in the same worktree and passes along the conversation so far, leaving the original session intact.
