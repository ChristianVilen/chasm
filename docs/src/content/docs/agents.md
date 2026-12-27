---
title: Agents
description: Run Claude Code, Codex, Antigravity, Pi, and OpenCode in one native chat UI with rewind, forks, side chats, inline diff comments, and browser annotations.
---

Chasm puts Claude Code, Codex, Antigravity, Pi, and OpenCode behind a single native chat interface. Every harness shares the same composer, shortcuts, diff panel, and session tools, so switching between agents feels like switching models rather than switching apps.

Session transcripts are stored locally and stay visible and searchable at all times, while the underlying agent process starts only when needed, such as when you send a prompt or a [background watch](/watches/) wakes it. You can keep dozens of sessions open across [worktrees](/worktrees/) without idle agents eating memory.

## Switching harnesses and models

Before sending your first message in a new session, pick which harness to run from the agent selector in the composer. Once a conversation is underway, you can still change settings from the composer footer or the command palette:

- **Model:** switch models mid-session without losing context.
- **Permission mode:** choose how much autonomy the agent has (such as Default, Accept edits, Plan, Auto, or Bypass permissions, depending on the harness).
- **Reasoning effort & speed:** adjust thinking effort and speed tiers where supported by the model.

A new chat starts with the model and reasoning effort you last picked for its harness, in any project. A pick in a running chat counts too, so a one-off switch carries over to the next new chat. An effort is remembered with the model you picked it for. Until you pick, a new chat follows the harness's own settings, and picking the harness's default model or effort again goes back to them. If a remembered model is no longer available, new chats use the harness's default. Each [profile](/profiles-and-history/) remembers its own picks.

Agents started with `chasm agent new`, by another agent or from a GitHub action don't use your last pick: without a model or effort of their own, they follow the harness's settings.

If you want to switch to a different harness mid-conversation, use **Hand over to…** from the session menu (or **Continue in another agent…** in the command palette). Chasm starts a new session with the target harness in the same worktree and passes along the conversation so far, leaving the original session intact.

## Working in the composer

The composer supports a few shortcuts that work consistently across harnesses:

- **Attachments & mentions:** drag and drop files, paste screenshots, or use the file picker to attach images and videos. Long pasted text collapses into a chip automatically; press `⇧⌘V` (macOS) or `Ctrl+Shift+V` (Linux/Windows) to paste it inline as plain text. When a prompt's text and pastes come to more than 100,000 bytes together, its largest pastes go to the agent as files with a short excerpt, and their chips say **Goes as a file**; a message longer than that by itself does too. The agent can read these files without asking. Text you select in a terminal can be [added as a chip](/terminals/#send-output-to-an-agent) too. Type `@` to reference files in the current worktree. The first match is chosen: `Enter` adds it, and `Tab` opens a folder.
- **Chats and worktrees:** the `@` list also has other chats and worktrees, after the first few files, so the agent can look them up. It starts with the current project's, latest first. Typing filters by name and also finds archived chats and those of other projects. Leave out the spaces of a name with several: `@fixlogin` finds "Fix the login page". `⌘`-clicking a chat or worktree in the sidebar (`Ctrl`-click on Linux/Windows) adds the same reference.
- **Issues and pull requests:** type `#` to refer to one of the project's own GitHub repository. The open ones Chasm has read show at once. Type a number, as in `#123`, or words from the title, with `-` for a space: `#invoice-total`. When you pause, Chasm looks on GitHub for others, closed and merged ones too. Press `↑` or `↓` to choose one and `Enter` to add it, or `Tab` to add the first. Until you choose, `Enter` sends the prompt as you typed it, so you can write `fixes #123`. The agent receives the number, title and link, and whether it is an issue or a pull request. Click the reference in a sent message to open it on GitHub. This needs `gh` signed in, and a project whose [GitHub setting](/configuration/#github-issues-and-pull-requests) isn't `off`.
- **Quoting replies:** highlight any text in an agent's reply and press `>` (or click the floating quote button) to drop it into your draft as a blockquote.
- **Slash commands:** type `/` at the start of a prompt to access harness commands, skills, and Chasm's built-in commands like `/clear`, `/new`, `/compact`, `/merge`, `/rebase`, `/pr`, `/worktree`, and `/coordinator`.
- **Context and usage:** hover over the context meter beside the send button to see how full the context window is and how many tokens the chat has used over all its turns. With agents that report a cost, it also shows their estimate at API prices, which isn't what a subscription charges.
- **Notifications:** Chasm notifies you in the sidebar and via system notifications when an agent finishes a turn or is waiting for your approval or input. You can [show banners only when an agent needs you](/configuration/#notification-banners) or [mute a project](/worktrees/#mute-a-project). A worker that reports to the agent that started it [doesn't notify you when it finishes](#multi-agent-coordination).

### Queued prompts

While an agent is running, `⌥Enter` (`Alt+Enter`) queues your message. Queued prompts are listed above the composer and sent one by one as turns end. You can reorder them, send one right away or remove one. After removing one, **Undo** puts it back in its place.

To change a prompt you've queued, click **Edit** on its row, or press `⌥⇧Enter` (`Alt+Shift+Enter`) to edit the latest one. The composer shows the prompt, attachments included, and sets your draft aside until you're done. `Enter` saves the prompt in its place and `Esc` cancels. Saving never answers an open request.

If the prompt's turn comes while you're editing it, it waits, along with the prompts behind it. Prompts ahead of it are sent as usual. After 10 minutes without a change, the queue moves on and the prompt is sent as it was before the edit. This also applies if you switch to another chat or quit Chasm. If a prompt is sent or removed while you have unsaved changes to it, your version goes to the session's stashed drafts.

You can only edit your own prompts, not those queued by other agents or by Chasm.

## Approvals

When an agent wants to run a shell command or edit files outside its current permission mode, Chasm pauses the turn and shows an inline approval card right above the composer. You can approve or deny the action directly from the card, or with `<prefix> y` and `<prefix> u` (see [Keyboard shortcuts](/keyboard-shortcuts/#answering-approval-requests)). You can also adjust the session's permission mode in the composer footer to grant more autonomy. When an agent asks a multiple-choice question, press `1`–`9` to pick an option directly (`Esc` leaves the composer if you're typing so digits pick again). A question shown inside the conversation doesn't pause the agent, so `Esc` still stops the turn there: press `Tab` in the composer to move to the question, then a digit to answer it.

You can also answer from the composer. Its placeholder and button say what sending does:

- **Deny:** with an approval open, a message denies it. Claude gets your message as the reason. Other agents get it as a prompt after the denial. For a plan, the button says **Keep planning**.
- **Answer:** with a single question open, a message answers it in your own words. If the question only takes its listed options, the button says **Deny**: the question is turned down and your message is sent after it.
- **Steer** or **Queue:** the message goes to the agent as usual, and the request stays open. This is also what happens when an agent asks several questions at once.

A message only answers a request that was on screen for half a second before you started writing, or was already there when you opened the chat. If a request comes in while you're writing, your draft is sent as a normal message and the request stays open. Send or clear the draft, and the next message answers it. Claude, Codex and Pi get a message sent this way right after you answer. For Antigravity and OpenCode, Chasm keeps it in the queue until then.

In **Bypass permissions** mode, agents run commands and edit files without asking. Claude Code still stops at a shell command it thinks might delete something it can't pin down, such as `rm -rf $DIR/*` when `$DIR` could be empty. Chasm sends such a command back to Claude without running it, so Claude can check it and write it more safely; the chat shows it as **Sent back to Claude**. If Claude, or one of its subagents, has three commands sent back in a row in one turn, Chasm asks you about the next one.

![Agent chat showing an inline command approval prompt and composer controls](../../assets/screenshots/approval.png)

<p class="media-caption">Approve or deny commands inline, with model and mode controls right below.</p>

## Session tools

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

### Image markup

Click any pasted or dropped image in your draft to open Chasm's markup overlay before sending. You can annotate screenshots with:

- **Arrows, boxes, and highlights** to point at specific UI elements
- **Numbered callouts** with text notes that are sent alongside the image so the agent knows what each mark refers to

Marks stay editable until you send the prompt, so you can reopen an attached image and tweak your annotations at any time. Inside the markup overlay, single-key shortcuts switch tools (`V` move, `A` arrow, `R` box, `H` highlight, `T` callout, `C` color) and `⌘↩` (`Ctrl+Enter` on Linux/Windows) saves your edits.

## Diff panel and inline comments

Open the Changes panel (`Ctrl+F d` by default; see [Keyboard Shortcuts](/keyboard-shortcuts/)) to review what an agent changed without leaving Chasm.

The panel shows the changed files and a syntax-highlighted diff, unified or side by side. The row under the branch name says what the diff covers. Click its arrow to list what else you can choose:

- **Everything since** the base branch, which the panel starts on
- **Last turn:** what changed since your latest prompt to the selected agent, without edits you made before it
- **Uncommitted:** changes not yet committed
- **Commits** on the branch, newest first. **By turn** groups them under the prompts they were made in
- **The base branch**, at the bottom, which opens to show its new commits and the ones before your branch began

Click a commit to see it on its own, or `⇧`-click or drag to select several in a row. `‹` and `›` step through the commits with the list closed. The diff updates as the agent works and keeps the line you're reading in place.

A row such as **⋯ 42 unchanged lines** stands for the lines left out between changes and at both ends of a file. Click it to show 20 more, or **Show all** for the rest. Lines you've shown stay open while the agent edits other parts of the file, and you can comment on them like any other.

To ask an agent about a commit, a turn or a range, choose it and press `A`, or `⌘`-click it (`Ctrl`-click on Linux/Windows). A reference to it is added to your draft.

Drag the panel's left edge to change its width, or double-click the edge to go back to the default. Chasm remembers the width as a share of the window.

To read a changed file whole, point at its header in the diff and click the page button, press `O`, or right-click the file. A Markdown file opens rendered, with a switch to its source and its diff. The HTML that READMEs often use, such as centred images, tables and collapsible sections, is drawn too, but images from the web show only their description. `O` or `Esc` goes back to where you were in the diff. From a commit or an earlier turn, the file opens as it is now in the worktree, which may differ from the version in the diff.

Clicking a file link in a chat opens that file directly in the panel's read-only viewer at the cited line, and you can toggle straight to its diff if the branch modified it.

Commit hashes in an agent's reply are links too, short or full. Point at one to see the commit's subject, click it to open the commit in the panel, or right-click it to copy its hash or refer to it in your message. Any commit the repository has opens, including one that's already merged, on another branch or replaced by a rebase. The panel marks a commit it doesn't list with **Not in the commit list**. Text that only looks like a hash stays plain, as does a short hash that several commits share.

To give targeted feedback, click any line in the diff to write an inline comment. Press `↩` or click **Add comment** to collect it. Comments are collected per worktree as you review across files and scopes; when you're ready, click **Send to** followed by the agent's name to deliver all of them as one structured prompt.

To send a single comment right away, press `⌘↩` (`Ctrl+Enter` on Linux/Windows) or click **Send** in the comment box. Comments you've already collected stay unsent. Either way, the prompt is queued automatically if the agent is still busy.

![Changes panel beside an agent chat, showing everything changed since the base branch](../../assets/screenshots/diff-review.png)

<p class="media-caption">Review a branch, one turn or a single commit beside the agent chat.</p>

### Change the branch from the panel

- **Discard** a file, or part of one, with the button that appears when you point at it. To discard everything uncommitted, use the panel's **⋯** menu. **Undo** in the message that follows brings the changes back.
- **Commit** asks the agent to commit what's uncommitted, following your project's conventions. If the agent is busy, the prompt waits in its queue. If the worktree has no agent, Chasm starts one. The button is beside **Uncommitted**, or in the row under the branch name when the list is closed and the base has nothing new. It says **Asked** until the changes are committed or the agent's turn ends. Changes made while the prompt waits are included. If anything is still uncommitted after the turn, you can ask again.
- **Rebase** when the base branch has new commits. Uncommitted changes are set aside and put back afterwards, and you can undo the rebase. If it stops on a conflict, edit the files yourself or have the agent resolve it, then click **Continue rebase**, or **Abort** to go back to where you started.
- **Merge** into the base branch once your branch is up to date with it. See [Worktrees](/worktrees/) for what a merge checks.
- **Push** the branch to its remote with the **↑** button, which counts the commits it sends. If you rewrote commits that were already pushed, it says **Replace pushed**, and the push is refused if someone else has pushed since.
- **Create branch…** when the worktree isn't on a branch.

Chasm refuses an action if the branch or files have changed since the panel last showed them.

## Browser previews and annotations

When you're building a web app, open the built-in browser preview beside your chat to view pages served from `localhost`. It includes standard navigation controls (address bar, back/forward, reload) without leaving your workspace.

Pages see light or dark as your system is set, whatever Chasm's theme. The button beside **Annotate** switches every preview between **Auto**, **Light** and **Dark**.

Clicking a link to a local page in a chat opens it there too. `Shift`-click it to use your system browser instead, or right-click it to choose or to copy the link. Links to other sites always open in the system browser, as do local pages where Chasm's browser isn't available, such as on Windows.

Your agent can use the same page to check its work: read it, click through it and take screenshots, also while you are in another chat. It can take them at a phone, tablet or desktop size. That never changes a page you are looking at, and a page the agent resized takes the pane's size again when you open its chat.

Drag the divider to share the space between the chat and the page. For more room, click the maximise button beside close (or run **Maximise the local page** from the command palette): the page fills the main area while the sidebar stays. The same button puts it back beside the chat at the share it had. Selecting a chat, tab or worktree also brings the chat back, as does opening the changes panel or sending notes. To give it a key, bind `maximise-browser` in your [configuration](/configuration/).

Pages in one project share their cookies and site data, across all its chats and worktrees, and keep them when you close the page or restart Chasm. Sign in to your app once and every chat in the project is signed in, including an agent checking its work. Other projects don't see any of it. Cookies don't depend on the port, so two worktrees serving on different `localhost` ports share a sign-in, and signing out in one can sign out the other.

To start over, run **Clear browser data** from the command palette. It deletes the cookies and site data of the selected project only and reloads its open pages. Closing a project in Chasm keeps its data for when you open it again, so clear it first if you don't want that.

The data stays on your computer, unencrypted, in files only your user account can read. On macOS, it's in `~/Library/WebKit`. On Linux, it's in `~/.local/share/chasm`, beside Chasm's other data. Before macOS 14, pages of a project share a sign-in only until you quit Chasm.

To give visual feedback on what's rendered, click **Annotate** (or run **Annotate the local page** from the command palette). Chasm freezes the current frame so you can drag to select any region of the page and write a note about what should change.

- Send a single note immediately, or keep multiple notes in the tray at the bottom of the pane and send them all together as one prompt.
- Each note automatically attaches a cropped screenshot of the selected region along with its page layout context, so the agent sees exactly what you're pointing at.

### Pages on a server

In the browser preview beside a chat on a [server](/servers/), `localhost` refers to that server. For example, if your agent starts a dev server on port 3000, enter `localhost:3000` in the address bar or pick it from the preview's start page. The start page lists web servers running in the chat's worktree.

The address bar shows the page's address on the server and the server's name. You can follow links, open new windows and annotate the page as you would locally.

Chasm forwards the page's port and the other ports in use by programs in the worktree. If your frontend runs on port 3000 and its API on 8000, the page can reach both. Chasm also forwards ports that open later and ports you navigate to in the preview.

If a page tries to reach a port Chasm hasn't forwarded, such as an API running in Docker, the preview offers to forward it. Click **Forward 8000** for a service on port 8000.

The preview can reach forwarded ports on the server and load resources from other sites. It can't reach services running on your computer's `localhost`.

If a port is already in use on your computer, Chasm loads the page through another port and shows **via :5174** in the address bar, for example. Calls the page makes to the original port number are blocked. To use that number, free the port on your computer, right-click the server's heading in the sidebar and stop forwarding that port. Then reopen the page.

If the connection drops, the preview shows that it's reconnecting and reloads the page when the server is back.

While Chasm is connected, agents on the server can open and control the preview with `chasm browser`. Their screenshots are saved on the server.

## Background watches

Ask an agent in plain words to keep an eye on something, such as new issues mentioning a startup crash or a page changing. The agent starts the watch, and a card in the chat shows what it checks. Chasm checks in the background and wakes the agent when something matches.

See [Background watches](/watches/) for schedules, managing watches, and paused checks.

## Multi-agent coordination

Agents in Chasm aren't isolated to their own chat boxes. When you ask an agent to parallelize work, or invoke `/coordinator`, it can spin up worker agents in separate [worktrees](/worktrees/), send them tasks, and collect their results automatically as they finish.

When a worker finishes a turn that another agent asked for, its report goes to that agent, which carries on by itself. You get no notification, sound or unread mark for it, and the sidebar shows the worker with a grey check mark. You are still notified when:

- a worker needs an approval or an answer, fails or is signed out
- a worker finishes a turn you prompted, alone or together with the agent
- the report can't reach the agent, for example because you archived it
- the coordinating agent itself finishes

### Answer workers from their lead's chat

While workers wait for you, their requests also show above the composer in the chat of the agent that started them, oldest first. Click **Allow** or **Deny** to answer there, and **2 more** to see the rest. Questions, plans and other requests that need more than yes or no have **Open**, which takes you to the worker's chat. So does clicking the worker's name, for **Always allow** or to deny with feedback.

Only a click answers a worker. The approval shortcuts, and what you type in the composer, go to the agent whose chat it is. When a request has only just appeared, its buttons take half a second to work, so a click meant for the one before it doesn't answer it.

In the conversation, each request a worker reports is a single line. Once it's answered, the line says how, such as "You allowed rate-limits".

### Detached agents, terminals and past sessions

Agents started with `chasm agent new --detach` report to nobody, so they notify you as any other agent does.

Agents can also open [terminals](/terminals/) for dev servers or long-running tasks and launch browser previews beside your chat on their own, so you can watch builds or inspect a running app without setting up panes by hand.

To search past sessions across every harness or separate work and personal accounts, see [Profiles and History](/profiles-and-history/).
