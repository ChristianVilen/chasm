---
title: Workspace
description: Arrange your projects and chats, keep a terminal or preview beside your work, and send feedback on diffs.
---

Use the sidebar to choose a project and conversation. Your chat opens in the middle of the window, with room for a terminal beside it and a changes panel on the right.

## Open and organize projects

Click the folder-plus button at the top of the sidebar, then **Open folder…** to choose a repository or folder. When you return to a project, Chasm brings back its last active tab.

If you keep repositories together, add their parent folder in **Settings → Projects and worktrees → Add project root…**. Its repositories become available in the project picker. Chasm looks at direct children, so add a nested folder separately. Removing a project root from Settings leaves your files on disk.

An ordinary folder can hold chats and terminals too. Diffs and [worktrees](/worktrees/) need a Git repository.

Drag project headings to put them in the order you want. Double-click a heading to fold or unfold its worktrees. Click the sort button at the bottom of the sidebar to choose **By activity** when you want active conversations near the top. Switch back to **Manual order** to restore your arrangement.

Click a session to read it or respond. The sidebar shows which agents are working or need you. When you return to a chat with unread replies, the **New** divider marks where to start reading. For a second task that will edit the same project, create a separate [worktree](/worktrees/) so the agents do not overwrite each other's changes.

## Put a terminal beside a chat

Open the chat you want to keep visible. Open the command palette with `⇧⌘P` on macOS or `Ctrl+Shift+P` on Linux, search for **Split right**, and select it. A terminal opens beside the chat in the same worktree. Choose **Split down** instead to put it underneath.

Run your project's test command there while you read the agent's reply. You can also ask the agent, "Run the tests in a terminal beside this chat so I can watch the output."

Drag the divider to adjust the space. If you need the whole area temporarily, click a pane and choose **Zoom pane** from the command palette. Choose **Unzoom pane** to return to the split.

For a separate tab, click **+** beside the tabs and choose **New terminal** or **New agent**. Closing the app leaves running agents and terminals alive, so you can return to them later.

## Try the result in a web preview

For a web project, ask your agent to start the development server and open a preview beside the chat. You can also choose **Toggle the local page** from the command palette and select a running server.

Use the preview as you would a browser. To point out something that needs changing:

1. Click **Annotate** in the preview toolbar.
2. Drag a rectangle around the area.
3. Write a specific note, such as "This error covers the submit button. Put it below the field."
4. Click **Send** to give the agent your note and a picture of the marked area.

The preview opens local pages only, though those pages can still load content from the internet. Keep your development server's authentication enabled. Embedded previews are available on macOS and on Linux with the [browser dependencies](/install/); on Windows, use your usual browser.

## Review changes and leave comments

Click the change counts beside a branch in the sidebar, or choose **Show changes** from the command palette. Select a file in the changes panel to read its diff.

Choose **Uncommitted** to review edits that have not been committed. **Branch** shows everything since the branch's base, including uncommitted edits. **Turn** lets you inspect one agent turn; use its arrows to move between turns.

To request a correction, click the gutter beside a line number. Drag or `Shift`-click to select several lines within the same block of changes. Write your comment and press `Enter` to save it, or `Esc` to cancel.

You can collect comments across files before sending them. Check the recipient on the send button below the diff, then click it to send your comments together as one review prompt. If the agent is busy, the review waits in its queue. Sending comments leaves your chat draft untouched.

## Read a file or edit it yourself

Click a file link in a chat to open it read-only in the changes panel. Markdown opens as a rendered document; choose **Source** to see its text. For a changed file, use **File** and **Diff** to switch between the full file and its changes.

Click **Edit** to open the file in your editor. You can choose your preferred editor in [Configuration](/configuration/).
