---
title: Servers
description: Run agents and terminals on a Linux server over SSH, and use its projects, files and web pages from the Chasm app.
---

Chasm can run agents and terminals on a Linux server that you reach over SSH. They keep running there when you disconnect, close Chasm or put your computer to sleep. Each server has its own section in the sidebar, beside the projects of your own machine.

The examples use a server called `build-box`. Chasm calls your own computer **This Mac** on macOS and **This machine** elsewhere.

## What a server needs

- Linux on x86-64 or arm64, with glibc 2.35 or later, as in Ubuntu 22.04 or Debian 12. Alpine and others that use musl don't work.
- Git 2.36 or later. Ubuntu 22.04 comes with 2.34, so install a newer one there first, for example from the `ppa:git-core/ppa` repository.
- Python 3.8 or later, for the installer.
- A home folder and `~/.local` that only you can write to. If `~/.local` was made so that your group can write to it too, run `chmod go-w ~/.local` on the server.
- systemd user services, with lingering on for your account so that agents outlive your login. To turn it on, run this on the server:

  ```sh
  sudo loginctl enable-linger "$USER"
  ```

- SSH login with a key. Chasm uses your computer's `ssh` and its config, and never asks for a password or a key's passphrase. If your key has a passphrase, unlock it with `ssh-add` first.

Chasm checks these before it installs anything, and says what is missing.

Connect once with `ssh build-box` in a terminal before adding a server you've never used, so that you can check and accept its host key.

## Add a server

1. Open **Settings → Servers** and click **Add server…**, or run **Add server…** from the command palette.
2. Pick a host from your SSH config, or type its name or `user@host`. For a different port or a jump host, set it up in `~/.ssh/config` and use the host's name.
3. Click **Connect**. If the server doesn't have Chasm, click **Install**, then **Done** once the checks pass.

Chasm is installed for your account only, in `~/.local/lib/chasm`, and runs as a user service. **Installation details** lists the paths. To do it by hand, open **Install it yourself** in the same dialog, run its command on the server, then connect again.

### If it can't be added

The dialog says what is wrong, with what SSH or the server printed below and a command to copy where one helps. Fix the cause and click **Retry**.

| Problem | What to do |
| --- | --- |
| This computer doesn't know the server's key | Run `ssh build-box` once and accept the key. |
| The server has a different host key than before | Find out why before you replace the old key. A reinstalled server gets a new one. |
| The server didn't accept your SSH key | Unlock the key with `ssh-add`, or add its public half to `~/.ssh/authorized_keys` on the server. |
| The server only accepts a password | Turn on key login on the server. |
| The server can't be reached | Check the address, your network or VPN, and that the server is on. |
| glibc, Python or Git is missing or too old | Install or upgrade it on the server. For glibc, that means a newer release of its Linux distribution. |
| Other users could change a folder that Chasm needs | Run the `chmod` command shown below the message on the server. |
| Agents would stop when you disconnect | Turn on lingering with the command above. If systemd user services aren't available, the server can't be used. |
| Chasm's background service isn't running | Run `systemctl --user start chasmd.service` on the server. |

## Open a project

Right-click the server's heading in the sidebar and choose **Open project…**, or click the folder button that appears when you point at it. Type a path to browse the server's folders; `~` is your home there. If nothing exists at the path, you can create a new Git repository there.

Agents, terminals, worktrees and changes then work on the server's files. Chats and their history are kept on the server too. Search (`⌘K`, or `Ctrl+Shift+S` on Linux and Windows) and [History](/profiles-and-history/) list the past sessions of every machine you're connected to, with the machine's name on each, and continue one on the machine it ran on.

### Copy a project from your computer

Right-click the server's heading and choose **Copy project from This Mac…**, pick a project and a destination folder, then click **Copy to build-box**.

This copies the main branch with its history. Uncommitted changes, ignored files such as `.env`, other branches and chats stay behind. The copy keeps the address of `origin` without any password or token in it, so the server needs its own Git credentials to push. A copy can be at most 512 MB compressed.

To send work in progress instead, open a new local chat, press `⌥L` (`Alt+L` on Linux and Windows) and choose **Use current files** under the server. It sends a copy of the worktree with your prompt, and lists the uncommitted files first. Ignored files stay behind. To get work back, right-click a worktree on the server and choose **Bring changes back…**, which lists the commits and files and puts them in a new worktree on your computer.

## Set up agents

Agents are installed and signed in separately on each server. If none is ready, a new chat there lists them with **Install** and **Sign in**. You can also type `/login` in a chat.

Signing in runs in a terminal on the server. Codex shows a link and a one-time code to enter in any browser. For other agents, follow the link the terminal prints.

## Keys, popups and scripts

The keys, custom popups and scripts of your computer's [config](/configuration/) work on servers too. A popup's or script's command runs on the server, so the programs and files it uses must be there, and `~` in a popup's `dir` is your home there. A popup's result goes to the chat or terminal you opened it from, as on your computer.

The server has a config file of its own for its agents and terminals. **Open config file** while a server is shown opens that file in your editor.

## Files

Click a file in **Changes**, in a chat or in a terminal to view it in Chasm. `@` in a chat completes files of the worktree on the server.

- Chasm shows text, Markdown and common image formats up to 32 MB, and only the start of a long text file. Videos, PDFs and HEIC images on a server can't be viewed.
- Only files inside the server's projects and worktrees open.

### Send files and images

Paste, drop or attach files in a chat to copy them to the server for the agent. Images can be up to 32 MB. Videos and other files have no size limit, but the server must keep 512 MB of its disk free.

Files dropped or pasted into a terminal are copied too, and their paths on the server are typed for you. Folders can't be sent either way. The server deletes copies after a week by default, unless an unsent prompt still uses them.

To use an image from your computer as the icon of a project on a server, right-click the project and choose **Change icon…**. Chasm copies the file to the server, which keeps it as long as the project uses it.

### Open in an editor

**Open in Editor** opens a worktree or file from the server in the editor on your computer. It works with VS Code, Cursor and Zed, which connect to the server over SSH themselves. VS Code and Cursor need their Remote - SSH extension. If the editor's command-line tool, such as `code`, isn't installed, the menu item is disabled and says so.

## Ports and web pages

Click a port in the sidebar, or a `localhost` link in a chat or terminal, to open the server's page in your own browser. Chasm forwards the port to your computer. If something on your computer already uses the number, it picks another and shows both, as in **localhost:5174 → build-box :5173**.

Right-click a port to copy its address, forward one that isn't a web page, such as a database, or choose **Stop forwarding**. The server heading's menu also lists forwarded ports.

The browser pane beside a chat opens the server's pages as well. See [Pages on a server](/agents/#pages-on-a-server).

## Notifications

Agents on a connected server notify you as local ones do, under the same settings, and the notification names the server. You aren't notified of what happens while you're disconnected. When you reconnect, **While away** in the sidebar sums it up.

## Updates

When your app is a newer release than the server's Chasm, it updates the server over SSH. Agents and terminals there keep running. If that fails, **Settings → Servers** says why and offers **Retry update**.

Two cases are left to you:

- If the server has a newer Chasm than your computer, update the app on your computer.
- If the server runs the Chasm desktop app, update it there.

## Disconnect or remove a server

**Disconnect** ends the connection, and agents keep working. **Reconnect** brings it back.

If you quit Chasm while a server's chat is shown, it opens there again, along with the page beside the chat. While the server can't be reached, you see your own computer's chats, and Chasm goes back to the server once it connects unless you've clicked or typed something by then.

To remove a server, click **Forget…** in **Settings → Servers**. This removes only the saved connection. Chasm and its agents keep running on the server unless you also check **Also uninstall Chasm from the server**, which stops the agents and closes the terminals there. Projects, chat history and settings stay on the server either way, so you can add it again later.

## Connection problems

- **Offline:** the server can't be reached. Chasm reconnects by itself once it can. Until then you can read what was already loaded. If it stays offline, check that `ssh build-box` works without asking for anything.
- **In use elsewhere:** a server takes one Chasm window at a time, and one on another computer, or another one on yours, is connected to it. Disconnect the server there, then click **Reconnect**.
- **Identity changed:** the server isn't the one you added. If you rebuilt or replaced it, click **Re-pair…**. If not, check the address first.
- **Chasm on the server is too old:** a feature needs a newer Chasm there. Update Chasm on your computer, which then updates the server.
- **A port doesn't open:** check that the program is still listening on the server.
