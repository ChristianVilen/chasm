---
title: Worktrees
description: Create worktrees, configure .workmux.yaml hooks and files, merge, clean up and restore.
---

Chasm isolates parallel tasks in linked git worktrees. Each worktree gets its own branch, checkout directory, agents, terminals and diffs, while sharing the repository's git history.

## Creating worktrees

### From the app

Run `new-worktree` (`Cmd+N` on macOS, or prefix `a n` on macOS and Linux; see [Keys](/keys/#prefix-keys)) to open a blank session with **branch** and **base** fields in the composer header. Pressing `new-worktree` again in a blank session toggles those fields off.

- Press `Alt+L` (or click the project/location pill) to choose where the agent runs: the main checkout, an existing worktree, a new worktree, or an open GitHub pull request.
- Press `Alt+B` (or click the chevron beside the base field) to pick the branch or revision a new branch starts from.
- Type your prompt and send it. Chasm creates the worktree, allocates the session as soon as the checkout exists, copies/links files and runs `post_create` hooks, then starts the agent's first turn with your prompt.

### From the CLI

Use `chasm agent new` to create a worktree and start an agent in it:

```sh
chasm agent new --branch fix-auth "Fix the token refresh race"
chasm agent new --branch fix-auth --base origin/main "Fix the token refresh race"
chasm agent new --pr 142 "Review and address the test failures"
```

- `--branch <name>` creates a worktree for a new or existing local branch, applying `.workmux.yaml` files and `post_create` hooks.
- `--base <rev>` chooses the commit or branch to start a new branch from (requires `--branch`, and fails if that local branch already exists). When omitted, Chasm uses `base_branch` from workmux config (`auto` means the main branch), else the branch checked out in the starting directory.
- `--pr <ref>` checks out a GitHub pull request by number, `#number`, or URL.
- `--project <name>` selects the project by name when creating with `--branch` or `--pr`.

For harness, preset, model and effort flags, see [Agents](/agents/#presets).

### New vs existing branches

- **Existing local branch**: Chasm checks it out into a new worktree. It refuses if another worktree already has that branch checked out or if you passed `--base`.
- **New branch**: Chasm creates it with `--no-track` from the base commit and records the base in git config (`branch.<branch>.workmux-base`) so [the changes panel](/workspace/#changes-panel), rebases and merges know what it branched from.
- **Directory collisions**: if the target worktree directory is already a worktree or is non-empty, Chasm refuses rather than deleting leftover files.

### Auto-naming unnamed worktrees

In the app, you can leave the branch field empty and send your prompt right away. chasmd asks the `titles.harness` agent (by default `claude` with `haiku`, or `codex` or `pi` when Claude Code isn't installed, with no tools, hooks or saved session) for a short 2–5 word hyphenated branch name based on your prompt, falling back to the prompt's first words if the model cannot answer.

- If a name arrives within 3 seconds, Chasm uses it (appending `-2`, `-3`… if taken) for both the branch and the worktree directory.
- Otherwise, Chasm creates the worktree with a temporary `wt-xxxx` name (four lowercase letters or digits) as its directory name, then renames the branch in the final creation step once the name arrives—before the agent starts or pushes. If the branch was switched away or already pushed, Chasm keeps the temporary name.

### GitHub pull request worktrees

Pick a pull request from the location menu (`Alt+L`), type `#123` or a PR URL into the branch field, or run `chasm agent new --pr <ref>`.

- If a worktree already has the PR's head branch checked out (tracking it, or matching its name with no upstream for same-repo PRs), Chasm opens or starts the agent in that worktree instead of creating another.
- Only open pull requests can be checked out into a new worktree.
- Chasm fetches the PR's head and base branches (`--no-tags`). For a fork without a local remote, it adds a `fork-<owner>` remote (or `fork-<owner>-<repo>` if taken), matching the base remote's HTTPS or SSH URL style.
- The local branch is configured to track and push to the PR's head branch (`branch.<name>.pushRemote` included) and its recorded base is set to `<base_remote>/<base_ref>`. If a matching local branch already exists, Chasm fast-forwards it when behind and refuses if it has diverged.
- When a fork's branch has the same name as the base repository's default branch or collides with an unrelated local branch, Chasm names the local branch `<owner>-<branch>` (with `-2`… if needed).

## Project setup with workmux

Chasm reads workmux configuration so projects can share one setup file across tools. Per-project settings live in `.workmux.yaml`, merged over your global workmux config. Chasm's own worktree settings (`hook_timeout`, cleanup and `remove_on_merge`) stay in `config.yaml`; see [Configuration](/configuration/#worktree).

### Config lookup and merge rules

1. **Global config**: `$XDG_CONFIG_HOME/workmux/config.yaml` (when `XDG_CONFIG_HOME` is an absolute path and the file exists), otherwise `~/.config/workmux/config.yaml`. `config.yml` is used if `config.yaml` is absent.
2. **Project config**: the nearest `.workmux.yaml` (or `.workmux.yml`) walking up from the starting directory to the worktree root, falling back to the main worktree's root.

The project config's directory is where `files` are sourced from. Its path relative to the worktree root is where those files are placed, where `post_create` and `pre_merge` hooks run, and where agents start in the new worktree. Unknown keys are ignored, and empty or comment-only files are valid.

Project values merge over global ones as follows:

- **Scalars** (`main_branch`, `base_branch`, `worktree_dir`, `worktree_prefix`, `hook_shell`, `agent`, `merge_strategy`) and `panes`: the project value wins if set, else the global value. One exception: `worktree_naming` in a project overrides the global value only when set to `basename`; writing `full` keeps a global `basename`.
- **Lists** (`post_create`, `pre_merge`, `pre_remove`, `files.copy`, `files.symlink`): omitting a list inherits the global list; setting a list replaces the global list unless you include `"<global>"`, which splices the global entries at that position. Setting `[]` disables the global list.

```yaml
# .workmux.yaml
main_branch: main
base_branch: auto
worktree_dir: ../{project}__worktrees
worktree_naming: basename
worktree_prefix: wt-

files:
  copy:
    - .env.local
  symlink:
    - "<global>"
    - .claude/settings.local.json

post_create:
  - pnpm install --frozen-lockfile

pre_merge:
  - pnpm test

panes:
  - command: <agent>
    focus: true
  - command: pnpm dev
    split: horizontal
    percentage: 35
```

### Branches, directories and handles

| Key | Values and default | Effect |
| --- | --- | --- |
| `main_branch` | Branch name (default: `origin/HEAD`, else local `main` or `master`) | Main branch used by `base_branch: auto`, merges and branch protection. |
| `base_branch` | Branch/revision or `auto` (default: current branch) | Default base for new branches; `auto` resolves to the main branch. |
| `worktree_dir` | Path (default: `<main_root>__worktrees`) | Parent directory for new worktrees. Supports `~` and `{project}` (main directory name); relative paths resolve from the main worktree root. |
| `worktree_naming` | `full` (default) or `basename` | Derives the handle from the whole branch name or the segment after the last `/`. |
| `worktree_prefix` | String (default: empty) | Prepended to the branch name before slugging into the worktree directory name. |
| `agent` | Command string | Names the program recognized as the agent in `panes`. |
| `merge_strategy` | `rebase`, `merge`, or `squash` | See [Merging and rebasing](/worktrees/#merging-and-rebasing). |

Worktree directory names (handles) are slugged to lowercase ASCII with runs of non-alphanumeric characters joined by `-`.

### Copying and symlinking files

`files.copy` and `files.symlink` take glob patterns relative to the project config's directory. Patterns cannot reach outside the project, `.git` is skipped, and destinations are checked so symlinks inside the worktree cannot redirect writes outside it.

- `files.copy` copies matched files and directories into the same relative paths in the new worktree. Top-level symlink sources are followed; symlinks inside copied directories remain symlinks. Existing files at the destination are replaced, existing directories are merged into, and sockets, FIFOs and devices are skipped.
- `files.symlink` creates relative symlinks pointing back to the config directory, replacing anything already at the destination.
- If a gitignored `CLAUDE.local.md` exists in the config directory and does not exist in the new worktree, Chasm symlinks it automatically.

### Pane layouts (`panes`)

`panes` defines the tab layout opened for a new worktree's session. The first entry is the initial pane, and each subsequent entry splits an earlier pane:

- `command`: empty opens an interactive shell. A command starting with `<agent>`, `claude`, or the program configured in `agent` shows the worktree's Chasm agent session (only the first matching pane; any later one opens a shell). Any other command runs in a terminal pane and drops into your login shell (`exec "$SHELL" -l`) when it exits.
- `name`: optional pane label.
- `split`: `horizontal` (places the new pane to the right), `vertical` or `stacked` (places it below). Required on every pane after the first; disallowed on the first.
- `percentage`: `1`–`100`, the new pane's share of the split. Disallowed on the first pane or on `stacked` panes, and cannot be combined with `size`.
- `size`: accepted for workmux compatibility; halves the pane (`50%`) in Chasm.
- `target`: 0-based index of an earlier pane to split (defaults to the immediately preceding pane).
- `focus`: `true` selects this pane when the tab opens.
- `zoom`: `true` selects and zooms this pane (at most one pane may set `zoom`).

Focus precedence is: `zoom` pane, then `focus: true`, then the agent pane, then the first pane.

## Hooks

Three hook lists run at worktree lifecycle points, in order, with stdin closed and output streamed line by line:

- `post_create`: runs in the new worktree's config directory (`working_dir`, or the worktree root if absent) after checkout and file copy/symlink steps.
- `pre_merge`: runs in the worktree's config directory after any rebase and before the target branch advances. If a `pre_merge` hook leaves uncommitted changes to tracked files, the merge fails.
- `pre_remove`: runs at the worktree root after taking the removal snapshot and before deleting the checkout. Chasm always reads `pre_remove` from the **main** worktree's config, never from the worktree being removed, so untrusted PR branches cannot run arbitrary commands during removal.

### Hook shell and Node cleanup

`hook_shell` sets the argv prefix each hook command is appended to. It defaults to `["bash", "-c"]` and must start with an executable.

If neither your global nor project config sets `pre_remove`, and the config directory (or any non-hidden immediate subdirectory other than `node_modules`) contains `pnpm-lock.yaml`, `package-lock.json` or `yarn.lock`, Chasm automatically runs workmux's `node_modules` cleanup script as `pre_remove`. That script moves `node_modules` directories to a temporary directory and deletes them in the background so removal finishes quickly.

- Set `pre_remove: []` to disable this default.
- Include `"<cleanup-node-modules>"` in a custom `pre_remove` list to run the built-in cleanup script alongside your own commands.

### Hook environment variables

| Variable | Available in | Value |
| --- | --- | --- |
| `WM_HANDLE` | `post_create`, `pre_merge`, `pre_remove` | Worktree directory name (handle) |
| `WORKMUX_HANDLE` | `post_create`, `pre_merge`, `pre_remove` | Same as `WM_HANDLE` |
| `WM_WORKTREE_PATH` | `post_create`, `pre_merge`, `pre_remove` | Absolute path to the worktree |
| `WM_PROJECT_ROOT` | `post_create`, `pre_merge`, `pre_remove` | Absolute path to the main worktree |
| `WM_CONFIG_DIR` | `post_create`, `pre_merge` | Directory where the hook runs |
| `WM_BRANCH` | `pre_merge` | Branch being merged |
| `WM_TARGET_BRANCH` | `pre_merge` | Target branch being merged into |

See [Configuration](/configuration/#environment-variables) for all environment variables Chasm reads and sets.

### Timeouts, failures and retries

- **Timeouts**: `worktree.hook_timeout` in `config.yaml` (default `10m`; see [Configuration](/configuration/#worktree)) bounds each `post_create` hook, `pre_remove` hook and PR fetch. `pre_merge` hooks and rebases have a 10-minute timeout. A timed-out hook has its entire process group stopped.
- **Creation failures**: each creation step runs individually and preserves earlier steps. If copying/linking files, a `post_create` hook, or branch naming fails (or is interrupted by a `chasmd` restart), you can retry from the failed step or continue by skipping it. The checkout and snapshot-restore steps cannot be skipped.
- **Removal failures**: if a `pre_remove` hook fails, the worktree stays. Chasm deletes the snapshot automatically if the worktree still matches it, or keeps the snapshot if the hook modified files before failing. Retrying restarts from the inspection check.
- **Merge failures**: if a `pre_merge` hook fails or modifies tracked files, the target branch does not advance.

## Merging and rebasing

Chasm merges linked worktrees into their base branch by fast-forward. Neither the main worktree nor a detached `HEAD` can be merged.

### How landing works

1. **Target branch**: `--into <branch>` if specified, else the branch's recorded base (`branch.<branch>.workmux-base`, mapping `origin/<name>` to local `<name>` when local), else the project's main branch.
2. **Clean checks**: both the worktree being merged and the target branch's worktree (if checked out) must have no uncommitted tracked changes, no merge conflicts, no git operation in progress and no other agent running a turn. (An agent running `chasm worktree merge` for itself does not block its own merge.)
3. **Serialized queue**: merges targeting the same branch run one at a time. CLI merges wait in order behind earlier merges into that branch, print how many merges are ahead, and leave the queue if cancelled. In-app merges do not queue and report busy if another merge to that target is running.
4. **Automatic rebase**: when the target branch has commits your branch lacks, Chasm rebases your branch onto the target first (unless `--no-rebase` is passed or `merge_strategy` refuses it), runs `pre_merge` hooks, and fast-forwards the target. If the target advances while `pre_merge` hooks run, Chasm rebases onto the new target and re-runs hooks up to 3 times.
5. **`merge_strategy`**: because Chasm lands only by fast-forward, unset or `merge_strategy: rebase` rebases automatically. If `.workmux.yaml` sets `merge_strategy` to `merge`, `squash`, or an unknown value, `chasm worktree merge` refuses unless you pass `--rebase` or `--no-rebase`.
6. **Rebase conflicts**: if rebasing during a merge hits a conflict, Chasm aborts the rebase cleanly so neither branch is left mid-rebase and reports the conflicting files. Run `chasm worktree rebase` to resolve them, then merge again.

### In-app commands

- `merge-worktree` (available from the command palette; bindable via [Keys](/keys/#fixed-keys-and-command-names)): merges the selected worktree into its base and keeps the worktree. While a merge runs (including one started from the CLI or an agent), the worktree's sidebar line shows `merging…`. When it finishes, a toast offers to open the Remove worktree sheet.
- `merge-and-remove-worktree` (prefix `Ctrl+M` on macOS and Linux): opens the Remove worktree sheet set to merge first. Branch deletion is enabled by default (press `b` to keep the branch). Press `Enter` to confirm and return to your workspace while hooks, merge and removal run; the sidebar line shows `merging…` and then `removing…` (click it to inspect each step). After the merge succeeds, Chasm re-inspects the worktree: if work exists only there or a new process started, the line shows `review` so you can confirm. If either step fails, click the line to see why and retry.
- `rebase-worktree` (command palette): rebases the selected worktree onto its base.

### Composer `/merge`, `/rebase`, `/worktree` and `/coordinator`

In any agent chat composer (see [Agents](/agents/#chat-and-composer)):

- `/merge` asks the agent to commit any remaining changes, run `chasm worktree merge`, handle hook failures or conflicts, and remove the worktree. Pass `/merge --keep` (or `/merge -k`) to keep the worktree, branch, agents and terminals.
- `/rebase [target]` asks the agent to stash uncommitted edits, run `chasm worktree rebase` (fetching remotes when given `origin` or `<remote>/<branch>`), resolve any conflicts and restore the stash.
- `/worktree <tasks>` asks the agent to write a prompt for each task and start it with `chasm agent new --branch <name> --detach`, one new worktree and agent per task, without exploring the code itself. `-a <preset or harness>`, `--harness`, `--model`, `--effort`, `--base` and `--project` pass through to `chasm agent new`; `--merge` tells each new agent to merge its branch when done. The new agents are your own sessions; ask the dispatching agent to coordinate them if you want their results reported back to it.
- `/coordinator [first request]` makes the agent your coordinator for the project: it answers questions itself, hands bugs and changes to an existing worker for that area or a new worktree agent with your words, attachment paths and leads, asks workers for the root cause, tests and a verified result, and tells you in a line or two what landed or needs you. It follows `chasm skill coordinator` for dispatch, merges and reports.

### CLI commands

All subcommands below accept an optional `[worktree]` (directory name, branch name or path; defaults to the worktree containing your current directory) and `--project <path>` (defaults to `.`).

```sh
chasm worktree merge [worktree] [--into <branch>] [--rebase | --no-rebase] \
  [--no-verify] [--keep | --keep-branch --allow-processes]
chasm worktree rebase [worktree] [--onto <rev>]
chasm worktree set-base <rev> [worktree]
chasm worktree list [--json]
chasm worktree path <worktree>
```

- `chasm worktree merge` merges and removes the worktree, deleting its branch and keeping a 30-day snapshot. Pass `--keep` to keep the worktree, agents and terminals; `--keep-branch` to remove the worktree without deleting its branch; `--allow-processes` to leave outside processes running on removal; `--no-verify` to skip `pre_merge` hooks. Running it without `--keep` from inside the worktree stops that worktree's agents and terminals during removal.
- `chasm worktree rebase` rebases onto the branch's base (or `--onto <rev>`). Refuses uncommitted changes. On a conflict, it leaves the rebase stopped in the worktree so you can resolve the files and run `git rebase --continue` (or `git rebase --abort`).
- `chasm worktree set-base <rev>` updates `branch.<branch>.workmux-base` to a local branch (or a remote branch that has a matching local branch).
- `chasm worktree list` prints each worktree's branch, base, dirty/ahead/behind state and path (or one JSON object per line with `--json`).
- `chasm worktree path <worktree>` prints the worktree's path (`main` or the main branch name resolves to the main worktree), useful for `cd "$(chasm worktree path <name>)"`.

## Automatic removal on merge

You can opt specific projects into automatic cleanup when their pull requests merge by listing project names under `worktree.remove_on_merge` in `config.yaml` (see [Configuration](/configuration/#worktree)):

```yaml
worktree:
  remove_on_merge:
    - my-app
    - backend
```

By default `worktree.remove_on_merge` is empty and chasmd never removes worktrees automatically.

### How chasmd watches merged PRs

1. When chasmd sees an **open** (or draft) pull request for a linked worktree in an opted-in project, it arms a removal intent tied to that exact checkout, branch and PR URL.
2. Closing the PR without merging, switching the worktree to another branch, replacing the checkout, or removing the project from `worktree.remove_on_merge` ends the intent.
3. Once that PR merges—and the worktree's `HEAD` is at or below the merged PR's head commit—chasmd waits for the windows below, verifies nothing holds the worktree, removes it, deletes its branch and stores a 30-day snapshot.

### Timing windows

- **Grace period (2 minutes)**: after seeing the merge, chasmd waits 2 minutes before its first check so an immediate push or reply can land.
- **Quiet window (10 minutes)**: any activity in the worktree within the last 10 minutes holds removal until the 10-minute window passes.
- **Retry backoff (2m, 5m, 15m)**: if anything else holds the worktree, chasmd re-checks after 2 minutes, then 5 minutes, then every 15 minutes. If the only hold was that you had the worktree open in the app, switching away triggers a re-check as soon as the grace period has elapsed.
- **Give-up (24 hours)**: if the worktree remains held for a full day after the merge is seen, chasmd stops trying.

### What holds a worktree from automatic removal

chasmd will not automatically remove a worktree while any of these apply:

- Uncommitted changes, untracked files, merge conflicts, no commit, or unpushed commits not in the merged PR.
- The worktree is locked or has an operation in progress.
- An agent is working, waiting on a request, has background tasks, has queued prompts, or has unread output.
- Any terminal is open in the worktree (even an idle shell) or a terminal command is running.
- Outside processes are working in it, or the process scan was incomplete.
- Non-disposable ignored files are present.
- Recent activity occurred within the 10-minute quiet window.
- An open app window is showing the worktree, one of its sessions (archived ones included) or one of its terminals—or an app connection closed within the last 30 seconds and may be reconnecting.

### Restored worktrees stay

A pull request arms once per `(project, PR, branch)`. After automatic removal completes, restoring that worktree from its snapshot will not re-arm or remove it again for the same merged PR.

## Removing, cleaning up and restoring

### Removing a worktree

In the app, run `remove-worktree` (prefix `Ctrl+X`; see [Keys](/keys/#prefix-keys)).

- When the worktree is clean and has no work to lose, no running agents or terminal commands, no outside processes and no incomplete scan, Chasm skips confirmation, archives idle agents, closes idle shells, removes the worktree and deletes its local branch.
- Otherwise, the **Remove worktree** sheet shows what exists only in the worktree and what is running there. For a clean worktree that needs review only because of a running process or an incomplete scan, branch deletion is preselected; local changes, non-disposable ignored files or unpushed commits leave it unchecked. Press `b` to toggle branch deletion, `t` to open a terminal there, `s` to stop outside processes, `Shift+Enter` to stop outside processes and remove, `u` to unlock a locked worktree, `r` to re-check and `Enter` to confirm.

From the CLI, run:

```sh
chasm worktree remove [worktree] [--yes | -f] [--keep-branch] [--allow-processes] [--project <path>]
chasm agent remove <agent-or-worktree> [--yes | -f] [--keep-branch] [--allow-processes]
```

Both commands inspect the worktree first and stop with a summary if work would be lost or something is running unless you pass `--yes` (`-f`), or if outside processes are running unless you pass `--allow-processes`.

Every removal is bound to an **inspection token**: if files, `HEAD`, processes, agents or ignored files change between inspection and deletion (including during `pre_remove`), Chasm aborts before deleting anything and shows what changed. Chasm never removes the main worktree, a locked worktree (except an `initializing` lock from an interrupted checkout), a worktree with no commit, or one with merge conflicts or dirty submodules (which a snapshot cannot preserve). Branch deletion skips the main branch, branches checked out elsewhere and branches that moved since inspection.

### Bulk cleanup

In the app, run `clean-up-worktrees` (prefix `Ctrl+W`) to inspect linked worktrees across the active profile's git projects, grouped by reason, with disk sizes and holds shown. Merged worktrees are preselected; removals run up to two at a time (one per project).

From the CLI, use `chasm worktree clean`:

```sh
chasm worktree clean                                       # list merged candidates in current project
chasm worktree clean --all --include merged,base,gone      # across projects
chasm worktree clean --include merged,idle --yes           # remove unheld candidates
```

Flags:

- `--project <path>` (default `.`) or `--all` (all git projects in the active profile).
- `--include <reasons>` (comma-separated, default `merged`):
  - `merged`: pull request merged and `HEAD` is at or below its head commit.
  - `base`: no commits beyond the remote base branch and quiet for at least 24 hours.
  - `closed`: pull request closed without merging.
  - `gone`: remote tracking branch deleted (with no PR record).
  - `idle`: no activity for at least `worktree.cleanup.idle_after` (default `14d`; see [Configuration](/configuration/#worktree)).
- `--yes`: removes every listed candidate with no hard holds, deleting merged branches unless `--keep-branches` is passed.
- `--json`: prints one JSON object per candidate.

#### Holds and disposable ignored files

Cleanup distinguishes **hard holds** (which block bulk removal) from **soft holds** (which are shown for awareness):

- **Hard holds**: locked worktree, active operation, no commit, merge conflicts, changed or untracked files, unpushed commits without merge evidence, busy agents, queued prompts, running terminal commands, outside processes, incomplete process scan.
- **Soft holds**: non-disposable ignored files, recent activity (within the last hour), unread agent output.

Ignored files and directories whose names appear in `worktree.cleanup.disposable` (see [Configuration](/configuration/#worktree)) are deleted without asking or raising a hold, wherever they appear in the worktree. By default, those 13 names are:

`target`, `node_modules`, `.venv`, `dist`, `build`, `.next`, `.DS_Store`, `__pycache__`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache`, `.turbo`, `.cache`

Symlinks, `.workmux/PROMPT-*.md`, and directories marked as caches (a valid `CACHEDIR.TAG` or a `.gitignore` containing only `*`) are also treated as disposable automatically.

### 30-day snapshots and restoring

Before deleting any worktree, Chasm saves a stash-like snapshot commit under `refs/chasm/removed/<handle>-<timestamp>` in the project's git repository and retains it for **30 days**.

A snapshot preserves:

- `HEAD` and all commits reachable from it (even if the branch was deleted)
- Staged index state, unstaged modifications and untracked non-ignored files
- Metadata trailers recording the handle, branch, original path, timestamp, removal reason and PR URL

Ignored files are not stored in snapshots.

To browse and restore snapshots:

- **In the app**: run `recently-removed` from the command palette or from the project's menu, pick a snapshot and press `Enter`.
- **From the CLI**:

```sh
chasm worktree removed [--project <path>]
chasm worktree restore <snapshot> [--project <path>]
```

`chasm worktree restore` accepts either the short name printed by `chasm worktree removed` or the full `refs/chasm/removed/...` ref, and prints the restored worktree's path.

Restoring creates a new worktree on the original branch name if free (otherwise `<branch>-restored`, `<branch>-restored-2`…), restores staged, unstaged and untracked files exactly as they were, and fills in missing gitignored files from `.workmux.yaml` `files.copy` and `files.symlink` (plus `CLAUDE.local.md`) without overwriting anything from the snapshot. `post_create` hooks do not run on restore so they cannot alter restored files.
