---
title: Agents
description: Configure harnesses, modes, presets, rewind, side chats, handoffs, heartbeats and history.
---

Chasm runs coding agents inside isolated shims, giving every harness the same chat view, worktree tools and coordination CLI.

## Harnesses and modes

Chasm supports five harnesses, named as you pass them on the command line and in `config.yaml`:

| Harness | Agent | Permission modes | Side chats | Subagent views | Models |
| --- | --- | --- | --- | --- | --- |
| `claude` | Claude Code | `default`, `acceptEdits`, `plan`, `auto`, `bypassPermissions` | Yes | Yes (can stop subagents and background commands) | Built-in catalog |
| `codex` | Codex | `default`, `acceptEdits`, `auto`, `bypassPermissions` | Yes | Yes (can stop background commands) | Reported by agent |
| `agy` | Antigravity | `default`, `acceptEdits`, `plan`, `bypassPermissions` | No | No | Reported by agent |
| `opencode` | OpenCode 2.x | `default` (Build), `plan` | Yes | No | Reported by session |
| `pi` | Pi | None (never asks for approvals) | Yes | No | Reported by agent |

Capability notes:

- **Permission modes**: On `claude`, switching modes takes effect during a running turn. On `codex` and `agy`, a mode change applies starting with the next turn; on `agy`, toggling between asking for approvals and `bypassPermissions` restarts the agent process. On `codex`, `default` runs each turn in a read-only sandbox and asks before anything beyond it, `acceptEdits` lets it write the workspace and asks before anything beyond it, and `auto` lets it write the workspace and has Codex's own reviewer decide on anything beyond it.
- **Reasoning effort**: `claude` offers `low`, `medium`, `high`, `xhigh` and `max`; `agy` offers `low`, `medium`, `high` and `xhigh`; `pi` offers `off`, `minimal`, `low`, `medium`, `high`, `xhigh` and `max` (clamping to the nearest level the model supports); `codex` reports each model's own effort levels. `opencode` lists variants for the selected model.
- **Context commands**: On `claude` and `codex`, sending `/clear` or `/new` alone (or `/reset` on `claude`) clears the conversation context, and `/compact` compacts it.
- **Codex goals** — Type `/goal <objective>` and press Enter or click **Set goal**. This can be your first action in a new chat. Chasm starts Codex or resumes the stopped session, and Codex works toward the goal across turns. While Codex is running, use `/goal pause`, `/goal resume` or `/goal clear` to manage it.
- **Interrupts**: `claude` and `codex` scope interrupts to the active turn; `agy`, `opencode` and `pi` interrupt whichever turn is running when the signal arrives.

### OpenCode

Install OpenCode 2.x and sign in with `opencode auth login`. Start a session with `chasm agent new --harness opencode "Describe this project"`. Chasm looks for `opencode2` first, then `opencode` on the daemon’s PATH. Set `CHASM_OPENCODE_BIN` to select an executable. The ACP handshake checks for image prompts, steering, resume and fork support.

The model picker opens a temporary session and deletes it after reading its options. Models use `provider/model` IDs. OpenCode reports effort variants for the active model only. Select the model first to see its variants. Choose **Default** for Build or **Plan** for planning. Mode changes apply on the next turn.

OpenCode applies its own permission rules. Set permissions in OpenCode’s configuration. Chasm rejects `--ask-approvals` for this harness because a blanket ask rule can override explicit denials. Chasm presents permission requests and questions inline. Chasm adds its instructions and skills to the process’s `OPENCODE_CONFIG_CONTENT` JSON without editing project or user files.

OpenCode resumes sessions from its own store and forks whole sessions. Rewinding starts a fresh session with carried context.

When OpenCode advertises child updates, expand a subagent to see its own
reasoning, messages and tool calls. Children can finish after the parent
replies. Without that extension, Chasm shows the launch tool alone.
Background shell results acknowledge the launch. OpenCode can send more
assistant text when a command finishes, but ACP gives Chasm no separate
exit event or stop control for that shell. The session stays idle while
that text streams. Without a final frame, the last message remains open
until the next message, prompt or process exit.

Chasm shows compaction progress and failures, provider retries, and terminal
quota rejections. Context size comes from the last model call and turn usage
from the prompt response. OpenCode reports cost for the entire session,
including children, so Chasm leaves per-turn cost blank. The tested versions
did not send remaining quota counters over ACP.

### Default modes and harness

Set starting modes per harness under `agents.default_mode.<harness>` in `config.yaml`:

```yaml
agents:
  default_harness: claude
  default_mode:
    claude: acceptEdits
    codex: bypassPermissions
    agy: default
```

- `agents.default_mode.<harness>` accepts the harness's own modes: `default`, `acceptEdits`, `plan` (`claude`, `agy` and `opencode`), `auto` (`claude` and `codex`), or `bypassPermissions`. By default, `claude` uses `permissions.defaultMode` from your Claude Code settings, while `codex` and `agy` default to `bypassPermissions`.
- You can also save a default mode from the composer's Mode menu (**Use … for new … sessions**). This is the only setting Chasm writes back to `config.yaml`.
- `agents.default_harness` chooses the harness `chasm agent new` starts when nothing else specifies one (`claude`, `codex`, `agy`, `opencode` or `pi`; default `claude`).

### Agent order

Set `agents.order` to choose which agents the app offers for a new session and in what order. The agent picker, ⇧⇥ in a new session's composer and the sidebar's **Continue in…** menu follow it. An agent you leave out is hidden from them and skipped by ⇧⇥:

```yaml
agents:
  order: [codex, claude, pi]
```

- Without `agents.order`, every agent is offered in the order `claude`, `pi`, `agy`, `codex`, `opencode`.
- A new session starts the project's last agent if it's in the list and can run, otherwise the first listed agent that can. A hidden agent is chosen only when no listed agent can run.
- A session already running a hidden agent keeps running it. `chasm agent new`, `--harness` and `agents.default_harness` can still start any agent.
- An unknown name, a repeated name or an empty list is a config error, and every agent is offered in the default order until you fix it.
- Saving `config.yaml` applies the new order in the app immediately.

### Hiding older Codex models

Set `agents.hide_older_models.codex: true` (default `false`) to show only the newest version of each GPT family in the Codex model picker:

```yaml
agents:
  hide_older_models:
    codex: true
```

Chasm groups IDs such as `gpt-6-sol` and `gpt-6.1-sol` by their full hyphen-separated lowercase suffix and compares major and minor numbers (`gpt-6.10-sol` supersedes `gpt-6.9-sol`, while `gpt-6-sol-mini` stays separate). Saving `config.yaml` updates open sessions immediately. The next turn's model always remains visible and checked even if it is an older default, and sessions, presets, effort menus and the CLI still accept the full catalog.

See [Agents and titles](/configuration/#agents-and-titles) for the full configuration reference.

## Presets

Define named presets under `agents.presets.<name>` to bundle a harness, model and reasoning effort for `chasm agent new`:

```yaml
agents:
  presets:
    reviewer:
      harness: codex
      model: gpt-5.5
      effort: high
    quick:
      harness: claude
      model: haiku
      effort: low
```

Start an agent with a preset using `--agent` (`-a`):

```sh
chasm agent new --agent reviewer "Review the diff on this branch. Report only."
chasm agent new -a reviewer --effort xhigh "Deep-review the migration."
```

Preset rules and precedence:

- Preset names use ASCII letters, digits, `-` and `_`. Every field (`harness`, `model`, `effort`) is optional; if `harness` is omitted, `model` and `effort` are validated against `claude`. A preset with an invalid field is skipped (run `chasm config check` to inspect errors).
- **Harness precedence**: `--harness` > `--agent` preset's `harness` > the calling agent session's harness (`CHASM_SESSION`) > `agents.default_harness` > `claude`.
- **Model and effort precedence**: `--model` / `--effort` > `--agent` preset > the harness's own default settings. Model and effort are never inherited from the calling session.
- **Checking the choice**: `chasm agent new` refuses a model or effort the harness doesn't offer before it starts anything, and lists the valid ones. For Codex, Pi and agy the list is the one the composer's model picker shows, read from the agent. If the agent can't list its models, Chasm prints a note and passes the choice to the agent unchecked.

## Chat and composer

### Sending, steering and queueing

While an agent is working:

- `steer` (**Enter** or **Cmd+Enter** on macOS; **Enter** or **Ctrl+Enter** on Linux) injects your message into the running turn as soon as its current step finishes.
- `send` (**Option+Enter** on macOS; **Alt+Enter** on Linux) queues a follow-up prompt to run after the current turn ends.

When the agent is idle, both send a normal prompt. **Shift+Enter** inserts a newline, and **Esc** (`stop`) interrupts the running turn when the composer is empty.

Press **Up** with the cursor on the first row to recall earlier prompts from this session, then from the project; **Down** on the last row steps forward back to your draft.

**Page Up** and **Page Down** in the composer scroll the transcript by most of its height while your draft fits in the composer. Scrolling up stops the transcript from following new output; paging back down to the end follows it again. Once a draft is long enough to scroll, the keys move within the draft instead, and while the `@` or `/` completion menu is open they page through its choices.

Use **Shift+Tab** (`cycle-agent`) to cycle the harness before a session's first prompt, or to cycle permission modes once it has started. **Option+Up** / **Option+Down** (**Alt+Up** / **Alt+Down** on Linux) step reasoning effort up or down for the next turn. Open the composer menus with `choose-agent`, `choose-model`, `choose-mode` and `choose-effort` (or via the command palette). See [Composer keys](/keys/#composer-keys) to swap `steer` and `send` or rebind any composer key.

### Stashing drafts

Press `stash-draft` (**Cmd+S** on macOS; **Ctrl+S** on Linux) to move the current composer text and attachments into the session's **Stash** tab above the composer. Click **Stash** to open the drawer and restore a stashed draft into the composer or delete it.

### Mentions, commands and attachments

- Type `@` at the start of a word to open the worktree file completion menu. Type `/` at the start of the prompt to list the agent's slash commands along with Chasm's own composer commands (`/side`, `/btw`, `/merge`, `/rebase`, `/pr`, `/worktree`, `/coordinator`).
- While a completion menu is open, **Up** / **Down** move, **Enter** chooses, **Tab** chooses or enters a directory, and **Esc** closes it. Resolved file mentions and commands render as pills; **Backspace** after a mention removes the whole pill.
- **Cmd-click** (**Ctrl-click** on Linux) a session or branch row in the sidebar to mention that conversation or worktree at the cursor. See [Mentioning a worktree or session](/workspace/#mentioning-a-worktree-or-session).
- Right-click a session's sidebar row for **Open in split right**, which shows it beside the selected pane of its worktree's tab, **Fork** (from its latest reply), **Hand over to…** and, while a turn runs, **Stop turn**. Fork and Stop turn show the session first when no pane shows it.
- Right-click a session's tab or sidebar row and choose **Copy session link** to copy its link, `chasm://session/<id>`. Paste it into another chat's composer, where it shows as the session's chip, or keep it in a note to open the session later. History's row menu has it too, for sessions Chasm ran. See [Links to Chasm](/workspace/#links-to-chasm).
- Right-click a prompt or reply and choose **Copy message link** to refer to that turn from another chat. See [Linking to a message](/workspace/#linking-to-a-message).
- To copy a blockquote from a reply, such as a message the agent drafted for you to send, hover it and click the copy button at its top right, or right-click it and choose **Copy quote**. Chasm copies the quote's Markdown without its `>` markers, so links, code, lists and tables paste as written. A quote inside it stays a quote, one level less deep. The clipboard gets plain text only, so apps that render Markdown on paste show the formatting and others show the Markdown source.
- A table in a reply that is too wide for the text column gets columns sized by what they hold, so long cells get the room short ones don't need. Hover it for the buttons at its top right. One widens the table into the free width of the pane, and narrows it again. The other shows each row as a card, with the first column as the card's heading and the other cells under their column names; it appears when cells hold sentences rather than values. A table whose columns would be too narrow to read, as in a narrow pane, starts out as cards. Chasm keeps your choice for each table while the chat stays open.
- Dropping or pasting other files or folders into the composer inserts them as file mentions. Click a mention in a sent prompt or History to open it as a link to the file opens: in the changes panel's viewer, with Markdown rendered, HTML in the browser and folders in the file manager. **Cmd-click** (**Ctrl-click** on Linux) opens it in the editor. Right-click a mention, in the composer too, to copy its path, open it in the editor or reveal it.
- Click a line of an edit's diff in the chat, in an edit card or a turn's changed files, to open the file at that line in the changes panel's viewer. **Cmd-click** (**Ctrl-click** on Linux) opens it in the editor at that line. Edits whose agent doesn't report where they are in the file, such as one still running, open at the file's top. Right-click a changed file for **Open in editor** at its first change.
- Paste or drop images into the composer (or attach videos by path) to send them with your prompt. Pasting with the transcript focused pastes into the composer at the end of the draft and focuses the composer. The paperclip in the composer's foot, or **Attach files…** in the command palette, opens the system's file picker: chosen images and videos become attachments, and other files are inserted as `@path` mentions. Pasting more than 10,000 characters collapses the paste into a chip so the composer stays readable; use plain-text paste (**Shift+Cmd+V** on macOS; **Ctrl+Shift+V** on Linux) to keep long text inline.

### Image viewer

Click an image thumbnail in chat to open it over the window. Attachments open at 100% in the viewer and in markup, shrinking to fit when needed. If the longer side is under 400 points, Chasm enlarges it toward 400 points, up to 200% or the window limit. Images in replies and linked files open fitted to the window.

At 100%, a Retina screenshot recorded at 144 dpi shows at half its pixel dimensions. An image without a recorded density shows one pixel per point. Click, pinch, scroll or drag to zoom and pan. The viewer has fixed keys:

| Key | Action |
| --- | --- |
| **Left** / **Right** | Previous or next image in the chat |
| **Up** / **Down** | Pan a magnified image up or down |
| **Shift+Arrows** | Pan a magnified image in any direction |
| **+** or **=**, **-** | Zoom in, zoom out |
| **1** | Actual size |
| **0** | Fit to window |
| **Esc** | Close |

**Left** and **Right** step through every image in the chat in order, keeping your zoom level and offset from the center so screenshots of the same size compare region for region. The toolbar shows your position (for example **2 / 5**) with previous and next buttons.

### Approvals and inline questions

- **Blocking approvals and question forms**: When a tool call needs approval or an agent asks a blocking question form, the chat shows an approval bar or switches the composer into answering mode (your in-progress follow-up draft is preserved and returns when the form closes). You can also respond from the CLI with `chasm agent approve <agent> [--always]`, `chasm agent deny <agent> [--reason <text>]` or `chasm agent answer <agent> <choices...>`.
- **Sending a follow-up while the agent waits**: A follow-up you send while a blocking question is open answers it in your own words, as its **Something else** row does. A question that accepts only its listed options, such as Pi's selection and confirmation dialogs, is declined instead, and your follow-up goes as a prompt. While an approval is open, sending a follow-up denies the approval. On `claude`, your text becomes the reason for the denial. On other harnesses, your follow-up goes to the agent as a prompt after the denial.
- **Non-blocking inline questions**: An agent can attach inline question cards to a message without pausing its work. Unanswered inline questions put a `?` badge on the session in the sidebar even while the agent keeps running; opening the chat leaves `?` there until you answer each question (or press a number key for the newest open question when the composer is unfocused) or send a regular follow-up to move on.

### Requesting temporary secrets

An agent that needs a credential (such as a one-time API token or password) without placing it in the chat transcript or environment history can run:

```sh
chasm secret request DEPLOY_TOKEN --purpose "Authenticate the staging deploy"
```

Both the name and `--purpose` are public and appear in a masked input card in the chat. The command waits up to 10 minutes:

- When you submit a value (up to 16 KiB, no line breaks or NUL bytes), `chasmd` writes it to a private `0600` file inside a `0700` runtime directory and prints only the file path to stdout.
- `chasmd` deletes the file automatically when the turn ends, after 30 minutes, or when `chasmd` shuts down.
- Exit codes: `0` path printed, `1` unavailable in this session, `2` invalid name or purpose, `3` declined, `4` timed out, `5` cancelled or disconnected, `6` another secret request is already pending for this session.

### Composer `/merge`, `/rebase`, `/pr`, `/worktree` and `/coordinator`

- `/merge` asks the current agent to commit its changes and run `chasm worktree merge`, which lands the branch and removes the worktree. Use `/merge --keep` to keep the worktree open.
- `/rebase` updates the current branch onto its base (or a target such as `/rebase origin/main`), keeping the worktree open and stashing and restoring local edits.
- `/pr` commits what's left, writes a pull request title and body from the branch's commits, shows them with the target repository, and pushes and runs `gh pr create` only after you confirm. It then offers to watch CI.
- `/worktree <tasks>` starts each task in a new worktree with its own agent. The current agent only writes the prompts and runs `chasm agent new`; see [Composer commands](/worktrees/#composer-merge-rebase-pr-worktree-and-coordinator) for its flags.
- `/coordinator` makes the current agent coordinate the project's work across worker agents for you.

See [Merging and rebasing](/worktrees/#merging-and-rebasing) for how worktree merges and hooks behave.

## Rewind, fork, handoff and side chats

### Rewind

While the agent is idle, press **Esc** twice within half a second to open Rewind in place of the composer (you can also run `edit-last-prompt` or click the pencil button on a prompt). Double-Esc is fixed and works anywhere in a chat unless the first Esc stops a turn or closes a menu; side chats cannot be rewound.

Rewind shows a timeline of every rewindable prompt in the session—including older prompts above the loaded transcript—ending at **Now** (selected initially, which rewinds nothing):

- **Up** / **Ctrl+P** selects an older prompt; **Down** / **Ctrl+N** steps forward; **Home** jumps to the oldest prompt; **End** returns to **Now**; **1**–**9** pick by number. Clicking a timeline row or a prompt in the transcript selects it too.
- The transcript scrolls to the selected prompt, draws a cut line above it, dims everything after it, and previews what changes. Confirming puts that prompt's text and attachments back in the composer.
- Press **Enter** to rewind the conversation only, or **Tab** to toggle **Also restore files** (rolling the checkout back to the git checkpoint taken before that prompt).
- Press **Shift+Enter** to rewind and restore files in one step—unless another session shares the worktree and **Also restore files** is unchecked, in which case **Shift+Enter** checks the box and shows a warning so you can confirm with **Enter**.
- Press **Esc** to cancel and restore the transcript view.

Agents spawned by the session keep running and retain their worktrees and branches. Rewind does not delete underlying evidence, and restoring files saves a git undo ref so the rewind can be undone.

### Forking a session

Use `fork-session` (or **Fork from here** on a completed reply) to start a new session of the same harness in the same worktree continuing from that reply, leaving the original session intact. The fork inherits the source's model, mode and effort, and displays the conversation up to that reply above its own timeline. You can also fork a past session from History.

### Handing off to another harness

Hand a conversation over to a different harness with `hand-over` in the app or from the CLI:

```sh
chasm agent handoff feature-x --to codex
chasm agent handoff feature-x --to pi --archive "Pick up the failing parser test."
```

- Creates a new session of the target harness in the same worktree and profile, leaving the source session unchanged unless you pass `--archive` (use `--force` to interrupt a running turn first, and `--wait` when passing an initial prompt).
- Displays the source conversation above the new session's timeline and carries a transcript of it in the first prompt.
- Moves any active wake-ups and heartbeats from the source session to the new session.

### Side chats

Ask a quick question about a session's work without interrupting its running turn by typing `/side <question>` or `/btw <question>` in the composer. Chasm opens a side chat pane beside the main session (unavailable inside another side chat or with attachments).

- On `claude` and `codex`, the side chat forks the parent session at its latest completed reply. On `agy` and `opencode`, it forks the whole parent session while that session is idle; `agy` can't fork a running session without its unfinished turn. On `pi`, on a running `agy` or `opencode` session, or when no forkable reply exists, it starts fresh with the conversation carried in its first prompt.
- The side chat also receives a digest of any main-session activity after that reply—including an in-progress turn—and is framed to answer questions without editing files unless you ask it to.
- Closing a side chat pane keeps the session. Reopen the most recently closed side chat (preferring the selected chat's own side chats, skipping deleted or archived ones) with `reopen-side-chat` (**Shift+Cmd+T** on macOS, or via the command palette and parent chat header).

## Lifecycle and titles

### Idle stop

`agents.idle_stop` (default `1h`, or `off`) stops an idle agent process after the configured duration to free memory. The session remains open in the workspace, and your next prompt transparently resumes its conversation in a new process with the same model, mode and effort.

`chasmd` never idle-stops an agent that has a running turn, an open request, a running background task or subagent, a queued or in-flight prompt, an active rate-limit wait or pending auto-continue, or an in-progress rewind or worktree operation.

### Auto-continue after rate limits

`agents.auto_continue` (default `true`) automatically resumes a session when its latest turn failed due to a rate limit with a known reset time. Ten seconds after the reset, `chasmd` queues `"Continue where you left off."` (up to one hour after the reset, staggered 5 seconds apart across sessions). It does not fire if you sent a prompt after the rejection, or if the session is busy, archived or snoozed.

### direnv integration

`agents.direnv` (default `true`) loads directory environments into agents, `chasm terminal create --command` runs, popups and personal scripts when `direnv` is on `PATH`. `chasmd` runs `direnv export json` in the target directory with a 3-second timeout (interactive shell terminals use your own shell's direnv hook instead).

- **Trust**: Blocked `.envrc` files are skipped; Chasm never allows them for you (run `direnv allow` yourself). Missing, failing or timed-out `direnv` calls are skipped so the run still starts.
- **Precedence**: What Chasm controls always overrides `.envrc`—profile harness directories and `env`, credentials excluded by a configured profile, harness variables, `CHASM_*` and Chasm's own CLI directory first on `PATH`.

### Titles

An unnamed session displays its first prompt until a title is available. Precedence from highest to lowest is: manual rename (`rename-session`) > the agent's own title > generated title > first prompt.

- `titles.generate` (default `true`): `chasmd` asks the `titles.harness` agent once, using the session profile's account in a private directory with no tools, hooks, MCP servers or session persistence, so title calls never show up in History. It runs as soon as the first prompt starts a turn, so the title appears while the agent is still working. Forks, handoffs, imports and side chats are skipped. Failed calls log a warning and retry the next time the session loads.
- `titles.harness` (default: the first of `claude`, `codex` and `pi` that the profile can run and that is installed): the agent that writes titles and names branches for worktrees created from a prompt. `claude` runs `claude -p`. `codex` runs `codex exec` read-only with low reasoning effort, reading only your Codex login and not your `config.toml` or rules. `pi` runs `pi -p` with no tools, extensions, skills, context files or saved session and thinking off; it reads your Pi settings and logins. Prompts go to that agent's provider.
- `titles.model` (default `haiku` for `claude`, the agent's own default model for `codex` and `pi`): model alias or full model name passed to the agent's `--model`. For `pi` this takes a `provider/id` pattern; without it Pi uses the default model from its settings, the one it codes with.

### Attention, archiving, restoring and snoozing

A failed turn counts toward **Needs you** until you view the chat in the active window. The red failure icon stays visible. Open questions and approval requests still need an answer.

The transcript names a provider error it recognizes briefly, such as `Error · API overloaded (529)`. The sidebar and notification banners use the same label. Hover the label to see the agent's full message, or click **Copy** to copy it. Other errors show the agent's message as written. When a turn fails and its error is the last item in the transcript, **Try again** sends the failed prompt again with its attachments. It appears only while the agent is idle, the composer is empty and no other prompt is on its way. Errors that didn't end a turn, such as a refused speed or mode change, don't offer it.

- **Archive** (`archive-session`, **Ctrl+Cmd+A** on macOS, prefix **Ctrl+A**, or `chasm agent archive <agent> [--force]`): stops the agent run and removes the session from the active list and attention queue without deleting its history. Prompts still queued for it move to its stashed drafts. Bring it back with `restore-session` or `chasm agent restore <agent>`.
- **Snooze** (`snooze-session`): hides a session from the attention queue until a chosen deadline, `wake-session`, a prompt you send it, or a new urgent event (such as a new approval request or failure) that was not open when you snoozed it. A prompt from another agent or a heartbeat leaves the snooze in place.

### Power, notifications, usage meters and session info

- `power.keep_awake` (default `while_working`, or `off`): prevents idle system sleep while any agent turn is running and not waiting on a request (`caffeinate -i` on macOS; `systemd-inhibit --what=idle` on Linux). The display and lid close can still sleep the machine.
- `notifications.sound.{needs_you,finished,shell}`: optional macOS sounds the app plays when an agent needs you or finishes, or a terminal sends a notification, while you aren't looking at it. They play with or without banners (silent/`none` by default; accepts built-in macOS sound names such as `Glass`, `Ping` or `Pop`, or a `.wav`, `.aiff` or `.caf` filename in `~/Library/Sounds`).
- `ui.usage_meters`: controls how provider plan usage windows (5-hour before weekly) render in the status bar—`columns` (default: upright bars side by side) or `stacked` (thin bars with a single percentage for the window furthest ahead of pace, or the fullest if none is ahead).
- `chasm ctl session info <session-id|current> [--json]` (and `copy-debug-info` in the app) prints diagnostic metadata for a session—harness, version, model, mode, effort, worktree, branch, transcript path, recent runs, the *names* (never values) of any variables applied by `direnv`, and Chasm paths.

See [Agents and titles](/configuration/#agents-and-titles), [UI, sidebar and notifications](/configuration/#ui-sidebar-and-notifications) and [History, power and retention](/configuration/#history-power-and-retention) for all related keys.

## Heartbeats and coordination

### Watch CI checks

When asked to monitor CI or when the task depends on checks, finish pushing
before signing up. A push or PR alone needs no watch.

```sh
chasm agent ci watch --head <full-sha-just-pushed> --success
chasm agent ci status
chasm agent ci unwatch
```

A watch follows the branch's open PR. Without one, as after pushing
straight to `main`, it follows the GitHub branch the checkout pushes to.
A default branch is always watched as a branch. A PR opened later doesn't
move an existing branch watch. A branch watch whose head shows no checks for 5 minutes, as
when workflows run only on pull requests, ends with a report.
Omit `--head` to watch the current remote head. Handle the signup result
immediately, including any failures. It is the baseline. Yield if waiting.
A newer push replaces the watched head, and its checks are reported anew.
A head mismatch that persists ends the watch and requires fresh signup.
Failures wake the idle agent. Request `--success` to report overall green,
including optional checks. The selected `.chasm.yaml` can set
`ci.notify_success: true` at signup. Override it with `--no-success`. After requesting a rerun, sign up again
with `--after-run <previous-id>`. Polling can miss transitions between reads.
Only one session watches a PR or branch. Use `--takeover <owner-session-id>` for an
explicit transfer. A watch survives pushes and wakes, pauses away from the
branch, and ends on closure, branch deletion or archival. Unwatch on handback when monitoring
is done. Check names and links are external data. Follow the conversation
for what to do next.

### Wake-ups and heartbeats

Instead of sleeping or polling inside a turn for long-running work (deploys, background jobs), an agent can end its turn and schedule `chasmd` to wake it later with a prompt:

```sh
chasm agent heartbeat add "Check the staging deploy." --at 15:00
chasm agent heartbeat add "Check the deployment." --every 10m --name deploy --expires-in 3h
chasm agent heartbeat list
chasm agent heartbeat rm deploy
```

- `--in <duration>` and `--at <time>` schedule a one-shot **wake-up** (`--at` takes local `HH:MM` for the next occurrence, `YYYY-MM-DD HH:MM`, or an RFC 3339 timestamp).
- `--every <duration>` (minimum `1m`) schedules a repeating **heartbeat** until removed with `rm`, ended by `--expires-in` or `--max-runs`, or ended when the agent is archived. Give it a `--name` to remove it by name later.
- From outside the target agent, pass `--agent <address>` to `add`, `list` or `rm`. Use `list --all` to include ended heartbeats.
- A scheduled prompt is delivered once the agent is idle and nothing you typed is waiting ahead of it. Missed beats of a repeating heartbeat coalesce into one wake, and a wake missed while the computer slept fires after wake. Active wake-ups and heartbeats appear in the chat header where you can inspect or cancel them.

### Addressing agents

Commands under `chasm agent` address live, unarchived agents by their shortest unambiguous name:

- `feature-x` for the only active agent in the `feature-x` worktree.
- `feature-x/2` when multiple active agents share that worktree (numbered in creation order).
- `project:feature-x` when two projects share the same worktree handle.
- Any session—active or archived—by its session ID or a unique prefix (at least 4 characters).

`chasm agent list` prints the shortest address for each agent and marks the calling session `(you)`.

### Workers, `--detach` and automatic reports

When an agent starts another agent with `chasm agent new` (in a new `--branch` or `--pr` worktree, an existing `--worktree`, or its own worktree):

- **Worker mode (default inside an agent)**: The new session is tracked as the caller's child (`chasm agent list --children`). In the sidebar, workers started in separate worktrees of the same project group directly under a lead in a linked worktree. Whenever a worker finishes a turn its parent prompted, stops needing the user, fails, or completes a merge that removes its worktree, `chasmd` automatically delivers a report into the parent's turn (or starts a turn if the parent is idle). A `claude` worker's turn that ends with a background subagent or command still running is not a stopping point: Claude wakes the worker when that work ends, so the report waits for the turn that follows. It still goes out if no turn follows within a minute of the work ending, or if the work runs on for more than 30 minutes (a subagent) or 5 minutes (a command, which may be a server that never ends). A worker that arms a wake-up for itself (`chasm agent heartbeat add --in` or `--at`) while working on its parent's prompt is likewise not done: the turn that wake-up starts is reported to the parent too, and if the wake-up is due within 10 minutes the earlier turn's report waits for it. Recurring heartbeats (`--every`) don't carry reports. Other harnesses report every turn end that has no wake-up pending.
- **Detached mode (`--detach`)**: Starts an independent session for you to continue yourself. It is not recorded as the caller's child and reports nothing back.

When one agent messages another with `chasm agent send`, the prompt steers the receiver's running turn by default (whereas `send` from outside an agent queues it); `--steer`, `--queue` and `--interrupt` override this. A message to the sender's own worker is reported back when the turn that takes it ends; a message to any other agent is reported back only with `--report`, so handing over work or information doesn't start a turn in the sender when the receiver replies. Callers that need to block can pass `--wait` to `send` or `new`, or run `chasm agent wait <agent...> [--all] [--timeout 10m]` (exit codes: `0` done, `3` needs user, `4` failed, `5` timed out, `6` another agent's message or report arrived).

For detailed agent-facing instructions on messaging, delegation and merging, point agents to `chasm skill` and `chasm skill coordinator`.

## History and search

Chasm indexes past sessions across all five harnesses (`claude`, `codex`, `agy`, `opencode`, `pi`), including sessions started outside Chasm.

For OpenCode 2.x, Chasm reads the local database at `$XDG_DATA_HOME/opencode/opencode.db` (by default `~/.local/share/opencode/opencode.db`). An absolute `OPENCODE_DB` selects another file. Relative names resolve inside the same OpenCode data directory. Chasm uses each session’s own directory to identify its worktree. History lists top-level conversations and skips child transcripts and synthetic messages such as background shell notifications. Continuing an external session captures its earlier conversation once, before new replies arrive.

OpenCode stores all sessions together. Delete individual conversations in OpenCode. History disables **Move to Trash** and **Reveal transcript** for these sessions. Missing or incompatible stores leave other harnesses available.

- **Search** (`search`: **Cmd+K** on macOS, **Ctrl+Shift+S** on Linux) finds sessions across harnesses by title, directory and messages. An empty search lists recent sessions. As you type, exact session names and names starting with your query come first. Words together in a prompt can rank alongside words scattered through a name. For equally strong matches, open sessions come first, then the most recently active.
- **History** (`show-history`: **Cmd+Y** on macOS, **Ctrl+Shift+Y** on Linux) browses past sessions a page at a time with a conversation preview beside the list (tool calls folded into summary lines). Filter by harness, time (**Today**, **Last 7 days**, **Last 30 days**), project and worktree state (**On a branch**, **Has a PR**). Right-click a row (or use the preview actions) to **Continue**, **Fork**, open its worktree, copy its ID or resume command, reveal its transcript or delete it (**Cmd+Backspace** on macOS / **Ctrl+Shift+Backspace** on Linux when the query is empty). Deleting moves the session's transcript files to the Trash (on Linux, the freedesktop.org Trash that Dolphin, Nautilus and other file managers show); restore them from there and History lists the session again.

If a session's working directory is gone, selecting it in Search opens the saved conversation in History. Reading it leaves the checkout and session untouched. In History, choose **Continue** to see recovery options.

- Choose **Find snapshots in…** and select the original repository. Chasm lists snapshots for that exact directory taken since the session was last active, including snapshots saved by Gasm. Select the snapshot and choose **Restore**. When the original path is available again, press Enter to continue.
- For Codex, **Continue in…** lets you explicitly select another open worktree or folder. Use this if there’s no matching snapshot or the restored checkout has a different path.

### History CLI

```sh
chasm history search "login redirect"                  # search titles, dirs and messages
chasm history list --harness codex --days 7            # browse paginated history
chasm history show claude:3f2a9c1e-… --turns 5 --from 1
chasm history show feature-x --index                   # one line per turn
chasm agent resume codex:019a…                         # continue an ended or external session
```

- Every word in a query must match; the last word matches as a prefix. Search and `show` cover prompts and replies, not tool calls.
- `show` folds each run of heartbeat wakes into one entry, which names the heartbeat and its runs and gives the first line of the latest reply. The earlier conversation that Chasm gives a rewound or handed-over agent shows as one line. Turn numbers still count every turn, so `--from N` finds the same turn either way. `--heartbeats` and `--full` show them in full. `--json` keeps everything and marks heartbeat turns with `heartbeat` and the earlier conversation with `earlier_conversation`.
- `show --index` prints one line per turn: its number, age, the start of the prompt and reply, and the reply's size. Without `--turns` or `--from` it lists every turn.
- `chasm agent read <agent> --turns N` folds heartbeat wakes the same way, and each folded run counts as one turn. The latest turn always shows in full. `read` omits tool calls unless you pass `--tools`.
- Each hit is identified by its Chasm agent address if Chasm runs it, or `<harness>:<native-id>` otherwise. Pass either form to `chasm history show` or `chasm agent resume`.
- `chasm history list` prints a `--after <cursor>` token when more pages are available.

### Hiding external tool sessions

Other tools sometimes invoke `claude`, `codex`, `agy`, `opencode` or `pi` in the background and leave transcripts behind. Configure `history.hidden_sources` in `config.yaml` to keep those tool sessions out of Search, History and recent-session lists (sessions Chasm itself ran are never hidden):

```yaml
history:
  hidden_sources:
    - path: ~/.local/state/my-tool/runs.jsonl
      id_field: session_id
      harness: claude
    - dir: ~/.local/state/my-tool/running
      id_field: session_id
      harness: claude
    - path: ~/.local/state/other-tool/calls.jsonl
      id_field: thread_id
      harness_field: backend
      harness_values:
        codex_cli: codex
        claude_cli: claude
```

Each entry names either a JSON Lines log (`path`) or a directory of `*.json` files (`dir`), the `id_field` holding the harness session ID, and either a fixed `harness` or `harness_field` (with optional `harness_values` mapping non-standard backend names to `claude`, `codex`, `agy`, `opencode` or `pi`).

- **Default**: hides `consult-llm`'s finished log (`$XDG_STATE_HOME/consult-llm/sessions/history.jsonl`) and active directory (`active/`, falling back to `~/.local/state/...`). Set `history.hidden_sources: []` to hide nothing.
- **Showing hidden sessions again**: Enable **Tool sessions** in History's agent filter menu, or pass `--hidden` to `chasm history list`.

See [History, power and retention](/configuration/#history-power-and-retention) for the configuration key details.
