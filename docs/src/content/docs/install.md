---
title: Install
description: Install Chasm on your computer and open your first project in the app.
---

Install and sign in to at least one [supported agent](/agents/) before starting a chat. Chasm uses your existing Claude Code, Codex, Antigravity, Pi, or OpenCode 2.x installation; it does not include them. You also need Git to work with repositories and branches.

## macOS

Chasm runs on Apple silicon Macs. In Terminal, run:

```sh
curl -fsSL https://raw.githubusercontent.com/raine/chasm/main/install.sh | bash
```

Open **Chasm** from the **Applications** folder in your home folder (`~/Applications`). The installer puts the app there so updates do not need administrator access.

## Linux

You need x86-64 Linux with glibc 2.35 or later, an X11 or Wayland desktop with working graphics drivers, Git 2.36 or later, and Python 3.8 or later at `/usr/bin/python3`.

Install the [Linux dependencies](https://github.com/raine/chasm/blob/main/dev/linux-install.md), then run:

```sh
curl -fsSL https://raw.githubusercontent.com/raine/chasm/main/install.sh | bash
```

Open **chasm** from your desktop's applications menu. The embedded web preview needs the optional WebKitGTK packages described in the dependency guide; you can use the rest of the app without them.

## Windows

You need x64 Windows 10 version 1809 or later and Git for Windows. In a regular x64 PowerShell window, run:

```powershell
irm https://raw.githubusercontent.com/raine/chasm/main/install.ps1 | iex
```

Open **Chasm** from the Start menu. Installation does not need administrator access.

Windows may warn about or block the unsigned app. The Windows preview does not include embedded web previews or native notifications.

## Open a project

Click the folder-plus button at the top of the sidebar, choose **Open folder…**, and select your repository or folder. Follow [your first session](/overview/) to start a chat.

Only open projects you trust. Project settings can run setup commands without asking for approval.

Chasm checks for updates automatically. When it offers an update, choose **Restart to update** in the app; running agents and terminals stay alive.
