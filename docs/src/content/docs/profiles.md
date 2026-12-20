---
title: Profiles
description: Separate work and personal accounts with isolated logins, credentials, and project roots.
---

Profiles keep separate work and personal accounts in one Chasm window, each with its own harness logins, credentials, project roots, and sidebar.

## Use work and personal accounts

Without profiles, every agent shares `~/.claude`, so switching accounts means logging out and back in. With one profile per account, both stay signed in:

1. Sign in to the second account in its own config directory:

   ```sh
   CLAUDE_CONFIG_DIR=~/.claude-work claude
   ```

   Run `/login` for your work account, and keep your personal account in `~/.claude`. Do the same for Codex (`CODEX_HOME=~/.codex-work codex login`) or `gh` (`GH_CONFIG_DIR=~/.config/gh-work gh auth login`) if needed.

2. Add the profiles to `config.yaml`:

   ```yaml
   profiles:
     personal:
       roots: [~/code]
       default: true
     work:
       roots: [~/work]
       claude_dir: ~/.claude-work
   ```

   Because `personal` omits `claude_dir`, it uses `~/.claude`.

3. Switch profiles with the sidebar profile button or `⇧⌘U` on macOS (prefix `⌃P` on macOS and Linux). Press `⇧⌘J` on macOS (`last-profile`) to toggle back to the previous profile.

The sidebar shows one profile at a time, while agents in other profiles keep running in the background.

## How profiles isolate accounts

Without `profiles:` in `config.yaml`, Chasm uses one implicit `default` profile whose agents and shells inherit `chasmd`'s base environment along with your ambient harness logins and API keys.

Once `profiles:` is configured, `chasmd` strips ambient harness logins and API credentials from every agent, shell, hook, script, popup, and `gh` command. Each child process receives only its profile's harness directories (`CLAUDE_CONFIG_DIR` when different from `~/.claude`, `PI_CODING_AGENT_DIR`, `CODEX_HOME`, and `GH_CONFIG_DIR`), `CHASM_PROFILE=<id>`, and variables listed in that profile's `env`.

Account boundaries enforced automatically:

- When `agents.direnv` is enabled (see [Agents](/agents/)), `.envrc` files cannot override a profile's harness directories, `env` entries, or stripped credentials.
- Variables from a profile's `env` and credential-like variables are never written to a run's `intent.json`.
- Chasm never creates missing `claude_dir`, `pi_dir`, or `codex_dir` folders. If a configured directory does not exist, starting that harness fails instead of silently falling back to a fresh login.
- Each profile keeps its own sidebar projects, **Home** directory, and global popup shell (when `terminal.popup_scope: global`; see [Popups and scripts](/popups/)).
- Session ownership is permanent: a session always runs and resumes inside the profile it started in, even if you move its project later.

## Configuring profiles

Define profiles under `profiles.<id>` in `config.yaml` (each `<id>` uses ASCII letters, digits, `-`, and `_`):

```yaml
profiles:
  work:
    label: Work
    color: "#7aa2f7"
    default: true
    roots: [~/work]
    claude_dir: ~/.claude-work
    codex_dir: ~/.codex-work
    gh_config_dir: ~/.config/gh-work
    agy: false
    env:
      GH_HOST: github.corp.example
      ANTHROPIC_API_KEY: sk-ant-work-example

  personal:
    label: Personal
    color: "#9ece6a"
    roots: [~/code, ~/work/oss]
```

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `label` | string | `<id>` capitalized | Display name in the sidebar and switcher. |
| `color` | `#rrggbb` | Palette by order | Accent color for the profile. |
| `roots` | list of paths | `[]` | Folders whose projects belong to this profile (`~/` supported). Direct child repos also appear in the project picker alongside `project_roots`. |
| `claude_dir` | path | `~/.claude` | Claude Code directory (`CLAUDE_CONFIG_DIR` when non-default). |
| `pi_dir` | path | `~/.pi/agent` | Pi directory (`PI_CODING_AGENT_DIR`). |
| `codex_dir` | path | `~/.codex` | Codex directory (`CODEX_HOME`). |
| `gh_config_dir` | path | unset | Optional `GH_CONFIG_DIR`. Omit to share `gh`'s default config across profiles (`gh` picks logins by host). |
| `env` | mapping | `{}` | Extra environment variables passed to every child of this profile. |
| `codex` | boolean | `true` | Set `false` if this profile has no Codex account. |
| `opencode` | boolean | `true` | Set `false` to disable OpenCode in this profile. |
| `agy` | boolean | `true` | Set `false` to disable Antigravity (`agy` shares one login across profiles). |
| `default` | boolean | `false` | Initial profile and first suggestion for unplaced folders (at most one profile). |

### Root matching and validation

Chasm assigns a folder to the profile with the longest matching root (above, `~/work/oss/tool` matches `personal`, not `work`). If a path matches no root or ties at the same depth, Chasm uses any prior placement or prompts you to pick a profile.

Validation rules prevent accidental credential leaks:

- Do not set `CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR`, `CODEX_HOME`, `GH_CONFIG_DIR`, or any `CHASM_*` variable inside `env`; use the dedicated keys instead.
- Unknown keys or invalid values skip the whole profile instead of loading a partial config. If `profiles:` is present and every profile has an error, Chasm refuses to fall back to the implicit `default` profile.
- Chasm warns if two profiles share `claude_dir`, `pi_dir`, or `codex_dir`, or if a configured directory does not exist yet.
- Under `channels.<channel>`, setting `profiles` replaces the top-level `profiles` map instead of merging entries (see [Configuration](/configuration/)).

## Switching and managing profiles

In the app:

- Click the sidebar profile button or press `switch-profile` (`⇧⌘U` on macOS, prefix `⌃P` on macOS and Linux) to open the switcher.
- Press `last-profile` (`⇧⌘J` on macOS; bind it in [Keys](/keys/) or use the command palette on Linux) to toggle back to the previous profile.
- Back and Forward (`⌘[` / `⌘]` on macOS, `Ctrl+PageUp` / `Ctrl+PageDown` on Linux) switch profiles automatically. Pressing `choose-window` (`⌘P` / `Ctrl+Shift+O`) a second time searches across all profiles. `next-attention` stays within the active profile.

From the CLI:

```sh
chasm ctl profile list
chasm ctl profile place ~/scratch/demo personal
chasm ctl profile move ~/work/legacy-app personal
```

- `list` shows configured profiles, placed projects, and any rows still owned by removed profiles.
- `place` assigns a profile to an unplaced directory or project.
- `move` moves a project to another profile (also in the project's sidebar menu). New sessions, shells, hooks, and `gh` runs use the new profile; existing sessions keep their original profile. Moving is refused while an agent turn, shell, or worktree operation is active in that project.

After renaming or removing profiles, run `chasm config check` to validate `config.yaml` and flag any stored sessions or projects still tied to removed profile IDs.
