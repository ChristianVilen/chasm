---
title: Browser preview
description: Open local web pages beside a chat, mark up what should change, and view pages running on a server.
---

When you're building a web app, open the built-in browser preview beside your chat to view pages served from `localhost`. It includes standard navigation controls (address bar, back/forward, reload) without leaving your workspace.

## Open a page

Clicking a link to a local page in a chat opens it beside that chat. `Shift`-click it to use your system browser instead, or right-click it to choose or to copy the link. Links to other sites always open in the system browser, as do local pages where Chasm's browser isn't available, such as on Windows.

Agents can open pages beside your chat too, and use them to check their work.

## Size and appearance

Drag the divider to share the space between the chat and the page. For more room, click the maximise button beside close (or run **Maximise the local page** from the command palette): the page fills the main area while the sidebar stays. The same button puts it back beside the chat at the share it had. Selecting a chat, tab or worktree also brings the chat back, as does opening the changes panel or sending notes. To give it a key, bind `maximise-browser` in your [configuration](/configuration/).

Pages see light or dark as your system is set, whatever Chasm's theme. The button beside **Annotate** switches every preview between **Auto**, **Light** and **Dark**.

## Annotate a page

To give visual feedback on what's rendered, click **Annotate** (or run **Annotate the local page** from the command palette). Chasm freezes the current frame so you can drag to select any region of the page and write a note about what should change.

- Send a single note immediately, or keep multiple notes in the tray at the bottom of the pane and send them all together as one prompt.
- Each note automatically attaches a cropped screenshot of the selected region along with its page layout context, so the agent sees exactly what you're pointing at.

## Pages on a server

In the browser preview beside a chat on a [server](/servers/), `localhost` refers to that server. For example, if your agent starts a dev server on port 3000, enter `localhost:3000` in the address bar or pick it from the preview's start page. The start page lists web servers running in the chat's worktree.

The address bar shows the page's address on the server and the server's name. You can follow links, open new windows and annotate the page as you would locally.

Chasm forwards the page's port and the other ports in use by programs in the worktree. If your frontend runs on port 3000 and its API on 8000, the page can reach both. Chasm also forwards ports that open later and ports you navigate to in the preview.

If a page tries to reach a port Chasm hasn't forwarded, such as an API running in Docker, the preview offers to forward it. Click **Forward 8000** for a service on port 8000.

The preview can reach forwarded ports on the server and load resources from other sites. It can't reach services running on your computer's `localhost`.

If a port is already in use on your computer, Chasm loads the page through another port and shows **via :5174** in the address bar, for example. Calls the page makes to the original port number are blocked. To use that number, free the port on your computer, right-click the server's heading in the sidebar and stop forwarding that port. Then reopen the page.

If the connection drops, the preview shows that it's reconnecting and reloads the page when the server is back.

While Chasm is connected, agents on the server can open and control the preview with `chasm browser`. Their screenshots are saved on the server.
