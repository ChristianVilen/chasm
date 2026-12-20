---
title: Configuration
description: Lookup reference for config.yaml settings, channel overrides, and environment variables.
---

Chasm reads all settings from one `config.yaml` file shared across every channel. Any key you omit uses its default.

To change a setting, open **Settings…** (`⌘,` on macOS, the command palette, or the sliders button at the bottom of the sidebar) or run `chasm config edit`:

```yaml
editor: zed
ui:
  theme: tokyo-night
terminal:
  font_family: JetBrains Mono
  font_size: 13
keys:
  prefix_key: ctrl-space
```

Saving `config.yaml` updates UI, theme, sidebar, notification, terminal appearance, keymap, popup, script, `agents.order`, and `agents.hide_older_models.codex` settings right away. Process-level settings (`terminal.shell`, `terminal.scrollback`, `agents.direnv`, `worktree.hook_timeout`) apply to terminals and hooks started afterward.

## Config file and commands

Chasm resolves `config.yaml` in order:

1. `$CHASM_CONFIG` (if set and non-empty)
2. `$XDG_CONFIG_HOME/chasm/config.yaml` (if `$XDG_CONFIG_HOME` is absolute)
3. `~/.config/chasm/config.yaml`

If the file is missing, Chasm uses built-in defaults.

| Command | Effect |
| --- | --- |
| `chasm config path` | Print the resolved path to `config.yaml`. |
| `chasm config check` | Validate `config.yaml` for the active channel (exits `1` on errors). With `chasmd` running, also warns about projects or sessions owned by missing profiles. |
| `chasm config show` | Print effective settings and their source (`# default`, `# ghostty`, `# alacritty`, `# file`, or `# channels.<channel>`). Omits `profiles.<id>.env` values. |
| `chasm config edit` | Open `config.yaml` in `$VISUAL`, `$EDITOR`, or `vi` (creating parent directories if needed), then run `chasm config check`. |

### Settings UI and diagnostics

Controls in **Settings…** rewrite only the matching key in `config.yaml` while keeping comments and other lines; **Reset** removes the key. Keys overridden by the active channel, written in unsupported YAML forms, or stored as lists and maps (profiles, keys, popups, scripts, presets) are read-only in the UI; click **Edit in config.yaml** to edit them. The composer's Mode menu also writes `agents.default_mode.<harness>` when you choose **Use … for new … sessions**.

Open **Diagnostics** from Settings, by typing `doctor` in the command palette, or by clicking **Diagnose** on a failure banner to check your install, daemon, config, agent tools, and notifications. Switch to **All checks** to view passing results, or click **Copy report** to preview and copy a redacted summary without paths, profile names, or raw errors.

### Formats and error handling

Durations must be positive and include units (`30s`, `10m`, `1h 30m`, `7d`). Paths expand a leading `~` or `~/` to `$HOME` and must be absolute after expansion. Names for presets, popups, popup sizes, scripts, and profile IDs use ASCII letters, digits, `-`, and `_`. A `~`, `null`, or empty value leaves a key unset so it inherits from the layer below.

If `config.yaml` is unreadable or invalid YAML, Chasm keeps the last valid config (or defaults). A single invalid key falls back to the layer below while valid keys apply. Unknown keys warn, except inside `profiles.<id>` where they error so a typo cannot silently route work to another account.

## Channel overrides

All channels read the same `config.yaml` (see [Overview](/overview/)). Put per-channel overrides under `channels.<channel>`:

```yaml
retention:
  keep: 7d

channels:
  dev-feature:
    retention:
      keep: 1h
    terminal:
      remain_on_exit: true
```

Merge order, lowest to highest: built-in defaults (plus inherited Ghostty or Alacritty values), top-level `config.yaml`, then `channels.<channel>` for the active channel only. Fixed keys override individually; named maps (`keys`, `popups`, `popup_sizes`, `scripts`, `agents.presets`) merge per entry; `profiles` under a channel replaces the entire top-level `profiles` section.

## Projects and editor

See [Workspace](/workspace/) for project picker and editor workflows.

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `project_roots` | List of absolute paths (`~/` allowed) | None | Directories scanned for direct child git repos in the project picker (active profile `roots` are included too). Also editable in **Settings → Projects and worktrees**. |
| `editor` | Command string or mapping | Auto-detected | Command for opening worktrees and files. A string (like `editor: zed`) is shorthand for `editor.command`. |
| `editor.command` | Command string | Auto-detected | Opens worktrees, and files when `editor.file` is unset. Split into words without a shell; Chasm appends the path and line syntax when known. |
| `editor.file` | Command template string | Derived from `editor.command` | Opens a file at a line. Must start with a literal program word and include `{path}`. |
| `editor.in` | `auto` \| `split-right` \| `split-down` \| `tab` \| `popup` \| `app` | `auto` | Where the editor runs. `auto` opens known terminal editors (`vi`, `vim`, `nvim`, `lvim`, `hx`, `helix`, `kak`, `nano`, `pico`, `micro`, `emacs`, `emacsclient`, `mg`, `ne`, `joe`, `jed`, `amp`) in a new terminal tab and others as a separate app. |
| `editor.keep` | Boolean | `false` | Keep a terminal pane open with its exit status after the editor exits instead of closing it. |
| `editor.size` | Size spec | `big` | Popup size when `editor.in` is `popup` (see [Popups](/configuration/#popups)). |

When `editor` is unset, Chasm uses the first of `$VISUAL` and `$EDITOR` that names a known editor, then falls back to an installed GUI editor (Zed, Cursor, VS Code, or Sublime Text on macOS; `zed`, `zeditor`, `cursor`, `code`, `codium`, `subl`, `kate`, `kwrite`, `gedit`, or `gnome-text-editor` on Linux).

`editor.file` expands `{path}` (absolute file path), `{line}` and `{column}` (1-based, `1` if unknown), `{root}` (worktree root or file directory), and `{{` / `}}` for literal braces. Expansion happens inside each word without a shell, so spaces stay intact.

## Agents and titles

See [Agents](/agents/) for modes, lifecycle, and presets. Pi (`pi`) has no permission modes.

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `agents.default_mode.claude` | `default` \| `acceptEdits` \| `plan` \| `auto` \| `bypassPermissions` | Claude Code's `permissions.defaultMode` | Permission mode for new Claude Code sessions. |
| `agents.default_mode.opencode` | `default` \| `plan` | OpenCode's default | Start new OpenCode sessions in Build (`default`) or Plan. |
| `agents.default_mode.agy` | `default` \| `acceptEdits` \| `plan` \| `bypassPermissions` | `bypassPermissions` | Permission mode for new Antigravity (`agy`) sessions. |
| `agents.default_mode.codex` | `default` \| `acceptEdits` \| `auto` \| `bypassPermissions` | `bypassPermissions` | Permission mode for new Codex sessions. |
| `agents.hide_older_models.codex` | Boolean | `false` | Show only the newest version per GPT suffix family in the Codex model picker (keeps the active model visible; CLI and presets still use the full catalog). |
| `agents.idle_stop` | Duration or `off` | `1h` | Stop idle agent processes after this long to free memory; the session stays open and resumes on your next prompt. Agents with background tasks, open requests, or queued prompts stay running. |
| `agents.auto_continue` | Boolean | `true` | Send a short continuation prompt once a reported rate-limit reset time passes, unless you messaged, archived, or snoozed the session. |
| `agents.direnv` | Boolean | `true` | Load `direnv export json` (3s timeout) when `direnv` is on `PATH` for agents, `chasm terminal create --command`, popups, and scripts. Respects `direnv allow`. Profile settings, `CHASM_*`, and Chasm's `PATH` prefix win. |
| `agents.default_harness` | `claude` \| `agy` \| `pi` \| `codex` \| `opencode` | `claude` | Fallback harness for `chasm agent new` when `--harness`, `--agent`, and the calling session do not choose one. |
| `agents.order` | Unique list of `claude`, `agy`, `pi`, `codex`, `opencode` | `[claude, pi, agy, codex, opencode]` | Order of harnesses in the agent picker, `⇧⇥` in a new composer, and **Continue in…**. Omitted harnesses are hidden there. |
| `titles.generate` | Boolean | `true` | Generate short session titles when the first prompt starts a turn (runs without tools or saved session). |
| `titles.harness` | `claude` \| `codex` \| `pi` | First installed of `claude`, `codex`, `pi` | Harness used for session titles and prompt-based branch names. |
| `titles.model` | Model ID (no spaces, no leading `-`) | `haiku` for `claude`; harness default for `codex` and `pi` | Model passed via `--model` to `titles.harness`. |

### Agent presets

Define presets under `agents.presets.<name>` for `chasm agent new --agent <name>`. Invalid presets are ignored.

| Field | Values | Default | Effect |
| --- | --- | --- | --- |
| `harness` | `claude` \| `agy` \| `pi` \| `codex` \| `opencode` | Resolved by `chasm agent new` | Harness to launch (omitted validates `model` and `effort` against `claude`). |
| `model` | Model string | Harness default | `fable`/`opus`/`sonnet`/`haiku` for `claude`; `<provider>/<model>` for `pi` and `opencode`; any non-empty model ID for `agy` and `codex`. |
| `effort` | Effort string | Harness default | `low`-`max` for `claude`; `low`-`xhigh` for `agy`; `off`/`minimal`/`low`-`max` for `pi`; any model-supported value for `codex` and `opencode`. |

```yaml
agents:
  presets:
    reviewer:
      harness: codex
      model: gpt-5.5
      effort: high
```

## Worktree

Set personal worktree defaults in `config.yaml` (or under `channels.<channel>`). A repo's `.chasm.yaml` can override shared fields (`main_branch`, `base_branch`, `rebase`, `files.copy`, `files.symlink`, `hooks.post_create`, `hooks.pre_merge`, `hooks.pre_remove`, `panes`). Run `chasm config show --project` to see the winning values. See [Worktrees](/worktrees/) for setup and hooks.

`ci.notify_success` (boolean, default `false`) is valid only in `.chasm.yaml`. Set it to `true` so new CI watches wake the agent on passing checks as well as failures (`--success` / `--no-success` override it per watch).

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `worktree.directory` | Path template | Built-in worktree root | Directory template for worktrees (for example `../{project}__worktrees`). |
| `worktree.naming` | `full` \| `basename` | `full` | Use the full branch name or only its last path segment for folder names. |
| `worktree.prefix` | String | `""` | Prefix prepended to worktree folder names. |
| `worktree.hook_shell` | Command list | Login shell | Shell command for running hooks (for example `[bash, -c]`). |
| `worktree.hook_timeout` | Duration | `10m` | Max runtime for a `post_create` or `pre_remove` hook before its process group is stopped. |
| `worktree.cleanup.idle_after` | Duration | `14d` | Inactivity time before `clean-up-worktrees` and `chasm worktree clean` mark a worktree idle. |
| `worktree.cleanup.disposable` | List of names (no `/`, `.`, `..`; `[]` allowed) | `[target, node_modules, .venv, dist, build, .next, .DS_Store, __pycache__, .pytest_cache, .mypy_cache, .ruff_cache, .turbo, .cache]` | Git-ignored files and folders deleted without asking when removing a worktree. |
| `worktree.remove_on_merge` | List of project names | `[]` | Projects whose worktrees `chasmd` removes automatically once their PR merges and nothing holds them. |

## Terminal

See [Workspace](/workspace/) and [Popup shell](/popups/#popup-shell).

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `terminal.shell` | Absolute executable path (`~/` allowed) | Login shell, else `/bin/zsh` | Shell for terminals, popup shells, custom popups, and scripts. |
| `terminal.scrollback` | Integer `>= 0` (`0` disables) | `10000` (cap `1000000` lines / `4000000` cells) | Scrollback lines kept by new terminals. |
| `terminal.cursor_blink` | Boolean | `false` | Blink the focused terminal cursor by default (programs can still override via `DECSCUSR`). |
| `terminal.option_as_meta` | Boolean | `false` (macOS), `true` (Linux) | Send Option/Alt chords as `Esc`-prefixed Meta instead of composing characters. |
| `terminal.theme` | `app` \| `ghostty` | `app` | Color terminals from `ui.theme` (`app`) or your Ghostty config (`ghostty`). |
| `terminal.padding_color` | `background` \| `extend` \| `extend-always` | `extend` | How padding around the terminal grid is colored (`background`: terminal/OSC 11 background; `extend`: edge cells except mixed/powerline top or bottom rows; `extend-always`: always extend). |
| `terminal.font_family` | String or list of font families | Ghostty, then Alacritty, else `[JetBrains Mono, SF Mono, Menlo]` | Monospace font stack for terminals and chat code, diffs, and tool output. |
| `terminal.font_size` | Number, `6` to `72` (pt) | `12` | Base terminal font size (independent of `ui.text_size`). |
| `terminal.line_height` | Number, `1` to `3` | `1.5` | Line height multiple (never smaller than the font's own height). |
| `terminal.remain_on_exit` | Boolean | `false` | Keep a terminal pane open with its exit status after exit (`Enter` starts a new shell). |
| `terminal.copy_on_select` | Boolean | `true` | Copy mouse-selected terminal text on release while keeping the selection. |
| `terminal.popup_size` | Size spec | `big` | Size of the popup shell (`toggle-popup`). See [Popups](/configuration/#popups). |
| `terminal.popup_scope` | `worktree` \| `global` | `worktree` | One popup shell per worktree (`worktree`) or one per profile in `$HOME` (`global`). |

### Following Ghostty

Set `terminal.theme: ghostty` to match your Ghostty terminal setup. Chasm watches `$XDG_CONFIG_HOME/ghostty/{config,config.ghostty}` (plus `~/Library/Application Support/com.mitchellh.ghostty/` on macOS), `config-file` includes (`?` prefix for optional files), and theme files (`ghostty/themes/`, `$GHOSTTY_RESOURCES_DIR/themes`, `Ghostty.app`, or Linux XDG data dirs), reloading open terminals on save. `theme = light:A,dark:B` follows OS appearance.

Keys you set in `config.yaml` win over Ghostty. Otherwise Chasm maps:

| Ghostty setting | Chasm setting | Fallback if unset in Ghostty |
| --- | --- | --- |
| `background`, `foreground`, `palette` 0-15, `cursor-color`, `cursor-text`, `selection-background`, `bold-color` | Terminal palette | Ghostty defaults (without `selection-background`, blends foreground into background) |
| `font-family` | `terminal.font_family` | Chasm default stack |
| `font-size` | `terminal.font_size` | `13` (macOS), `12` (Linux) |
| Cell height | `terminal.line_height` (`1`) | `1` |
| `cursor-style-blink` | `terminal.cursor_blink` | `true` |
| `unfocused-split-opacity` | `ui.inactive_pane_opacity` (`0.15`-`1`) | `0.7` |

If no Ghostty config is found, terminals keep the app theme and Settings warns. Only terminals follow Ghostty; set `ui.theme` to match the rest of the app. X11 color names, `cell-foreground`/`cell-background`, `selection-foreground`, `cursor-style`, `font-weight`, `adjust-cell-height`, window padding, opacity/blur, keybinds, and shell integration are ignored.

## UI, sidebar and notifications

See [Workspace](/workspace/) and [Agents](/agents/).

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `ui.theme` | `default` \| `system` \| theme slug | `default` | App and terminal theme, or `system` to follow OS light/dark mode. |
| `ui.light_theme` | Built-in theme slug | `catppuccin-latte` | Light theme when `ui.theme: system`. |
| `ui.dark_theme` | Built-in theme slug | `default` | Dark theme when `ui.theme: system`. |
| `ui.text_size` | Integer, `11` to `22` (px) | `14` | Base UI body text size (rows and icons scale with it). |
| `ui.usage_meters` | `columns` \| `stacked` | `columns` | Status bar plan usage style (5-hour before weekly): upright bars or stacked bars with percentage. |
| `ui.spinner` | `spinner` \| `pulse-bars` \| `neural-matrix` \| `quad-stepper` \| `braille-trace` \| `breathing-core` \| `log-tail` | `spinner` | Working-agent animation style. |
| `ui.spinner_color` | `green` \| `accent` \| `cyan` \| `amber` \| `purple` \| `coral` \| `neutral` \| `"#rrggbb"` | `green` | Color for working agents and elapsed time (quote hex values in YAML). |
| `ui.inactive_pane_opacity` | Number, `0` to `1` | `0.62` | Opacity of unfocused panes in a split (`1` turns off dimming). |
| `sidebar.outside_processes` | `all` \| `none` | `none` | Show external processes working in a worktree as sidebar rows (`all`), or keep them in the hover card and Processes popover (`none`). |
| `sidebar.sort` | `manual` \| `activity` | `manual` | Start with manual order or sort worktrees and rows by recent activity within each project. |
| `notifications.sound.needs_you` | macOS sound name, filename, or `none` | `none` | Sound when an agent needs your approval or answer. |
| `notifications.sound.finished` | macOS sound name, filename, or `none` | `none` | Sound when an agent finishes a turn. |
| `notifications.sound.shell` | macOS sound name, filename, or `none` | `none` | Sound when a terminal sends an OSC 9 or 777 notification. |

### Themes

21 built-in themes:

| Family | Dark | Light |
| --- | --- | --- |
| Default | `default` | - |
| Catppuccin | `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha` | `catppuccin-latte` |
| Tokyo Night | `tokyo-night`, `tokyo-night-storm` | `tokyo-night-day` |
| Gruvbox | `gruvbox-dark` | `gruvbox-light` |
| Rosé Pine | `rose-pine`, `rose-pine-moon` | `rose-pine-dawn` |
| Solarized | `solarized-dark` | `solarized-light` |
| GitHub | `github-dark` | `github-light` |
| Standalone | `nord`, `dracula`, `one-dark`, `kanagawa` | - |

Preview themes live with `select-theme` (`<prefix> t`, **Select theme…** in the command palette, or **Preview…** in Settings): arrow keys preview, `Enter` saves `ui.theme`, and `Esc` reverts. You can also bind `next-theme` and `previous-theme` to step through themes (auto-saves after 1.5s).

### Notification sounds

Sounds play on macOS only, directly from Chasm, so they still work if banners are off (**Turn Off Notification Banners** or System Settings). A sound plays when the session is not snoozed or archived, its pane is not visible (or the window is inactive), and no sound played in the last second (`needs_you` wins ties).

Accepted values: `none`, a built-in macOS sound (`Basso`, `Blow`, `Bottle`, `Frog`, `Funk`, `Glass`, `Hero`, `Morse`, `Ping`, `Pop`, `Purr`, `Sosumi`, `Submarine`, `Tink`), or a plain `.wav`, `.aiff`, or `.caf` filename in `~/Library/Sounds`.

## Popups

See [Popups and scripts](/popups/) for worked examples and `$CHASM_POPUP_OUTPUT` delivery.

Define overlay popups under `popups.<name>` and bind them with `popup <name> [args]`:

| Field | Values | Default | Effect |
| --- | --- | --- | --- |
| `command` | Non-empty string (required) | - | Passed to `<shell> -c`; binding arguments append after a space. |
| `dir` | `pane` \| `worktree` \| `project` \| path | `pane` | Working directory (`~/` expands; relative paths resolve from the pane directory). |
| `size` | Size spec | `medium` | Overlay size, resolved against the window and terminal cells. |
| `paste` | `paste` \| `typed` | `paste` | How `$CHASM_POPUP_OUTPUT` enters a terminal (bracketed paste or typed keys). Composers always insert at the cursor. |
| `title` | String | Popup name | Label shown on shortcut help cards. |

### Popup sizes

`popups.<name>.size`, `terminal.popup_size`, and `editor.size` accept a built-in preset (`small` 40%, `medium` 60%, `big` 80%, `large` 92%), a custom preset under `popup_sizes.<name>`, one value for both axes (`1%` to `100%` or `1` to `1000` cells), or `{ width, height }` mixing percentages and cells. Named presets enforce a `60x16` cell floor (clamped to the window); explicit dimensions do not. Unknown presets fall back to `medium`. Entries in `popup_sizes` must use explicit dimensions.

## Scripts

See [Personal scripts](/popups/#personal-scripts) for an example layout script.

Define personal commands under `scripts.<name>`. They appear in the command palette and can be bound with `script <name>`. Chasm only reads scripts from `config.yaml` and never auto-discovers them from repositories.

| Field | Values | Default | Effect |
| --- | --- | --- | --- |
| `command` | Non-empty string (required) | - | Runs via `<shell> -c` in the selected worktree root with no terminal and a 30-second timeout. Errors and timeouts show a notice with stderr. |
| `title` | String | Script name | Label in the command palette and shortcut card. |

## Keys

See [Keys](/keys/) for default macOS and Linux shortcuts, syntax, and bindable commands.

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `keys.prefix_key` | Key with `ctrl`, `alt`, or `cmd`, or `none` | `ctrl-f` (macOS), `ctrl-shift-space` (Linux) | Arms `keys.prefix` (`none` disables prefix keys). Cannot use reserved OS or clipboard/undo keys. |
| `keys.prefix` | `<key>` or `<key1> <key2>` -> binding | Built-in prefix table + `<prefix_key>: send-prefix` | Shortcuts after `prefix_key`. Values: `<command>`, `popup <name> [args]`, `script <name>`, or `none`. |
| `keys.direct` | `<key>` -> binding | Platform direct table | Single-chord shortcuts without the prefix. Cannot bind `prefix_key` or `ctrl-shift-q` on Linux. |
| `keys.composer` | `<key>` -> composer command or `none` | Platform composer table | Shortcuts inside the chat composer (`send`, `steer`, `stash-draft`, `stop`, `cycle-agent`, `increase-effort`, `decrease-effort`, `none`). |

## Profiles

See [Profiles](/profiles/) for multi-account setup and switching.

Without `profiles`, Chasm runs one implicit `default` profile whose children inherit `chasmd`'s allowlisted base environment plus its harness credentials. With `profiles` configured, `chasmd` strips its own login and API credentials and gives each child only its profile's harness directories and `env`.

Each `profiles.<id>` validates all-or-nothing: any error (including an unknown key) drops that profile. If all profiles fail validation, none are active and Chasm does not fall back to the implicit profile.

| Field | Values | Default | Effect |
| --- | --- | --- | --- |
| `label` | Non-empty string | Capitalized `<id>` | Display name in the UI. |
| `color` | `"#rrggbb"` | Assigned by position (`#7aa2f7`, `#5cc8dc`, `#e0af68`, `#bb9af7`, `#9ece6a`, `#f7768e`) | Profile accent color. |
| `roots` | List of absolute paths (`~/` allowed) | `[]` | Directories belonging to this profile (longest matching root wins). |
| `claude_dir` | Absolute path (`~/` allowed) | `~/.claude` | Sets `CLAUDE_CONFIG_DIR` (left unset when `$HOME/.claude` so Claude's default keychain login applies). |
| `pi_dir` | Absolute path (`~/` allowed) | `~/.pi/agent` | Sets `PI_CODING_AGENT_DIR`. |
| `codex_dir` | Absolute path (`~/` allowed) | `~/.codex` | Sets `CODEX_HOME`. |
| `gh_config_dir` | Absolute path (`~/` allowed) | Unset (`gh`'s default) | Sets `GH_CONFIG_DIR`. |
| `env` | Mapping of `VAR: value` (`null` -> `""`) | `{}` | Extra env vars set on every child, overriding other sources. Cannot set `CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR`, `CODEX_HOME`, `GH_CONFIG_DIR`, or `CHASM_*`. |
| `codex` | Boolean | `true` | Allow Codex in this profile. |
| `opencode` | Boolean | `true` | Allow OpenCode in this profile. |
| `agy` | Boolean | `true` | Allow Antigravity (`agy`) in this profile. |
| `default` | Boolean | `false` (first profile if none sets `true`) | Default profile on startup and for projects outside all `roots` (at most one `true`). |

## History, power and retention

See [Agents](/agents/) for History and session lifecycle.

| Key | Values | Default | Effect |
| --- | --- | --- | --- |
| `history.hidden_sources` | List of source mappings (`[]` hides nothing) | `consult-llm`'s `history.jsonl` and `active/` under `$XDG_STATE_HOME/consult-llm/sessions` | External tool logs/directories hidden from History, search, and recent lists (still shown via "Tool sessions" or `--hidden`). Chasm sessions are never hidden. |
| `power.keep_awake` | `while_working` \| `off` | `while_working` | Prevent idle system sleep while any agent turn is running (`caffeinate -i` on macOS, `systemd-inhibit --what=idle` on Linux). Display sleep and lid close still work. |
| `retention.keep` | Duration | `7d` | Retention window for old receipts and delivered prompts no session reads anymore (sessions and transcripts stay). |
| `retention.prune_every` | Duration | `10m` | Interval between retention cleanup passes. |
| `updates.check` | Boolean | `true` | Background release checks and downloads (installed releases only; **Check for Updates…** and `chasm update` work either way). |

### Hidden source fields

Each `history.hidden_sources` item describes a JSONL file (`path`) or directory of `*.json` files (`dir`):

| Field | Values | Required | Effect |
| --- | --- | --- | --- |
| `path` | Absolute file path (`~/` allowed) | `path` or `dir` | JSON Lines file, one object per line. |
| `dir` | Absolute directory path (`~/` allowed) | `path` or `dir` | Directory of `*.json` files, one object per file. |
| `id_field` | Non-empty string | Yes | Top-level JSON string field holding the session ID. |
| `harness` | `claude` \| `codex` \| `agy` \| `opencode` \| `pi` | `harness` or `harness_field` | Fixed harness for every entry (cannot combine with `harness_field` or `harness_values`). |
| `harness_field` | Non-empty string | `harness` or `harness_field` | Top-level JSON field naming the harness. |
| `harness_values` | Mapping of string -> harness name | No (only with `harness_field`) | Maps custom `harness_field` values to Chasm harness names. |

## Environment variables

### Read by Chasm

| Variable | Effect |
| --- | --- |
| `CHASM_CHANNEL` | Override channel name (1-48 chars of `a-z`, `0-9`, `_`, `-`, starting with a letter or digit). |
| `CHASM_CONFIG` | Override path to `config.yaml` when non-empty. |
| `CHASM_SHELL_ENV` | `1` loads `PATH` from your login shell at `chasmd` startup; `0` skips it (unset: on for installed builds, off for dev builds). |
| `CHASM_NO_UPDATE_CHECK` | Disable background update checks when set. |
| `CHASM_FILE_PICKER_FD_FLAGS` | Replace `fd`'s default flags in `chasm-file-picker` (see [File picker](/popups/#file-picker)). |
| `VISUAL`, `EDITOR` | Used by `chasm config edit` (fallback `vi`) and when `editor` is unset. |
| `XDG_CONFIG_HOME` | Config root (when absolute) for `config.yaml`, Workmux conversion, Ghostty/Alacritty lookup, and `gh` (default `~/.config`). |
| `GHOSTTY_RESOURCES_DIR` | Override bundled Ghostty themes dir (`$GHOSTTY_RESOURCES_DIR/themes`). |
| `XDG_DATA_HOME` | Linux channel data root (`$XDG_DATA_HOME/chasm/<channel>`, default `~/.local/share/chasm/<channel>`). macOS uses `~/Library/Application Support/chasm/<channel>`. |
| `XDG_RUNTIME_DIR` | Linux private (`0700`) socket root (`$XDG_RUNTIME_DIR/chasm/<channel>`, fallback `/tmp/chasm-<uid>/<channel>`). |
| `XDG_STATE_HOME` | State root for default `consult-llm` hidden sources (default `~/.local/state`). |

### Inherited by children

`chasmd` snapshots an allowlist at startup so stray shell variables stay out of child processes:

| Group | Variables |
| --- | --- |
| Shell and locale | `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH`, `TMPDIR`, `LANG`, `LC_*`, `TZ` |
| SSH, proxies, TLS | `SSH_AUTH_SOCK`, `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, `http_proxy`, `https_proxy`, `no_proxy`, `SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS` |
| Linux session | `XDG_DATA_HOME`, `XDG_RUNTIME_DIR`, `WAYLAND_DISPLAY`, `DISPLAY`, `XAUTHORITY`, `XDG_SESSION_TYPE`, `XDG_CURRENT_DESKTOP`, `DBUS_SESSION_BUS_ADDRESS` (`WAYLAND_SOCKET` excluded) |

After restarting a Linux display server or replacing `SSH_AUTH_SOCK`, run `chasm ctl restart` so `chasmd` picks up the new values.

### Set by Chasm on child processes

`chasmd` prepends the active channel's `chasm` directory to `PATH`, sets `WORKMUX_DISABLE_SET_WINDOW_STATUS=1`, applies profile harness dirs and `env`, and sets:

| Variable | Set on | Value |
| --- | --- | --- |
| `CHASM_CHANNEL` | Agents, terminals, popups, scripts | Active channel name. |
| `CHASM_PROFILE` | Agents, terminals, popups, scripts, hooks | Active profile ID (unset for implicit profile). |
| `CHASM_SESSION` | Agents | Current agent session ID. |
| `CHASM_WORKTREE` | Agents (in a worktree), scripts, hooks | Absolute worktree root path. |
| `CHASM_WINDOW` | Scripts | Originating tab (window) ID. |
| `CHASM_PANE` | Scripts | Originating pane ID. |
| `CHASM_PANE_DIR` | Scripts, custom popups | Focused pane directory (falls back to worktree root). |
| `CHASM_CHAT` | Scripts (from chat) | Focused agent session ID. |
| `CHASM_TERMINAL` | Scripts (from terminal) | Focused terminal ID. |
| `CHASM_POPUP_OUTPUT` | Custom popups | Private (`0600`) temp file returned to the target on exit `0`. |
| `CHASM_POPUP_TARGET` | Custom popups | Return target: `composer`, `terminal`, or `none`. |
| `CHASM_POPUP_FG` | Custom popups (from terminal) | Foreground process name of the focused terminal, if known. |
| `CHASM_POPUP_HARNESS` | Custom popups (from composer) | Focused chat harness (`claude`, `codex`, `agy`, `pi`, or `opencode`). |
| `CHASM_HANDLE` | Hooks (`post_create`, `pre_merge`, `pre_remove`) | Worktree directory name. |
| `CHASM_PROJECT_ROOT` | Hooks (`post_create`, `pre_merge`, `pre_remove`) | Main repository checkout path. |
| `CHASM_CONFIG_DIR` | Hooks (`post_create`, `pre_merge`) | Directory holding `.chasm.yaml` inside the worktree. |
| `CHASM_BRANCH` | Hooks (`pre_merge`) | Worktree branch being merged. |
| `CHASM_TARGET_BRANCH` | Hooks (`pre_merge`) | Target branch being merged into. |
