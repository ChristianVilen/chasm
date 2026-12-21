---
title: Configuration
description: Customize Chasm's appearance, keyboard shortcuts, terminal, agents, and per-repository worktree workflows with config.yaml and .chasm.yaml.
---

Chasm uses two YAML configuration files:

- **User settings** in `~/.config/chasm/config.yaml` (or `$XDG_CONFIG_HOME/chasm/config.yaml`, or the path in `CHASM_CONFIG`).
- **Project settings** in `.chasm.yaml` inside a git repository.

You can adjust most settings from the in-app **Settings** view (which writes directly back to `config.yaml`), or edit the YAML file by hand. Chasm watches `config.yaml` and reloads changes automatically as soon as you save.

![In-app Settings view for configuring agents, appearance, terminal, and other user defaults](../../assets/screenshots/settings.png)

<p class="media-caption">Change settings in the Settings view, which writes straight back to config.yaml.</p>

## Starter `config.yaml`

Here is a practical example covering the settings most people customize:

```yaml
project_roots:
  - ~/code

editor: zed

ui:
  theme: system
  light_theme: catppuccin-latte
  dark_theme: default
  text_size: 14

terminal:
  theme: app
  font_family: JetBrains Mono
  font_size: 13
  copy_on_select: true

agents:
  default_harness: claude
  order: [claude, codex, pi, agy, opencode]
  idle_stop: 1h
  auto_continue: true

keys:
  prefix_key: ctrl-f
```

## Appearance and sidebar

Configure how Chasm looks and how projects and worktrees are ordered:

```yaml
ui:
  theme: system              # default, system, or any built-in theme name
  light_theme: catppuccin-latte
  dark_theme: default
  text_size: 14              # body text size in px (11–22)
  spinner: spinner           # working-agent animation style
  spinner_color: green       # working indicator only: named theme colour or #rrggbb
  inactive_pane_opacity: 0.62 # 0 to 1 (default: 0.62); 1 disables dimming on split panes
  usage_meters: columns      # columns or stacked
  window_decorations: client # Linux and Windows: client (default) or server

sidebar:
  sort: manual               # manual or activity
  outside_processes: none    # none or all (list non-Chasm processes in worktree cards)
```

On Linux, Chasm draws its own title bar buttons, border, rounded corners and shadow by default. Set `ui.window_decorations: server` to use your desktop's title bar and frame instead, as on KDE Plasma with Breeze. On Windows, Chasm hides the system title bar by default and draws minimize, maximize and close buttons in its top row. Windows still handles dragging, double-click to maximize, the window menu and snap layouts there. Set `ui.window_decorations: server` to keep the Windows title bar. The `CHASM_WINDOW_DECORATIONS` environment variable (`client` or `server`) overrides the setting. Chasm reads both when it starts, so restart it after changing either. Desktops that only support one kind, such as GNOME, which has no server-side decorations, use that kind whatever you set.

Built-in themes include `default` (Default Dark), `catppuccin-latte`, `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha`, `tokyo-night`, `tokyo-night-storm`, `tokyo-night-day`, `gruvbox-dark`, `gruvbox-light`, `nord`, `dracula`, `rose-pine`, `rose-pine-moon`, `rose-pine-dawn`, `one-dark`, `solarized-dark`, `solarized-light`, `github-dark`, `github-light`, and `kanagawa`.

## Terminal

Terminals inherit your app theme by default, or can mirror your existing Ghostty setup:

```yaml
terminal:
  theme: ghostty             # app (default) or ghostty
  font_family:
    - JetBrains Mono
    - Symbols Nerd Font
  font_size: 13
  line_height: 1.2
  shell: /bin/zsh            # default: your login shell
  scrollback: 10000
  copy_on_select: true       # default: true
  cursor_blink: false        # default: false
  option_as_meta: false      # default: false on macOS, true on Linux
  remain_on_exit: false      # keep pane open after process exits
  popup_scope: worktree      # worktree (default) or global (shared)
  popup_size: big            # small, medium, big, large, 70%, or { width: 140, height: 80% }
```

When `terminal.theme` is set to `ghostty`, Chasm reads your Ghostty config for colours, font family, font size, line height, cursor blink, and unfocused split opacity, and stays in sync when your Ghostty config changes. Any key you set explicitly in `config.yaml` overrides Ghostty's value.

See [Terminals](/terminals/) for more on splits, popup shells, and terminal behaviour.

## Keyboard shortcuts and prefix key

Chasm supports both direct shortcuts and a tmux-style **prefix key** (`ctrl-f` on macOS, `ctrl-shift-space` on Linux). You can change the prefix key, disable it with `none`, or override individual bindings:

```yaml
keys:
  prefix_key: ctrl-a         # or none to disable prefix mode
  prefix:
    "|": split-right
    "-": split-down
  direct:
    cmd-k: choose-window
  composer:
    ctrl-j: none             # give a key back to the text field
```

You can also define custom **popups** (temporary floating terminals) and **scripts** and bind them to keys:

```yaml
popups:
  git:
    command: lazygit
    dir: worktree            # pane (default), worktree, project, or a path
    size: large

keys:
  prefix:
    g: popup git
```

See [Keyboard shortcuts](/keyboard-shortcuts/) for the full list of default bindings and available commands.

## Agents and titles

Control which [agents](/agents/) appear in the picker, their starting modes, and how Chasm manages idle processes and session titles:

```yaml
agents:
  default_harness: claude    # claude, codex, agy, pi, or opencode
  order: [claude, codex, pi] # order in the picker and Shift-Tab; unlisted agents are hidden
  default_mode:
    claude: default
    codex: bypassPermissions
    opencode: default        # default (Build) or plan
  idle_stop: 1h              # stop idle agent processes to free memory (or off)
  auto_continue: true        # resume automatically after a rate limit resets
  direnv: true               # load allowed .envrc files when starting agents
  hide_older_models:
    codex: false             # true shows only the newest version per GPT family
  presets:
    reviewer:
      harness: codex
      model: gpt-5.4
      effort: high

titles:
  generate: true             # generate short session titles from the first prompt
  harness: claude            # claude, codex, or pi (default: first installed)
  model: haiku               # default: haiku for Claude Code, harness default otherwise
```

## Projects, editor, notifications, and power

```yaml
# Directories scanned for git repositories in the Open Project picker
project_roots:
  - ~/code
  - ~/work

# Command used to open a worktree or file (e.g. zed, "code --new-window", nvim)
# Terminal editors like nvim or hx open in a new terminal tab inside Chasm.
editor: zed

# macOS notification sounds (a macOS sound name, or none)
notifications:
  sound:
    needs_you: Glass
    finished: Pop
    shell: none

power:
  keep_awake: while_working  # while_working (default) or off
```

If you need separate accounts or credentials for work and personal repositories, configure `profiles` in `config.yaml`. See [Profiles and history](/profiles-and-history/) for details.

## Worktree defaults

`config.yaml` can set defaults that apply across all repositories (individual repos can override branch, file, hook, and pane settings in `.chasm.yaml`):

```yaml
worktree:
  directory: ~/worktrees/{project} # default: <project>__worktrees beside the main checkout
  naming: full                     # full (default) or basename (part after last /)
  prefix: ""                       # optional prefix for worktree directory names
  hook_shell: [bash, -c]           # shell used to run hooks
  hook_timeout: 10m                # timeout per hook
  cleanup:
    idle_after: 14d                # mark worktrees idle after this duration
    disposable:                    # ignored files/dirs safe to delete without asking
      - target
      - node_modules
      - .venv
      - dist
      - build
  remove_on_merge:                 # project names whose merged worktrees auto-remove
    - my-app
```

## Project configuration (`.chasm.yaml`)

Place a `.chasm.yaml` file at the root of a repository (or inside a monorepo package) to share worktree setup with your team. Settings in `.chasm.yaml` override the `worktree:` defaults from `config.yaml` for that repository.

```yaml
worktree:
  main_branch: main          # repository's main branch
  base_branch: main          # default base branch for new worktrees
  rebase: true               # rebase before fast-forward merging (default: true)

  files:
    copy:                    # relative paths or globs copied from the main checkout
      - .env.local
    symlink:                 # relative paths or globs symlinked to the main checkout
      - history
      - AGENTS.md

  hooks:
    post_create:             # run after creating a worktree and copying/linking files
      - npm install
    pre_merge:               # run before merging; a non-zero exit aborts the merge
      - npm test
    pre_remove:              # run before removing a worktree
      - scripts/stop-dev || true

  panes:                     # default tab layout when opening a new worktree
    - kind: agent
      focus: true
    - kind: terminal
      name: server
      command: npm run dev
      split: right           # right or down (subsequent panes only)
      percent: 40            # 1–99
      target: 0              # 0-based index of the earlier pane to split

ci:
  notify_success: false      # notify when watched CI checks succeed
```

### Pane layout rules

- At most one pane can have `kind: agent`, at most one can have `focus: true`, and at most one can have `zoom: true`.
- Only `kind: terminal` panes accept `command`.
- `split`, `percent`, and `target` apply only to panes after the first.

See [Worktrees](/worktrees/) for details on how hooks, file copying, snapshots, and cleanup work day to day.
