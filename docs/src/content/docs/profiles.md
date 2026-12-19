---
title: Profiles
description: Separate accounts with per-profile harness directories, credentials and project roots.
---

Profiles let you keep separate work and personal accounts (or client environments) inside one Chasm instance, with isolated harness directories, credentials, project roots and workspaces.

## Use work and personal accounts

Without profiles, every agent uses whichever account is signed in to `~/.claude`, so switching accounts means logging out and back in, and agents fail with `Not logged in · Please run /login` while you are signed in to the other account. With a profile per account, each one keeps its own login.

1. Give the second account its own Claude Code directory and sign in there once:

   ```sh
   CLAUDE_CONFIG_DIR=~/.claude-work claude
   ```

   Run `/login` in that session and choose the work account. Keep your personal account in `~/.claude`.

   Codex and `gh` work the same way if you use them with both accounts: `CODEX_HOME=~/.codex-work codex login` and `GH_CONFIG_DIR=~/.config/gh-work gh auth login`, then set `codex_dir` and `gh_config_dir` in the profile.

2. Add the profiles to `config.yaml`, with each account's project directories as its `roots`:

   ```yaml
   profiles:
     personal:
       roots: [~/code]
       default: true
     work:
       roots: [~/work]
       claude_dir: ~/.claude-work
   ```

   `personal` has no `claude_dir`, so it uses `~/.claude`.

3. Switch between them with the profile button in the sidebar or **Shift+Cmd+U** (prefix **Ctrl+P** on Linux). **Shift+Cmd+J** toggles back to the previous profile. See [Switching in the app](#switching-in-the-app).

The sidebar shows one profile at a time: work projects and sessions are hidden while the personal profile is active, and the other way round. Agents keep running in the background whichever profile you are viewing.

## How profiles isolate accounts

### Implicit single profile vs configured profiles

- **Without `profiles:` in `config.yaml`**: Chasm uses a single implicit profile (`default`). Child processes inherit `chasmd`'s allowlisted base environment plus your harness login and API variables, just as a single-account setup expects.
- **With `profiles:` in `config.yaml`**: `chasmd` strips its own ambient harness login and API credentials from every child process—agents, shells, worktree hooks, personal scripts, popups and `gh` calls—so credentials never leak from one account into another. Instead, each child receives only:
  - Its profile's harness directories (`CLAUDE_CONFIG_DIR` when different from `~/.claude`, `PI_CODING_AGENT_DIR`, `CODEX_HOME`, and `GH_CONFIG_DIR` when configured). When `claude_dir` is `~/.claude`, `chasmd` leaves `CLAUDE_CONFIG_DIR` unset so Claude Code uses your standard terminal keychain login.
  - `CHASM_PROFILE=<id>`, which your shell rc files can inspect.
  - The variables explicitly listed in that profile's `env`.

Profile isolation also protects against project-level overrides and disk leaks:

- When `agents.direnv` is enabled (see [Lifecycle and titles](/agents/#lifecycle-and-titles)), `.envrc` files cannot override a profile's harness directories, `env` entries or excluded credential variables.
- Variables set in a profile's `env` (and credential-like variable names) are never written to a run's durable `intent.json`.
- Chasm never creates missing harness directories for a configured profile (so a typo never looks like a lost login). If a profile's `claude_dir`, `pi_dir` or `codex_dir` does not exist, starting that harness fails until you create it and sign in there once.

### Per-profile workspace and ownership

- Each profile shows its own projects, sessions and **Home** directory in the sidebar.
- When `terminal.popup_scope` is `global` (see [Popup shell](/popups/#popup-shell)), each profile keeps its own global popup shell with that profile's accounts.
- Session ownership is permanent: a session always runs in the profile it started in (even if you later move its project to another profile), and its transcripts, resumes and forks are resolved only inside that profile's harness directories.

## Configuring profiles

Define profiles under `profiles.<id>` in `config.yaml`. Each `<id>` uses ASCII letters, digits, `-` and `_` and is what Chasm records on projects and sessions:

```yaml
profiles:
  work:
    label: Work
    color: "#7aa2f7"
    default: true
    roots:
      - ~/work
    claude_dir: ~/.claude-work
    pi_dir: ~/.pi-work/agent
    codex_dir: ~/.codex-work
    gh_config_dir: ~/.config/gh-work
    agy: false
    env:
      GH_HOST: github.corp.example
      ANTHROPIC_API_KEY: sk-ant-work-example

  personal:
    label: Personal
    color: "#9ece6a"
    roots:
      - ~/code
      - ~/work/oss
    claude_dir: ~/.claude
    pi_dir: ~/.pi/agent
    codex_dir: ~/.codex
    codex: true
```

### Profile keys

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `label` | string | `<id>` capitalized | Display name shown in the sidebar and switcher. |
| `color` | `#rrggbb` | Built-in palette by order | Accent color for the profile. |
| `roots` | list of paths | `[]` | Directories whose projects belong to this profile (`~/` supported). The project picker lists the git repositories directly inside the active profile's roots, alongside `project_roots`. |
| `claude_dir` | path | `~/.claude` | Directory used for Claude Code (`CLAUDE_CONFIG_DIR` when non-default). |
| `pi_dir` | path | `~/.pi/agent` | Directory used for Pi (`PI_CODING_AGENT_DIR`). |
| `codex_dir` | path | `~/.codex` | Directory used for Codex (`CODEX_HOME`). |
| `gh_config_dir` | path | unset | Optional `GH_CONFIG_DIR` for `gh`. Omit to share `gh`'s default config across profiles (`gh` chooses logins by host; `chasmd` also learns GitHub Enterprise hosts from `gh_config_dir` and `env.GH_HOST`). |
| `env` | mapping | `{}` | Extra environment variables set on every child of this profile. |
| `codex` | boolean | `true` | Set `false` for a profile with no Codex account. |
| `opencode` | boolean | `true` | Set `false` to disable OpenCode in this profile. |
| `agy` | boolean | `true` | Set `false` to disable Antigravity in this profile (`agy` shares one login across profiles). |
| `default` | boolean | `false` | Marks the initial profile and the first suggestion for unplaced directories. |

### Root matching

When Chasm determines which profile owns a directory or git repository, it matches against every profile's `roots` by path components and picks the **longest matching root**. In the example above, `~/work/oss/tool` matches `personal` (`~/work/oss`) rather than `work` (`~/work`).

If a directory matches no profile's `roots`, or ties between two profiles at the same depth, Chasm checks whether you previously placed it (or an ancestor directory) with `chasm ctl profile place` or the switcher; otherwise it asks you to choose a profile before starting anything there.

### Validation, forbidden `env` names and error handling

- **Forbidden `env` variables**: You cannot set `CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR`, `CODEX_HOME` or `GH_CONFIG_DIR` inside `env` (use `claude_dir`, `pi_dir`, `codex_dir` and `gh_config_dir` instead), nor any `CHASM_*` variable.
- **Strict per-profile errors**: Unknown keys inside a profile are errors, not warnings (a typo like `claude-dir` would otherwise silently fall back to `~/.claude`). Any error inside a profile causes that entire profile to be skipped until fixed; Chasm never loads a half-configured profile.
- **No fallback to the implicit profile**: If `profiles:` is present in `config.yaml` and *every* profile has an error, Chasm leaves the profile list empty rather than falling back to the implicit profile, so nothing starts with `chasmd`'s own credentials.
- **Default profile**: At most one profile may set `default: true`. If none does and you have multiple profiles, Chasm warns and uses the first valid profile.
- **Warnings**: Chasm warns if two profiles share the same `claude_dir`, `pi_dir` or `codex_dir` (sessions in a shared directory are attributed to the first profile; sharing `gh_config_dir` does not warn), or if an explicitly configured harness directory does not exist yet.
- **Channel overrides**: Setting `profiles` under `channels.<channel>` replaces the entire top-level `profiles` section rather than merging individual entries. See [Channel overrides](/configuration/#channel-overrides) and [Profiles](/configuration/#profiles).

## Switching and managing profiles

### Switching in the app

- Open the profile switcher with `switch-profile` (**Shift+Cmd+U** on macOS; prefix **Ctrl+P** on both macOS and Linux) or click the profile button in the sidebar. The switcher is available whenever two or more profiles are configured.
- Press **Shift+Cmd+J** on macOS (`last-profile`) to return to the previous profile without opening the switcher. If you haven’t switched yet in this window or the previous profile is gone, Chasm picks the next profile in the list, wrapping at the end. With two profiles, each press toggles between them. On Linux, bind `last-profile` in [Keys](/keys/) or run it from the command palette.
- **Back and Forward** (`navigate-back` and `navigate-forward`; see [Tabs and splits](/workspace/#tabs-and-splits) and [Keys](/keys/)) automatically switch profiles when retracing visits across profiles. Switching profiles with the switcher or `last-profile` counts as a visit, so Back returns to where you were in the previous profile.
- **`choose-window`** (**Cmd+P** on macOS, **Ctrl+Shift+O** on Linux) lists the active profile's worktrees and tabs. Press the key again while it is open to list every profile's; choosing another profile's worktree or tab switches to that profile and shows it.
- **Next attention** (`next-attention`: **Shift+Cmd+A** on macOS, **Ctrl+Shift+A** on Linux, or prefix **Space**) stays within the active profile, even when it wraps around.
- When you start an agent or shell in a directory outside every profile's `roots`, the app opens the profile switcher so you can assign a profile to that path and retry automatically.

### Managing profiles from the CLI

Use `chasm ctl profile` to inspect and update profile assignments:

```sh
chasm ctl profile list
chasm ctl profile place ~/scratch/demo personal
chasm ctl profile move ~/work/legacy-app personal
```

- `chasm ctl profile list`: lists configured profiles, every registered project and placed directory with its profile, and any database rows still owned by profiles no longer in `config.yaml`.
- `chasm ctl profile place <path> <profile>`: assigns `<profile>` to a directory outside every profile's `roots`, or to a registered project that does not have a profile yet.
- `chasm ctl profile move <path> <profile>`: moves the project containing `<path>` to `<profile>` (also available from the project's sidebar context menu). New sessions, shells, hooks and `gh` runs in that project use the new profile; existing sessions keep the profile they started in. Moving is refused while any agent turn or task is running in that project, or while a shell or worktree operation is open.

### Checking for orphaned rows

Run `chasm config check` after editing, renaming or removing profiles (or when migrating from the implicit `default` profile to named profiles). In addition to validating `config.yaml`, it queries `chasmd` (when running) and warns if any stored sessions, projects or placed directories still belong to a profile ID that is no longer configured. See [Config file and commands](/configuration/#config-file-and-commands).
