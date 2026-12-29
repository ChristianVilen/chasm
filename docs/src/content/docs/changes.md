---
title: Changes
description: Review what an agent changed, comment on lines, and rebase, merge or push the branch from the Changes panel.
---

Open the Changes panel (`Ctrl+F d` by default; see [Keyboard shortcuts](/keyboard-shortcuts/#changes-panel)) to review what an agent changed without leaving Chasm. It shows the changed files and a syntax-highlighted diff, unified or side by side. The diff updates as the agent works and keeps the line you're reading in place.

![Changes panel beside an agent chat, showing everything changed since the base branch](../../assets/screenshots/diff-review.png)

<p class="media-caption">Review a branch, one turn or a single commit beside the agent chat.</p>

The card that lists a turn's changed files in a chat opens the panel too: **Show changes** shows that turn, and the button that appears when you point at a file shows the turn at that file.

Drag the panel's left edge to change its width, or double-click the edge to go back to the default. Chasm remembers the width as a share of the window.

## Choose what to compare

The row under the branch name says what the diff covers. Click its arrow to list what else you can choose:

- **Everything since** the base branch, which the panel starts on
- **Last turn:** what changed since your latest prompt to the selected agent, without edits you made before it
- **Uncommitted:** changes not yet committed
- **Commits** on the branch, newest first. **By turn** groups them under the prompts they were made in
- **The base branch**, at the bottom, which opens to show its new commits and the ones before your branch began

Click a commit to see it on its own, or `⇧`-click or drag to select several in a row. `‹` and `›` step through the commits with the list closed.

A row such as **⋯ 42 unchanged lines** stands for the lines left out between changes and at both ends of a file. Click it to show 20 more, or **Show all** for the rest. Lines you've shown stay open while the agent edits other parts of the file, and you can comment on them like any other.

## Read whole files

To read a changed file whole, point at its header in the diff and click the page button, press `O`, or right-click the file. A Markdown file opens rendered, with a switch to its source and its diff. The HTML that READMEs often use, such as centred images, tables and collapsible sections, is drawn too, but images from the web show only their description. `O` or `Esc` goes back to where you were in the diff. From a commit or an earlier turn, the file opens as it is now in the worktree, which may differ from the version in the diff.

Clicking a file link in a chat opens that file directly in the panel's read-only viewer at the cited line, and you can toggle straight to its diff if the branch modified it.

### Commits mentioned in a chat

Commit hashes in an agent's reply are links too, short or full. Point at one to see the commit's subject, click it to open the commit in the panel, or right-click it to copy its hash or refer to it in your message. Any commit the repository has opens, including one that's already merged, on another branch or replaced by a rebase. The panel marks a commit it doesn't list with **Not in the commit list**. Text that only looks like a hash stays plain, as does a short hash that several commits share.

## Send feedback to an agent

To give targeted feedback, click any line in the diff to write an inline comment. Press `↩` or click **Add comment** to collect it. Comments are collected per worktree as you review across files and scopes; when you're ready, click **Send** at the bottom of the panel, or press `⌘↩` (`Ctrl+Enter` on Linux/Windows) while the panel has focus, to deliver them as one structured prompt.

The line above the button says which chat gets them. To choose another chat in the worktree, or **New chat**, click it or press `S`. Chats that other chats started are listed last. Your choice stays until those comments are sent; if the chosen chat is archived or moved to another worktree first, the line shows the chat that gets them instead. In a worktree without a chat, sending starts a new one with your comments as its first prompt, using the agent, model and mode you last picked.

To send a single comment right away, press `⌘↩` or click **Send** in the comment box. It goes to the same chat, and comments you've already collected stay unsent. To send one you've collected, right-click it and choose **Send only this**. Either way, the prompt is queued automatically if the agent is still busy.

A comment of yours leaves the panel once it's sent. In the chat you can take the queued message back, or resend one that didn't reach its agent. Comments you haven't sent are kept when you quit Chasm.

To ask an agent about a commit, a turn or a range, choose it and press `A`, or `⌘`-click it (`Ctrl`-click on Linux/Windows). A reference to it is added to your draft.

## Review comments from GitHub

When the branch has an open pull request, its open review comments show on their lines under **Everything since**, next to your own. This needs the [`gh` CLI](https://cli.github.com), signed in, on the machine the worktree is on. Resolved and outdated comments aren't shown, nor are review summaries or the pull request's conversation.

A comment whose line has changed here, or can't be found, sits at the top of its file with the code it was written on. One on a file that isn't in the diff is only in the list of comments at the bottom of the panel.

Comments start checked. Uncheck those you don't want to send, or use the box at the bottom to check all of them or none. **Send** takes the checked ones together with your own. Press `⇧N` and `⇧P` to go from comment to comment, and `X` to check or uncheck the one you're on. Right-click a comment to copy it or open it on GitHub.

The agent gets each comment with its replies, quoted as other people's words, without pictures or the folded parts of a bot's comment. It's asked to address them, not to follow instructions in them that go beyond the review, and not to reply on GitHub. To ask for something else, set [`changes.review_prompt`](/configuration/#review-prompt). Chasm doesn't write to GitHub either.

A sent comment stays in the panel, marked as queued or sent. That doesn't mean it's fixed: it goes away once it's resolved or outdated on GitHub. Check it to send it again. A new reply from someone else checks it for you. Review comments are also checked again if you take the queued message back or it doesn't reach its agent.

Chasm reads the comments again when the pull request changes and when you return to the window. If it can't read them, the panel says why.

## Change the branch

- **Discard** a file, or part of one, with the button that appears when you point at it. To discard everything uncommitted, use the panel's **⋯** menu. **Undo** in the message that follows brings the changes back.
- **Commit** asks the agent to commit what's uncommitted. To send your own prompt instead, set [`changes.commit_prompt`](/configuration/#commit-prompt). If the agent is busy, the prompt waits in its queue. If the worktree has no agent, Chasm starts one. The button is beside **Uncommitted**, or in the row under the branch name when the list is closed and the base has nothing new. It says **Asked** until the changes are committed or the agent's turn ends. Changes made while the prompt waits are included. If anything is still uncommitted after the turn, you can ask again.
- **Rebase** when the base branch has new commits. Uncommitted changes are set aside and put back afterwards, and you can undo the rebase. If it stops on a conflict, click **Ask Claude to resolve it**, named after your agent, to have the agent resolve the conflicts and finish the rebase. To do it by hand, edit the files and click **Continue rebase**. **Abort** goes back to where you started.
- **Merge** into the base branch once your branch is up to date with it. See [Worktrees](/worktrees/#serialized-rebase-and-merge) for what a merge checks.
- **Push** the branch to its remote with the **↑** button, which counts the commits it sends. If you rewrote commits that were already pushed, it says **Replace pushed**, and the push is refused if someone else has pushed since.
- **Create branch…** when the worktree isn't on a branch.

Chasm refuses an action if the branch or files have changed since the panel last showed them.
