---
title: Overview
description: Open a project, give an agent a small task, and review its changes in the app.
---

Chasm is a desktop app for working with coding agents. Your projects and chats are in the sidebar; you can keep a terminal or a local web preview beside a conversation.

![Chasm with a project sidebar, an agent chat above a terminal, and a diff on the right](../../../../assets/screenshot.webp)

## Try a first task

1. [Install Chasm](/install/) and an agent, then open the app.
2. Click the folder-plus button at the top of the sidebar. Choose **Open folder…** and select a project you trust.
3. Click **+** beside the tabs and choose **New agent**. Pick your agent and model in the composer. Check the permission mode before sending: some agents run commands and edit files without asking. See [Agents](/agents/) for the choices.
4. Ask for a small change: "Add a test for an empty search query, then run that test."
5. When the agent finishes, click the change counts beside the branch in the sidebar. Select a file to read its diff. Click beside a line number to leave a comment, then send your review to the agent.

The [Workspace guide](/workspace/) covers arranging panes and reviewing work. When you want to tackle another task in parallel, use a [worktree](/worktrees/) to give it a separate branch and copy of your files.
