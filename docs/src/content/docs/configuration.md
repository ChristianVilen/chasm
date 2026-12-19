---
title: Configuration
description: Reference for every config.yaml setting, channel overrides, environment variables and Chasm config.
---

Chasm reads its settings from a single YAML file, `config.yaml`, written by hand. Every channel reads the same file, and any setting you leave out uses its default.

## Config file and commands

### File location

Chasm resolves `config.yaml` in this order:

1. `$CHASM_CONFIG`, if set and non-empty.
2. `$XDG_CONFIG_HOME/chasm/config.yaml`, when `$XDG_CONFIG_HOME` is an absolute path.
3. `~/.config/chasm/config.yaml`.

If the file does not exist, every setting uses its default.

### Live reload and edits

`chasmd` reads `config.yaml` at startup, polls its metadata every 250 ms, and reloads once the file stays unchanged for 50 ms. Atomic saves by rename, updated symlinks, and newly created files are all picked up automatically, and changes are published to the desktop app.

- UI (including [themes](/configuration/#themes)), sidebar, notification sound, terminal appearance (`cursor_blink`, `option_as_meta`, `padding_color`, `copy_on_select`, font settings), keymap, popup, script, `agents.order` and `agents.hide_older_models.codex` changes take effect immediately in the app.
- Process-level settings such as `terminal.shell`, `terminal.scrollback`, `agents.direnv`, and `worktree.hook_timeout` apply to what starts afterwards. Running terminals and hooks keep those process-level settings, and `retention.prune_every` takes effect after the current wait.

### Diagnostics

Choose **Diagnostics** in Settings, type `doctor` in the command palette, or click **Diagnose** on a failure banner. The page checks your installation, daemon, configuration, agent tools and notifications. It opens with problems and warnings. Choose **All checks** to see every result and value. Expand a row for evidence, effects and suggested actions.

Checks run locally and leave your settings alone. Open a config problem at its line in your editor, save your changes and choose **Run again**. While checks run, the page keeps previous results visible. Local checks still work offline. When the app reconnects it runs the checks again.

**Copy report** previews the exact text to share. It omits paths, profile names and raw errors. During a run the preview includes only results already available, and stays unchanged as checks finish. Choose **Copy to clipboard** to copy it.

### The Settings page

**Settings…** in the command palette, <kbd>⌘</kbd><kbd>,</kbd> on macOS, or the sliders button at the sidebar's foot opens a page over the panes. It shows `config.yaml` as it applies: each setting's value, its key, and whether that value is the default, a line of the file, or the running channel's override. Clicking a line reference opens the file there in your editor.

The page keeps nothing of its own. A control rewrites its key's line in `config.yaml` (or adds the key at the end of its section, creating the file if needed) and keeps every other line and comment. **Reset** removes the key's line, along with a section that leaves empty. A section that still holds a comment stays. Edits you make in the file show on the page as soon as it reloads.

A setting is read-only on the page when:

- the running channel's entry under `channels.<channel>` sets it, since the top-level key would not apply;
- the file writes it in a form Chasm doesn't edit, such as a flow mapping or a quoted or block scalar;
- the file has a whole-file error, until it reads again;
- the app has lost its connection to `chasmd`.

Lists and mappings (profiles, keys, scripts, popups, presets, project and worktree settings) are shown as they apply, with **Edit in config.yaml** to change them.

Chasm writes to `config.yaml` only from that page and from **Use … for new … sessions** in the composer's Mode menu, which sets `agents.default_mode.<harness>` the same way.

### Validation, errors and warnings

- **Whole-file error**: if the file cannot be read, is invalid YAML, or its top level is not a mapping, nothing in the file applies and `chasmd` keeps the last valid configuration it loaded (or defaults if none was ever loaded).
- **Multiple YAML documents**: only the first document is read, and Chasm emits a warning.
- **Null values**: a plain `~`, `null`, or empty value leaves the key unset so it inherits from the layer below.
- **Invalid key value**: the bad key is reported as an error and keeps the value from below it; valid keys still apply.
- **Unknown keys**: reported as warnings, except inside `profiles.<id>` where an unknown key is an error so a typo never silently falls back to another account's default directory.

Every diagnostic includes the file path, line number, and dotted key path.

### Value formats

- **Durations**: written with units such as `30s`, `10m`, `1h`, `1h 30m`, or `7d`. Must be longer than `0`.
- **Paths**: a leading `~` or `~/` expands to `$HOME`. Directory and executable keys require an absolute path after expansion.
- **Booleans**: `true` or `false`.
- **Names** (presets, popups, popup sizes, scripts, and profile IDs): non-empty ASCII letters, digits, `-`, and `_`.

### `chasm config` commands

The `chasm config` subcommands read `config.yaml` directly for the active channel and work without a running `chasmd`:

| Command | Effect |
| --- | --- |
| `chasm config path` | Print the resolved path to `config.yaml`. |
| `chasm config check` | Validate `config.yaml` for the current channel and print errors and warnings. If `chasmd` is running, also warns about projects or sessions owned by profiles missing from `config.yaml`. Exits `1` if any diagnostic is an error. |
| `chasm config show` | Print every effective setting for the current channel and where it came from (`# default`, `# ghostty`, `# alacritty`, `# file`, or `# channels.<channel>`). Diagnostics go to stderr; exits `1` on errors. Values in `profiles.<id>.env` are omitted—only variable names are shown. |
| `chasm config edit` | Create the parent directory if needed, open `config.yaml` in `$VISUAL` or `$EDITOR` (falling back to `vi`), and run `chasm config check` when the editor exits. |

## Channel overrides

All channels share one `config.yaml` (see [Daemon and channels](/overview/#daemon-and-channels)). Put channel-specific settings under `channels.<channel>`:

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

Only the active channel's entry is evaluated; other channels' entries are ignored. Nesting `channels` inside a channel entry produces a warning and has no effect.

### Merge precedence

Settings merge in order from lowest to highest priority:

1. Built-in default (or a value inherited from Ghostty or Alacritty: the terminal font, and with `terminal.theme: ghostty` the keys listed in [Following Ghostty](/configuration/#following-ghostty))
2. Top-level `config.yaml`
3. `channels.<channel>`

How each kind of setting merges across layers:

- **Fixed keys**: each dotted key overrides independently.
- **`keys`, `popups`, `popup_sizes`, `scripts`, `agents.presets`**: merged per entry. Overriding one named entry (for example `popups.files` or `agents.presets.reviewer`) replaces that entry as a whole while keeping all other top-level entries. Under `keys.prefix`, a binding in a higher layer drops overlapping single-key or two-key sequence bindings from lower layers.
- **`profiles`**: replaced as a whole section. Defining `profiles` under `channels.<channel>` replaces the entire top-level `profiles` set for that channel.

### Source tags in `chasm config show`

Each row printed by `chasm config show` ends with a comment naming its source:

| Tag | Meaning |
| --- | --- |
| `default` | Built-in default. |
| `ghostty` | Inherited from Ghostty's configuration: `terminal.font_family`, and with `terminal.theme: ghostty` the keys listed in [Following Ghostty](/configuration/#following-ghostty). |
| `alacritty` | `terminal.font_family` inherited from Alacritty's configuration. |
| `file` | Set at the top level of `config.yaml`. |
| `channels.<name>` | Set under `channels.<name>` for the running channel. |

## Projects and editor

See [Projects and sidebar](/workspace/#projects-and-sidebar) and [Opening files in an editor](/workspace/#opening-files-in-an-editor) for workflows and examples.

| Key | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `project_roots` | List of absolute directory paths (`~/` allowed) | None | Directories whose direct child git repositories the project picker lists, and where a project made by name goes. With profiles configured, the active profile's `roots` are listed as well. Missing directories are kept and shown as not found. **Settings → Projects and worktrees** adds and removes them. |
| `editor` | Command string or mapping (see below) | Auto-detected | Command used to open worktrees and files, and where it runs. |

When `editor` is unset, Chasm picks the first of `$VISUAL` and `$EDITOR` that names an editor it knows (GUI or terminal). If neither matches, it falls back on macOS to the first installed app bundle of Zed, Cursor, VS Code, or Sublime Text, and on Linux to the first installed GUI editor on `PATH` (`zed`, `zeditor`, `cursor`, `code`, `codium`, `subl`, `kate`, `kwrite`, `gedit`, `gnome-text-editor`).

Setting `editor` to a string (such as `editor: zed` or `editor: code --new-window`) is shorthand for setting `editor.command`. Use a mapping to configure all fields:

| Sub-key | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `editor.command` | Command string | Auto-detected | Opens worktrees (and files when `editor.file` is omitted). Split into shell-like words without invoking a shell; the path is appended, using the editor's line syntax when known. |
| `editor.file` | Command template string | Derived from `editor.command` | Command used to open a file at a line. Must start with a literal program word (no placeholders) and include `{path}`. |
| `editor.in` | `auto` \| `split-right` \| `split-down` \| `tab` \| `popup` \| `app` | `auto` | Where the editor runs. `auto` opens known terminal editors (`vi`, `vim`, `nvim`, `lvim`, `hx`, `helix`, `kak`, `nano`, `pico`, `micro`, `emacs`, `emacsclient`, `mg`, `ne`, `joe`, `jed`, `amp`) in a new terminal tab and all others as a separate process. |
| `editor.keep` | Boolean | `false` | When running in a terminal pane, keep the pane open after the editor exits (showing exit status, with Enter to start a shell) instead of closing it. |
| `editor.size` | Size spec | `big` | Popup size when `editor.in` is `popup`. Uses the same size syntax as [Popups](/configuration/#popups). |

`editor.file` is split into words without a shell, and each placeholder expands inside its word so paths with spaces or special characters stay a single argument:

- `{path}`: the file's absolute path.
- `{line}`: 1-based line number (`1` when unknown).
- `{column}`: 1-based column number (`1` when unknown).
- `{root}`: the worktree root, or the file's directory outside a worktree.
- `{{` and `}}`: literal `{` and `}`.

## Agents and titles

See [Harnesses and modes](/agents/#harnesses-and-modes), [Presets](/agents/#presets), and [Lifecycle and titles](/agents/#lifecycle-and-titles) for full details.

| Key | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `agents.default_mode.claude` | `default` \| `acceptEdits` \| `plan` \| `auto` \| `bypassPermissions` | Claude Code's own `permissions.defaultMode` | Permission mode for new Claude Code sessions. |
| `agents.default_mode.opencode` | `default` \| `plan` | OpenCode’s own | Select Build or Plan for new OpenCode sessions. |
| `agents.default_mode.agy` | `default` \| `acceptEdits` \| `plan` \| `bypassPermissions` | `bypassPermissions` | Permission mode for new Antigravity (`agy`) sessions. |
| `agents.default_mode.codex` | `default` \| `acceptEdits` \| `auto` \| `bypassPermissions` | `bypassPermissions` | Permission mode for new Codex sessions. |
| `agents.hide_older_models.codex` | Boolean | `false` | Show only the newest version per GPT suffix family in the Codex model picker (keeping the checked model visible; presets, sessions, effort choices, and the CLI still use the full catalog). |
| `agents.idle_stop` | Duration or `off` | `1h` | Stop an idle agent process after this long waiting for a prompt to free memory; the session stays open and resumes on the next prompt. Agents with background tasks, open requests, or queued prompts are left running. |
| `agents.auto_continue` | Boolean | `true` | After a rate limit with a reported reset time ends the latest turn, automatically send a short continuation prompt once the limit resets (unless you messaged, archived, or snoozed the session). |
| `agents.direnv` | Boolean | `true` | Load `direnv export json` (3-second timeout) in the run's directory when `direnv` is on `PATH` for agents, `chasm terminal create --command`, popups, and personal scripts. Respects `direnv allow`; missing, blocked, failing, or slow direnv is skipped. Profile settings, harness variables, `CHASM_*`, and Chasm's `PATH` prefix always override direnv. |
| `agents.default_harness` | `claude` \| `agy` \| `pi` \| `codex` \| `opencode` | `claude` | Fallback harness for `chasm agent new` when `--harness`, `--agent`, and the calling session do not specify one. |
| `agents.order` | List of `claude` \| `agy` \| `pi` \| `codex` \| `opencode`, each at most once | `[claude, pi, agy, codex, opencode]` | Agents the app offers for new sessions, in order: the agent picker, ⇧⇥ in a new session's composer, and **Continue in…**. Agents left out are hidden there. See [Agent order](/agents/#agent-order). |
| `titles.generate` | Boolean | `true` | Generate short session titles using `titles.harness` (in the session's profile, with no tools or session persistence, kept out of history). Runs as soon as the first prompt starts a turn. |
| `titles.harness` | `claude` \| `codex` \| `pi` | The first of `claude`, `codex` and `pi` installed | Agent that generates session titles and branch names for worktrees created from a prompt: `claude -p`, a read-only `codex exec` that reads only your Codex login, or `pi -p` with no tools, extensions or saved session. |
| `titles.model` | Model name (no whitespace, cannot start with `-`) | `haiku` for `claude`; the agent's default for `codex` and `pi` | Model alias or full name passed to the `titles.harness` agent's `--model` for titles and branch names. |

Pi (`pi`) has no permission modes, so there is no `agents.default_mode.pi` key.

### Agent presets

`agents.presets.<name>` defines named agent configurations applied with `chasm agent new --agent <name>`. Preset names use letters, digits, `-`, and `_`. A preset with an error is ignored.

| Field | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `harness` | `claude` \| `agy` \| `pi` \| `codex` \| `opencode` | Resolved by `chasm agent new` | Harness to launch. When omitted, `model` and `effort` are validated against `claude`. |
| `model` | Model string | Harness default | Initial model. For `claude`: `fable`, `opus`, `sonnet`, or `haiku`. For `pi` and `opencode`: `<provider>/<model>`. For `agy` and `codex`: any non-empty model ID (verified against the harness's reported models at runtime). |
| `effort` | Effort string | Harness default | Initial reasoning effort. For `claude`: `low`, `medium`, `high`, `xhigh`, `max`. For `agy`: `low`, `medium`, `high`, `xhigh`. For `pi`: `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`. For `codex` and `opencode`: any non-empty effort supported by the model. |

```yaml
agents:
  presets:
    reviewer:
      harness: codex
      model: gpt-5.5
      effort: high
```

## CI

Only `.chasm.yaml` accepts `ci.notify_success`. It defaults to `false`. A [CI watch](/agents/#watch-ci-checks) always reports failures. Set this boolean to wake the agent on overall green too. `--success` and `--no-success` override it at signup. Editing the file never starts or changes an active watch.

```yaml
ci:
  notify_success: true
```

## Worktree

Set personal worktree defaults here or under a channel. A project's [native settings](/worktrees/#project-setup) replace individual shared fields. Only `.chasm.yaml` accepts `ci.notify_success`. Use `chasm config show --project` for the winning values and sources.

Directory, naming, prefix, hook shell, timeout, cleanup and automatic removal stay personal.

```yaml
worktree:
  directory: ../{project}__worktrees
  naming: full
  prefix: ""
  hook_shell: [bash, -c]
  files:
    copy: [.env.local]
```

| Key | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `worktree.hook_timeout` | Duration | `10m` | Maximum time a single `post_create` or `pre_remove` hook may run before its process group is stopped. |
| `worktree.cleanup.idle_after` | Duration | `14d` | Time without activity before `clean-up-worktrees` and `chasm worktree clean` classify a worktree as idle. |
| `worktree.cleanup.disposable` | List of filenames (no `/`, `.`, or `..`; `[]` allowed) | `[target, node_modules, .venv, dist, build, .next, .DS_Store, __pycache__, .pytest_cache, .mypy_cache, .ruff_cache, .turbo, .cache]` | Git-ignored file and directory names that worktree removal may delete anywhere inside the worktree without asking. |
| `worktree.remove_on_merge` | List of project names (no `/`, `.`, or `..`) | `[]` | Projects whose worktrees `chasmd` removes automatically once their pull request merges and nothing holds them. |

## Terminal

See [Terminals](/workspace/#terminals) and [Popup shell](/popups/#popup-shell) for terminal workflows.

| Key | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `terminal.shell` | Absolute path to an executable (`~/` allowed) | Login shell, else `/bin/zsh` | Shell used for new terminals, popup shells, command popups, and personal scripts. |
| `terminal.scrollback` | Non-negative integer (`0` for none) | `10000` (capped at `1000000` lines and `4000000` cells) | Lines of primary-screen scrollback history kept by new terminals. Very wide terminals keep fewer lines to stay within the cell cap. |
| `terminal.cursor_blink` | Boolean | `false` | Whether a focused terminal's cursor blinks by default. Programs can still request blinking through `DECSCUSR`. |
| `terminal.option_as_meta` | Boolean | `false` on macOS, `true` on Linux | Send Option/Alt chords as Meta (`Esc`-prefixed) to the terminal program instead of composing characters. |
| `terminal.theme` | `app` \| `ghostty` | `app` | Where terminals take their colours from: the app theme (`ui.theme`), or your Ghostty config, which also supplies some terminal settings. See [Following Ghostty](/configuration/#following-ghostty). |
| `terminal.padding_color` | `background` \| `extend` \| `extend-always` | `extend` | How padding around the terminal grid is colored: `background` uses the terminal (or OSC 11) background; `extend` extends edge cell colors (keeping top/bottom rows as terminal background when mixed or containing powerline glyphs); `extend-always` extends unconditionally. |
| `terminal.font_family` | Font family string or non-empty list of them | Ghostty, then Alacritty, else first installed of `[JetBrains Mono, SF Mono, Menlo]` | Monospaced font stack for terminals and chat code blocks, inline code, diffs, and tool output. The first installed family renders primary text and later ones act as fallbacks. On macOS, missing families are skipped with a warning and a non-monospaced primary family warns. |
| `terminal.font_size` | Number, `6`–`72` (points) | `12` | Base terminal font size, independent of `ui.text_size`. Zoom shortcuts in a focused terminal adjust from this size. |
| `terminal.line_height` | Number, `1`–`3` | `1.5` | Terminal line height as a multiple of font size (never smaller than the font's own height). |
| `terminal.remain_on_exit` | Boolean | `false` | Keep a terminal pane open after its process exits on its own (showing exit status, with Enter to start a new shell) instead of closing the pane. |
| `terminal.copy_on_select` | Boolean | `true` | Copy mouse-selected terminal text to the clipboard on button release while keeping the selection. |
| `terminal.popup_size` | Size spec (preset name or dimensions) | `big` | Size of the built-in popup shell (`toggle-popup`). See [Popups](/configuration/#popups) for size syntax. |
| `terminal.popup_scope` | `worktree` \| `global` | `worktree` | Whether `toggle-popup` shows a per-worktree popup shell (started in the worktree) or one global popup shell per profile (started in `$HOME`, shared across worktrees and projects). |

When `terminal.font_family` is unset (or none of the configured families are installed), Chasm looks for an installed monospaced family in Ghostty (`$XDG_CONFIG_HOME/ghostty/{config,config.ghostty}`, plus `~/Library/Application Support/com.mitchellh.ghostty/` on macOS) and then Alacritty (`alacritty.toml` in `$XDG_CONFIG_HOME/alacritty/`, `$XDG_CONFIG_HOME/`, `~/.config/alacritty/`, or `~/.alacritty.toml`) before falling back to its built-in stack.

### Following Ghostty

With `terminal.theme: ghostty`, terminals look the way they do in Ghostty. Chasm reads your Ghostty config when it starts and again whenever the config, a file it includes or its theme file changes, and updates open terminals at once.

```yaml
terminal:
  theme: ghostty
  font_size: 14 # keys you set here win over Ghostty's
```

Chasm finds the config the way Ghostty does:

- **Files**: `config`, then `config.ghostty`, in `$XDG_CONFIG_HOME/ghostty/` (default `~/.config/ghostty/`), then on macOS the same two files in `~/Library/Application Support/com.mitchellh.ghostty/`. A later file wins.
- **Includes**: `config-file` entries load after all of those files, resolved against the file that names them. A `?` prefix marks a file that may be missing.
- **Theme**: `theme = Name` is looked up in `ghostty/themes/` under the config directory, then in Ghostty's bundled themes (`$GHOSTTY_RESOURCES_DIR/themes`, else `Ghostty.app` in `/Applications` or `~/Applications` on macOS, or `ghostty/themes` under `$XDG_DATA_DIRS`, `~/.local/share` and the snap on Linux). A path starting with `/` or `~/` names the file itself. With `theme = light:A,dark:B`, terminals switch with the OS appearance. Colours set in the config override the theme's.

What Chasm takes from Ghostty, unless you set the Chasm key yourself:

| Ghostty | Chasm | Where Ghostty's config doesn't set it |
| --- | --- | --- |
| `background`, `foreground`, `palette` 0–15, `cursor-color`, `cursor-text`, `selection-background`, `bold-color` | Terminal colours | Ghostty's default colours. Without `selection-background`, Chasm blends the foreground into the background, because it keeps the text's own colour under a selection. |
| `font-family` | `terminal.font_family`: every installed family, in order | Chasm's default stack |
| `font-size` | `terminal.font_size` | `13` on macOS, `12` on Linux |
| (cell height) | `terminal.line_height`: `1`, the font's own height, as Ghostty draws it | |
| `cursor-style-blink` | `terminal.cursor_blink`: on unless `false` | On, as in Ghostty |
| `unfocused-split-opacity` | `ui.inactive_pane_opacity`, clamped to `0.15`–`1` | `0.7` |

If Chasm finds no Ghostty config, terminals keep the app theme's colours and the Settings page and config banner show a warning on `terminal.theme`. A theme or included file that can't be found is a warning too; the rest of the config still applies. The Settings page lists the Ghostty files read and the theme.

Not supported: X11 colour names and `cell-foreground`/`cell-background` colour values (the colour underneath applies instead), `selection-foreground`, `cursor-style`, `font-weight`, `adjust-cell-height`, `window-padding-x`/`window-padding-y`, `background-opacity` and blur, keybinds, and shell integration. Only terminals follow Ghostty: to match the rest of the app, pick a similar built-in theme with `ui.theme` (for example `catppuccin-mocha`).

## UI, sidebar and notifications

See [Tabs and splits](/workspace/#tabs-and-splits), [Processes and ports](/workspace/#processes-and-ports), and [Lifecycle and titles](/agents/#lifecycle-and-titles).

| Key | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `ui.theme` | `default` \| `system` \| built-in theme slug | `default` | Color theme for the app UI and, unless `terminal.theme` is `ghostty`, terminals, or `system` to follow the OS light/dark appearance using `ui.light_theme` and `ui.dark_theme`. |
| `ui.light_theme` | Any built-in theme slug (see [Themes](/configuration/#themes)) | `catppuccin-latte` | Theme used when `ui.theme` is `system` and the OS is in light mode. |
| `ui.dark_theme` | Any built-in theme slug (see [Themes](/configuration/#themes)) | `default` | Theme used when `ui.theme` is `system` and the OS is in dark mode. |
| `ui.text_size` | Integer, `11`–`22` (pixels) | `14` | Body text size for the app UI (rows and icons scale with it; terminals use `terminal.font_size`). Zoom shortcuts outside a terminal adjust from this size. |
| `ui.usage_meters` | `columns` \| `stacked` | `columns` | How the status bar draws provider plan usage windows (5-hour before weekly): `columns` draws side-by-side upright bars without a number; `stacked` draws thin stacked bars with the percentage of the window furthest ahead of pace (or the fullest). |
| `ui.spinner` | `spinner` \| `pulse-bars` \| `neural-matrix` \| `quad-stepper` \| `braille-trace` \| `breathing-core` \| `log-tail` | `spinner` | How working agents and spinners animate across the app. |
| `ui.spinner_color` | `green` \| `accent` \| `cyan` \| `amber` \| `purple` \| `coral` \| `neutral` \| `#rrggbb` | `green` | Colour for working agents and their elapsed time. Named colours adapt to the active theme; `#rrggbb` uses an exact hex colour (quote it in YAML, e.g. `"#7aa2f7"`). |
| `ui.inactive_pane_opacity` | Number, `0`–`1` | `0.62` | Opacity of the panes other than the selected one while a tab is split, terminals and chats alike. `1` turns the fading off. |
| `sidebar.outside_processes` | `all` \| `none` | `none` | Show processes Chasm did not start that are working in a worktree as lines in its sidebar card (`all`), or keep them summarized in the hover card and Processes popover (`none`). `tmux`, interactive shells, and workmux helpers are always excluded. |
| `sidebar.sort` | `manual` \| `activity` | `manual` | The sidebar's order: as you arranged projects, worktrees and tabs (`manual`), or the most recently active worktrees and rows first within each project, projects keeping your order (`activity`; see [Sorting by activity](/workspace/#sorting-by-activity)). The sidebar's sort button overrides it until it changes. |
| `notifications.sound.needs_you` | macOS sound name, filename, or `none` | `none` | Sound when an agent waits on your approval or answer. |
| `notifications.sound.finished` | macOS sound name, filename, or `none` | `none` | Sound when an agent finishes a turn. |
| `notifications.sound.shell` | macOS sound name, filename, or `none` | `none` | Sound when a program in a terminal sends a notification (OSC 9 or 777). |

### Themes

Chasm ships with 21 built-in themes (15 dark and 6 light) covering UI surfaces, syntax highlighting, diffs, markdown, and terminal palettes:

| Family | Dark | Light |
| --- | --- | --- |
| Default | `default` (Default Dark) | — |
| Catppuccin | `catppuccin-frappe`, `catppuccin-macchiato`, `catppuccin-mocha` | `catppuccin-latte` |
| Tokyo Night | `tokyo-night`, `tokyo-night-storm` | `tokyo-night-day` |
| Gruvbox | `gruvbox-dark` | `gruvbox-light` |
| Rosé Pine | `rose-pine`, `rose-pine-moon` | `rose-pine-dawn` |
| Solarized | `solarized-dark` | `solarized-light` |
| GitHub | `github-dark` | `github-light` |
| Standalone | `nord`, `dracula`, `one-dark`, `kanagawa` | — |

Pin a single theme in `config.yaml`:

```yaml
ui:
  theme: catppuccin-mocha
```

Or set `ui.theme: system` to switch automatically with macOS or Linux appearance:

```yaml
ui:
  theme: system
  light_theme: catppuccin-latte
  dark_theme: tokyo-night
```

Choose a theme in **Settings → Appearance** or edit `config.yaml`. Changes apply live across open windows and mounted terminals without restarting the app or shells (newly opened or reattached terminals pick up the current theme automatically); terminal color queries use the new theme's defaults for ANSI colors 0–15 (OSC 4) and foreground, background, and cursor colors (OSC 10/11/12).

#### Trying themes

- **`select-theme`** (`<prefix> t`, command palette: **Select theme…**, or **Preview…** beside Theme in Settings): lists the built-in themes, dark ones first, with the theme showing marked and highlighted. The highlighted theme shows across the app and its terminals as you move with `↑`/`↓` or type to filter. `Enter` keeps it and saves it as `ui.theme`. `Esc` or clicking outside the list goes back to the theme you had, including `ui.theme: system`.
- **`next-theme`** and **`previous-theme`** (no default keys): step through the built-in themes in the same order, wrapping at either end, and show a toast such as `Theme: Tokyo Night (5 of 21)`. The theme you stop on is saved as `ui.theme` after a second and a half without another step. Stepping from `ui.theme: system` starts from the theme the OS appearance shows.

With `terminal.theme: ghostty`, terminals keep Ghostty's colors while you try themes.

### Notification sounds

The app plays notification sounds itself, so they don't depend on banners. Sounds play with banners off (**Turn On/Off Notification Banners** in the app menu or command palette), with banners refused in System Settings, and with the app's **Play sound for notifications** switch off. Banners never carry a sound of their own.

A sound plays when:

- An agent needs you or finishes, the session isn't snoozed or archived, and you aren't looking at it: either its pane isn't shown, or the Chasm window isn't the active window. A terminal's notification follows the same rule for its terminal.
- No other notification sound has played in the last second. Agents that need you or finish within a moment of each other play one sound, picking `needs_you` over `finished` when both are set.

Sounds play on macOS only; Linux stays silent. Each `notifications.sound.*` key accepts:

- `none` (silent)
- A built-in macOS sound name: `Basso`, `Blow`, `Bottle`, `Frog`, `Funk`, `Glass`, `Hero`, `Morse`, `Ping`, `Pop`, `Purr`, `Sosumi`, `Submarine`, or `Tink`
- A `.wav`, `.aiff`, or `.caf` filename in `~/Library/Sounds` (plain filename only: no `/`, `\`, `:`, leading `.`, or control characters)

## Popups

See [Custom popups](/popups/#custom-popups) and [Popup sizes](/popups/#popup-sizes) for worked examples and `$CHASM_POPUP_OUTPUT` delivery.

### Popup entries

`popups.<name>` defines named commands that run in an overlay terminal when invoked by a key binding (`popup <name> [args]`). Popup names use letters, digits, `-`, and `_`.

| Field | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `command` | Non-empty command string (required) | — | Passed to your configured shell with `-c`. Any arguments on the key binding are appended after a space. |
| `dir` | `pane` \| `worktree` \| `project` \| path | `pane` | Working directory: the focused pane's directory (`pane`), selected worktree root (`worktree`), repository main checkout (`project`), or a custom path (`~/` expands to `$HOME`; relative paths resolve from the pane's directory). |
| `size` | Size spec (preset name or dimensions) | `medium` | Overlay size, resolved against the window and terminal font cells. |
| `paste` | `paste` \| `typed` | `paste` | How text written to `$CHASM_POPUP_OUTPUT` enters a terminal target: as a paste (bracketed when supported) or as typed input. |
| `title` | String | Popup's name | Label shown on the prefix key help card. |

### Popup sizes

`popup_sizes.<name>` defines custom size presets or overrides the built-in presets used by `popups.<name>.size`, `terminal.popup_size`, and `editor.size`. Preset names use letters, digits, `-`, and `_`.

Built-in presets (percentage of the window):

| Preset | Size |
| --- | --- |
| `small` | `40%` |
| `medium` | `60%` |
| `big` | `80%` |
| `large` | `92%` |

A size spec can be:

- A preset name (allowed in `size` fields, not inside `popup_sizes`)
- One dimension applied to both axes: a percentage (`1%`–`100%`) or cell count (`1`–`1000`), such as `70%`
- A mapping with both `width` and `height`, mixing percentages and cell counts freely, such as `{ width: 120, height: 80% }`

Every preset (built-in or custom) enforces a `60×16` cell minimum, clamped to the window size. An unknown preset name falls back to `medium`.

```yaml
popup_sizes:
  tall: { width: 100, height: 85% }

popups:
  files:
    command: chasm-file-picker
    size: 60%
    dir: pane
```

## Scripts

See [Personal scripts](/popups/#personal-scripts) and [Using Chasm pane](/popups/#using-chasm-pane) for examples.

`scripts.<name>` defines personal commands shown in the command palette and bindable with `script <name>`. Script names use letters, digits, `-`, and `_`. Chasm only reads scripts from `config.yaml` and never auto-discovers them from repositories.

| Field | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `command` | Non-empty command string (required) | — | Executed with `<shell> -c` in the selected worktree root, with no terminal attached and a 30-second timeout. Non-zero exits and timeouts show a notice with stderr output. |
| `title` | String | Script's name | Display label in the command palette. |

Scripts receive the active channel's `chasm` binary first on `PATH` and the `CHASM_*` context variables listed under [Environment variables](/configuration/#environment-variables).

## Keys

See [Keys](/keys/) and [Rebinding keys](/keys/#rebinding-keys) for full default tables, modifier rules, and every bindable command name.

| Key | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `keys.prefix_key` | Keystroke with `ctrl`, `alt`, or `cmd`, or `none` | `ctrl-f` on macOS, `ctrl-shift-space` on Linux | Key that arms the prefix table. `none` disables prefix keys completely. Cannot use OS or pane-reserved keys (`cmd-v`, `cmd-c`, `cmd-x`, `cmd-a`, `cmd-z`, `cmd-q`, `cmd-w`, `cmd-h`, `cmd-m` on macOS; `ctrl-shift-q` and pane keys `ctrl-v`, `ctrl-shift-v`, `ctrl-c`, `ctrl-shift-c`, `ctrl-x`, `ctrl-a`, `ctrl-z`, `ctrl-shift-z`, `ctrl-y` on Linux). |
| `keys.prefix` | Mapping of `<key>` or `<key1> <key2>` → binding | Built-in prefix table + `<prefix_key>: send-prefix` | Keys active after `keys.prefix_key`. Values are `<command>`, `popup <name> [args]`, `script <name>`, or `none`. Binding a single key replaces built-in sequences starting with it, and binding a sequence replaces a built-in single key it starts with. Warns if set while `prefix_key` is `none`. |
| `keys.direct` | Mapping of `<key>` → binding | Platform built-in direct table | Keys active without the prefix. Same value forms as `keys.prefix`. Cannot bind the active `prefix_key` (dropped with an error) or `ctrl-shift-q` on Linux. Warns if a binding hides a terminal or composer key. |
| `keys.composer` | Mapping of `<key>` → composer command or `none` | Platform built-in composer table | Keys active in the chat composer text field. Commands: `send`, `steer`, `stash-draft`, `stop`, `cycle-agent`, `increase-effort`, `decrease-effort`, or `none` (returns the key to the text field). Cannot bind unmodified typing keys, pane clipboard/undo keys, or `ctrl-shift-q` on Linux. |

Modifiers accept `ctrl`/`control`, `alt`/`option`, `shift`, `cmd`/`super`/`win`, and `fn`. On Linux, write shifted symbols as the typed character without `shift` (for example `ctrl-+` instead of `ctrl-shift-=`).

## Profiles

See [How profiles isolate accounts](/profiles/#how-profiles-isolate-accounts) and [Configuring profiles](/profiles/#configuring-profiles) for setup guides and CLI commands.

Without a `profiles` section, Chasm runs a single implicit profile (`default`) whose children inherit `chasmd`'s allowlisted base environment plus its harness login and API variables (see [Inherited by children](/configuration/#inherited-by-children)). When `profiles` is present, each child receives its profile's harness directories and `env`, and `chasmd` strips its own login and API credentials.

- Each profile is validated all-or-nothing: a profile with any error (including an unknown key) is omitted rather than half-applied. If every profile has an error, no profiles are active—chasm does not fall back to the implicit profile.
- Duplicate profile IDs keep the first definition and report an error.
- Explicitly configured harness directories that do not exist, or harness directories shared by two profiles (other than `gh_config_dir`), emit warnings.
- Under `channels.<channel>`, `profiles` replaces the entire top-level `profiles` section.

### Profile fields

Each `profiles.<id>` key uses letters, digits, `-`, and `_`, and is recorded on projects and sessions.

| Field | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `label` | Non-empty string | `<id>` with first letter capitalized | Display name in the UI. |
| `color` | `#rrggbb` hex color | Assigned by position (`#7aa2f7`, `#5cc8dc`, `#e0af68`, `#bb9af7`, `#9ece6a`, `#f7768e`) | Accent color for the profile. |
| `roots` | List of absolute directory paths (`~/` allowed) | `[]` | Directories whose projects belong to this profile; the longest matching root wins. |
| `claude_dir` | Absolute directory path (`~/` allowed) | `~/.claude` | Sets `CLAUDE_CONFIG_DIR` for children (left unset when it resolves to `$HOME/.claude` so Claude's default keychain login applies). |
| `pi_dir` | Absolute directory path (`~/` allowed) | `~/.pi/agent` | Sets `PI_CODING_AGENT_DIR` for children. |
| `codex_dir` | Absolute directory path (`~/` allowed) | `~/.codex` | Sets `CODEX_HOME` for children. |
| `gh_config_dir` | Absolute directory path (`~/` allowed) | Unset (`gh`'s own config) | Sets `GH_CONFIG_DIR` for children. |
| `env` | Mapping of `VAR: value` strings (`~`/`null` becomes `""`; no NUL bytes) | `{}` | Extra environment variables (such as API keys) set on every child of the profile, overriding other sources. Cannot set `CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR`, `CODEX_HOME`, `GH_CONFIG_DIR`, or any `CHASM_*` variable. |
| `codex` | Boolean | `true` | Whether Codex can run in this profile. |
| `opencode` | Boolean | `true` | Whether OpenCode can run in this profile. |
| `agy` | Boolean | `true` | Whether Antigravity (`agy`) can run in this profile. |
| `default` | Boolean | `false` (first profile becomes default if none sets `true`, with a warning when multiple exist) | Marks the default profile shown on startup and offered first for directories outside every profile's `roots`. At most one profile may set `default: true`. |

## History, power and retention

See [History and search](/agents/#history-and-search) and [Lifecycle and titles](/agents/#lifecycle-and-titles).

| Key | Type / values | Default | Effect |
| --- | --- | --- | --- |
| `history.hidden_sources` | List of source mappings (`[]` hides nothing) | `consult-llm`'s `history.jsonl` and `active/` under `$XDG_STATE_HOME/consult-llm/sessions` | External tool logs and run directories whose harness sessions are hidden from History, search, and recent-session lists (still visible via the "Tool sessions" filter or `--hidden`). Sessions started by Chasm are never hidden. |
| `power.keep_awake` | `while_working` \| `off` | `while_working` | While `while_working`, `chasmd` prevents idle system sleep whenever any agent turn is running and not waiting on a request (`caffeinate -i` on macOS, `systemd-inhibit --what=idle` on Linux). Display sleep and lid close still sleep the machine. |
| `retention.keep` | Duration | `7d` | How long `chasmd` keeps old receipts, delivered prompts, and other records no session reads any more before deleting them. Sessions and transcripts are kept. |
| `retention.prune_every` | Duration | `10m` | Interval between `chasmd` retention pruning passes. |
| `updates.check` | Boolean | `true` | Whether an installed release checks for new releases in the background and downloads them. **Check for Updates…** and `chasm update` work either way. Builds from source never check on their own. |

### Hidden source fields

Each entry in `history.hidden_sources` describes either a JSON Lines log file or a directory of `*.json` files, where each JSON object identifies one session:

| Field | Type / values | Required | Effect |
| --- | --- | --- | --- |
| `path` | Absolute file path (`~/` allowed) | Either `path` or `dir` | JSON Lines file, one object per line. |
| `dir` | Absolute directory path (`~/` allowed) | Either `path` or `dir` | Directory of `*.json` files, one object per file. |
| `id_field` | Non-empty string | Yes | Top-level JSON string field holding the harness's session ID. |
| `harness` | `claude` \| `codex` \| `agy` \| `opencode` \| `pi` | Either `harness` or `harness_field` | Fixed harness for every entry in this source. Cannot be combined with `harness_field` or `harness_values`. |
| `harness_field` | Non-empty string | Either `harness` or `harness_field` | Top-level JSON string field naming the harness. Without `harness_values`, values must be `claude`, `codex`, `agy`, `opencode`, or `pi`. |
| `harness_values` | Non-empty mapping of string → `claude` \| `codex` \| `agy` \| `opencode` \| `pi` | No (only with `harness_field`) | Maps custom values in `harness_field` to Chasm harness names. |

```yaml
history:
  hidden_sources:
    - path: ~/.local/state/my-tool/runs.jsonl
      id_field: session_id
      harness: claude
    - path: ~/.local/state/other-tool/calls.jsonl
      id_field: thread_id
      harness_field: backend
      harness_values: { codex_cli: codex, claude_cli: claude }
```

## Environment variables

### Read by Chasm

| Variable | Effect |
| --- | --- |
| `CHASM_CHANNEL` | Overrides the channel name (1–48 chars of `a-z`, `0-9`, `_`, `-`, starting with a letter or digit), ahead of the bundle/install channel and build default (`stable` for release builds, `dev-<checkout>` for debug builds). |
| `CHASM_CONFIG` | Overrides the path to `config.yaml` when non-empty. |
| `CHASM_SHELL_ENV` | `1` makes `chasmd` take `PATH` from your login shell at startup and `0` stops it. Unset, an installed Chasm does and a development build doesn't (see [Agent CLIs](/overview/#agent-clis)). |
| `XDG_CONFIG_HOME` | When an absolute path, sets the config directory for `config.yaml` (`$XDG_CONFIG_HOME/chasm/config.yaml`), Workmux conversion source (`$XDG_CONFIG_HOME/workmux/config.yaml`), Ghostty and Alacritty config lookup, and `gh` config lookup. Defaults to `~/.config`. |
| `GHOSTTY_RESOURCES_DIR` | Where `terminal.theme: ghostty` looks for Ghostty's bundled themes (`$GHOSTTY_RESOURCES_DIR/themes`), instead of the app bundle on macOS or `$XDG_DATA_DIRS` on Linux. |
| `XDG_DATA_HOME` | On Linux, when an absolute path, sets the channel data directory root (`$XDG_DATA_HOME/chasm/<channel>`, default `~/.local/share/chasm/<channel>`). On macOS, data lives in `~/Library/Application Support/chasm/<channel>`. |
| `XDG_RUNTIME_DIR` | On Linux, when an absolute private (`0700`) directory with room for socket paths, sets the runtime directory root (`$XDG_RUNTIME_DIR/chasm/<channel>`, falling back to `/tmp/chasm-<uid>/<channel>`). |
| `XDG_STATE_HOME` | When an absolute path, sets the state root used by the default `consult-llm` entries in `history.hidden_sources` (`$XDG_STATE_HOME/consult-llm/sessions`, default `~/.local/state`). |
| `VISUAL`, `EDITOR` | Used in order by `chasm config edit` (falling back to `vi`), and as the editor fallback when `editor` is unset in `config.yaml` and the command names a known editor. |
| `CHASM_NO_UPDATE_CHECK` | When set, the app doesn't check for updates in the background, as with `updates.check: false`. |
| `CHASM_FILE_PICKER_FD_FLAGS` | Replaces `fd`'s default flags in `chasm-file-picker` (see [File picker](/popups/#file-picker)). |

### Inherited by children

`chasmd` builds each child's environment (agents, terminals, custom popups, personal scripts, and worktree hooks) from an allowlist rather than passing its entire environment, so ambient variables from the terminal or session that started `chasmd` stay out:

| Group | Variables |
| --- | --- |
| Shell and locale | `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH`, `TMPDIR`, `LANG`, `LC_*`, `TZ` |
| SSH, proxies, and TLS | `SSH_AUTH_SOCK`, `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, `http_proxy`, `https_proxy`, `no_proxy`, `SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS` |
| Linux display and session | `XDG_DATA_HOME`, `XDG_RUNTIME_DIR`, `WAYLAND_DISPLAY`, `DISPLAY`, `XAUTHORITY`, `XDG_SESSION_TYPE`, `XDG_CURRENT_DESKTOP`, `DBUS_SESSION_BUS_ADDRESS` (`WAYLAND_SOCKET` is excluded because it refers to a pre-opened file descriptor) |

With the implicit profile, children also inherit harness login and API variables from `chasmd`. With `profiles` configured, profile harness directories and `profiles.<id>.env` replace those credentials instead. When `agents.direnv` is enabled, `direnv` exports are layered on top.

`chasmd` snapshots these inherited variables when it starts and passes them to children for the rest of its lifetime. If you restart a Linux Wayland compositor or X11 display server (or replace `SSH_AUTH_SOCK`), run `chasm ctl restart` so `chasmd` picks up the updated display and session variables.

### Set on agents, terminals and scripts

`chasmd` prepends the matching `chasm` binary's directory to `PATH` and sets these variables on child processes:

| Variable | Set on | Value |
| --- | --- | --- |
| `CHASM_CHANNEL` | Agents, terminals, popups, scripts | Active channel name, so nested `chasm` commands reach the same daemon. |
| `CHASM_PROFILE` | Agents, terminals, popups, hooks, scripts | Active profile ID when `profiles` are configured (unset for the implicit profile). |
| `CHASM_SESSION` | Agents | Current agent session ID. |
| `CHASM_WORKTREE` | Agents (in a registered worktree), scripts | Absolute path to the worktree root. |
| `CHASM_WINDOW` | Personal scripts | Active window ID. |
| `CHASM_PANE` | Personal scripts | Active pane ID. |
| `CHASM_PANE_DIR` | Personal scripts, custom popups | Working directory of the focused pane (falling back to the worktree root). |
| `CHASM_CHAT` | Personal scripts (from a chat pane) | Focused agent session ID. |
| `CHASM_TERMINAL` | Personal scripts (from a terminal pane) | Focused terminal ID. |

Configured profiles also set `CLAUDE_CONFIG_DIR` (when not `$HOME/.claude`), `PI_CODING_AGENT_DIR`, `CODEX_HOME`, `GH_CONFIG_DIR` (if configured), and any variables in `profiles.<id>.env`. `chasmd` sets `WORKMUX_DISABLE_SET_WINDOW_STATUS=1` on child processes.

### Set on custom popups

In addition to `CHASM_CHANNEL`, `CHASM_PROFILE`, and `CHASM_PANE_DIR`:

| Variable | Value |
| --- | --- |
| `CHASM_POPUP_OUTPUT` | Path to a private temporary file (`0600`). When the popup exits `0`, text written to this file is sent to the target (or copied to the clipboard). |
| `CHASM_POPUP_TARGET` | Destination for output: `composer`, `terminal`, or `none`. |
| `CHASM_POPUP_FG` | Foreground process name of the focused terminal, when `CHASM_POPUP_TARGET` is `terminal` and known. |
| `CHASM_POPUP_HARNESS` | Harness name (`claude`, `codex`, `agy`, or `pi`) of the focused chat, when `CHASM_POPUP_TARGET` is `composer`. |

### Set on worktree hooks

See [Hooks](/worktrees/#hooks) for hook execution order and behavior.

| Variable | Hooks | Value |
| --- | --- | --- |
| `CHASM_HANDLE` | `post_create`, `pre_merge`, `pre_remove` | Worktree directory name. |
| `CHASM_WORKTREE` | `post_create`, `pre_merge`, `pre_remove` | Absolute path to the worktree. |
| `CHASM_PROJECT_ROOT` | `post_create`, `pre_merge`, `pre_remove` | Absolute path to the repository's main checkout. |
| `CHASM_CONFIG_DIR` | `post_create`, `pre_merge` | Directory holding `.chasm.yaml` inside the worktree. |
| `CHASM_BRANCH` | `pre_merge` | Worktree branch being merged. |
| `CHASM_TARGET_BRANCH` | `pre_merge` | Target branch being merged into. |
