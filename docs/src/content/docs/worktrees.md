---
title: Worktrees
description: Run parallel branches in linked git worktrees, configure .chasm.yaml hooks, merge changes back, and clean up or restore removed worktrees.
---

Linked git worktrees let you run parallel tasks on separate branches in the same repository without switching your main checkout. Each worktree gets its own directory, branch, agents, terminals, and diff view while sharing git history.

## Creating worktrees

### From the app

Press **Cmd+N** on macOS (or prefix **a n** on macOS and Linux; see [Keys](/keys/)) to open a blank session with **branch** and **base** fields in the composer header. Press it again to toggle them off.

1. Press **Alt+L** (or click the location pill) to pick the main checkout, an existing worktree, a new worktree, or an open GitHub pull request.
2. Press **Alt+B** to pick the base branch or commit.
3. Type a branch name, `#123`, or a PR URL, or leave the branch blank so Chasm names it from your prompt via `titles.harness` (if naming takes over 3 seconds, Chasm uses a temporary `wt-xxxx` folder and renames the branch before the agent starts).
4. Send your prompt. Chasm creates the checkout, copies or symlinks `.chasm.yaml` files, runs `post_create` hooks, and starts the agent.

### Starting from the CLI

```sh
chasm agent new --branch fix-auth "Fix the token refresh race"
chasm agent new --branch fix-auth --base origin/main "Fix the token refresh race"
chasm agent new --pr 142 "Review and address the test failures"
```

- `--branch <name>` checks out an existing local branch (failing if another worktree already has it or if you also pass `--base`), or creates a new `--no-track` branch and records its base for diffs, rebases, and merges. Chasm refuses to overwrite a non-empty target directory.
- `--pr <ref>` checks out an open GitHub PR by number, `#number`, or URL, reusing an existing worktree if one already has that branch. For fork PRs, Chasm adds a `fork-<owner>` remote and sets push tracking and base automatically, refusing if a matching local branch has diverged.
- Pass `--project <name>` to target another project. See [Presets](/agents/#presets) for harness, model, and effort flags.

## Project setup

Chasm reads one `.chasm.yaml`: the nearest file walking up to the checkout root, falling back to the main checkout root. Linked worktrees remember that directory for CI signup, landing, removal, and restore. Check resolved settings without running commands via `chasm config check --project` and `chasm config show --project`.

Only open trusted projects. Hooks and pane commands in `.chasm.yaml` run without asking for approval.

```yaml
ci:
  notify_success: true
worktree:
  base_branch: auto
  rebase: true
  files:
    symlink: [history]
  hooks:
    post_create: [scripts/setup]
    pre_merge: [scripts/merge-gate]
    pre_remove:
      - scripts/demo-app reap --leaving "$CHASM_WORKTREE" || true
  panes:
    - kind: agent
      focus: true
    - kind: terminal
      command: pnpm dev
      split: right
      percent: 35
```

Project values override built-ins and personal settings in `config.yaml` (see [Configuration](/configuration/)), and CLI flags win over both. Lists replace independently (`files.copy: []` clears copying without affecting `files.symlink`). Directory layout, hook shell, timeout, cleanup rules, and automatic removal stay personal in `config.yaml`.

| Key | Scope | Default | Effect |
| --- | --- | --- | --- |
| `main_branch` | Project or personal | `origin/HEAD`, else `main` or `master` | Target for `base_branch: auto`, merges, and branch protection. |
| `base_branch` | Project or personal | Current branch | Default base for new branches (`auto` uses `main_branch`). |
| `directory` | Personal | `<main_root>__worktrees` | Parent folder for worktrees (supports `~` and `{project}`). |
| `naming` | Personal | `full` | Build the directory handle from the full branch name or `basename` after `/`. |
| `prefix` | Personal | Empty | Prepended to the branch name before slugging into a lowercase ASCII handle. |

### Copying and symlinking files

`files.copy` and `files.symlink` take globs relative to `.chasm.yaml`, skip `.git`, and cannot reach outside the project. Both replace existing files (copied directories merge; symlinks inside them stay symlinks). A gitignored `CLAUDE.local.md` beside `.chasm.yaml` is symlinked automatically.

### Pane layouts

List at most one `agent` pane and any number of `terminal` panes under `panes`. Only terminals accept `command`, and they stay open as interactive shells. Each later pane splits `right` or `down` (default `right`, `50%`); set `percent` (1 to 99), `target` (zero-based earlier pane index), `name`, `focus`, or `zoom` as needed.

### Importing Workmux settings

Workmux files are ignored. Preview a conversion with `chasm config import workmux`, resolve flagged differences (such as legacy env vars), and pass `--write` to create `.chasm.yaml` without running hooks or overwriting existing files.

## Hooks

Hook commands run in order through personal `worktree.hook_shell` (default `[bash, -c]`). Each hook reads its config from a specific checkout for isolation:

- `post_create` resolves before checkout and runs in the new worktree's config directory.
- `pre_merge` reads from the branch being merged and runs after rebase, before the target advances.
- `pre_remove` reads only from the main checkout and runs at the removed worktree root.
- Restoring a snapshot refills missing ignored files from main settings without running hooks.

| Variable | Available in | Value |
| --- | --- | --- |
| `CHASM_HANDLE` | `post_create`, `pre_merge`, `pre_remove` | Worktree directory name (handle) |
| `CHASM_WORKTREE` | `post_create`, `pre_merge`, `pre_remove` | Absolute path to the worktree |
| `CHASM_PROJECT_ROOT` | `post_create`, `pre_merge`, `pre_remove` | Absolute path to the main worktree |
| `CHASM_CONFIG_DIR` | `post_create`, `pre_merge` | Directory where the hook runs |
| `CHASM_BRANCH` | `pre_merge` | Branch being merged |
| `CHASM_TARGET_BRANCH` | `pre_merge` | Target branch being merged into |

See [Configuration](/configuration/) for all environment variables Chasm reads and sets.

`worktree.hook_timeout` (default `10m`) bounds `post_create`, `pre_remove`, and PR fetches; `pre_merge` hooks and rebases also time out after 10 minutes and stop the entire process group.

- If a creation step fails, retry from that step or skip it (checkout and snapshot restore cannot be skipped).
- If `pre_merge` fails or modifies tracked files, the target branch does not advance.
- If `pre_remove` fails, the worktree stays (and its snapshot is kept if the hook modified files). In manual removal, **Remove anyway** skips that hook, runs the remaining checks, and may leave external resources behind. Automatic removal stops on failure.

## Merging and rebasing

Chasm lands linked worktrees into their base branch by fast-forward. The main worktree and detached `HEAD` cannot be merged.

1. Chasm picks the target: `--into <branch>`, else the recorded base, else `main_branch`.
2. Both the merged worktree and the target checkout (if open) must have no uncommitted tracked changes, conflicts, or active git operations. No other agent may be running or waiting in the merged worktree (agents in the target checkout do not block).
3. Merges into the same target run one at a time (CLI merges queue; in-app merges report busy). If the target is ahead, Chasm rebases onto it (unless `--no-rebase` or `worktree.rebase: false`), runs `pre_merge` hooks, and fast-forwards. If the target moves during hooks, Chasm rebases and re-runs hooks up to 3 times.
4. A rebase conflict during merge aborts cleanly so neither branch is left mid-rebase. Run `chasm worktree rebase` to resolve conflicts, then merge again.

### In the app and composer

Right-click a worktree in the sidebar for **Rebase onto \<base\>**, **Merge into \<base\>** (keeps the worktree), **Merge into \<base\> and remove…** (prefix **Ctrl+M**; deletes the branch by default, press `b` to keep it), **Change base…**, and **Create pull request…** (becomes **Open pull request** once created).

From any chat composer (see [Chat and composer](/agents/#chat-and-composer)):

- `/merge` commits remaining changes, runs `chasm worktree merge`, handles hooks or conflicts, and removes the worktree. Add `--keep` (`-k`) to keep the worktree and branch.
- `/rebase [target]` stashes local edits, runs `chasm worktree rebase`, resolves conflicts, and restores the stash.
- `/pr [--draft] [notes]` commits remaining changes, drafts the title and body, waits for your confirmation before pushing or running `gh pr create`, and offers `chasm agent ci watch`.
- `/worktree <tasks>` launches one detached worktree and agent per task (accepts `-a`, `--harness`, `--model`, `--effort`, `--base`, `--project`, and `--merge`).
- `/coordinator [request]` turns the current agent into a coordinator following `chasm skill coordinator`.

### Merging from the CLI

Every subcommand takes an optional `[worktree]` (handle, branch, or path; defaults to the current directory) and `--project <path>`:

```sh
chasm worktree merge [worktree] [--into <branch>] [--rebase | --no-rebase] \
  [--no-verify] [--keep | --keep-branch --allow-processes]
chasm worktree rebase [worktree] [--onto <rev>]
chasm worktree set-base <rev> [worktree]
chasm worktree list [--json]
chasm worktree path <worktree>
```

Without `--keep`, `chasm worktree merge` removes the worktree, deletes its branch (saving a 30-day snapshot), and stops that worktree's agents and terminals, including an agent running the command from inside it. `--no-verify` skips `pre_merge` hooks. `chasm worktree rebase` refuses uncommitted changes and leaves conflicts stopped in place for `git rebase --continue` or `git rebase --abort`.

## Removing, cleaning up and restoring

### Removing a worktree

Press prefix **Ctrl+X** (`remove-worktree`) or right-click **Remove worktree…**. If the worktree is clean with no work to lose and nothing running, Chasm archives idle agents, closes idle shells, removes the worktree, and deletes its local branch right away.

Otherwise, the **Remove worktree** sheet lists what exists only there and what is running (`b` toggles branch deletion, `s` stops outside processes, `Shift+Enter` stops them and removes, `t` opens a terminal, `u` unlocks, `r` re-checks). Local changes, unpushed commits, or non-disposable ignored files leave branch deletion unchecked by default.

From the CLI:

```sh
chasm worktree remove [worktree] [--yes | -f] [--keep-branch] [--allow-processes] [--project <path>]
chasm agent remove <agent-or-worktree> [--yes | -f] [--keep-branch] [--allow-processes]
```

Both commands inspect first and stop with a summary if work would be lost or processes are running unless you pass `--yes` (`-f`) or `--allow-processes`. Every removal uses an inspection token: if files, `HEAD`, processes, or agents change before deletion (including during `pre_remove`), Chasm aborts. Chasm never removes the main worktree, a locked worktree (except an interrupted `initializing` lock), or a worktree with no commit, merge conflicts, or dirty submodules, which snapshots cannot preserve.

### Bulk cleanup and automatic removal

Run **Clean up worktrees…** (prefix **Ctrl+W**) to review candidates grouped by reason with sizes and holds; merged worktrees are preselected. From the CLI:

```sh
chasm worktree clean                                       # merged candidates in current project
chasm worktree clean --all --include merged,base,gone      # across projects
chasm worktree clean --include merged,idle --yes           # remove unheld candidates
```

`--include` accepts `merged` (PR merged, `HEAD` at or below its head), `base` (nothing past base, quiet 24h), `closed` (PR closed unmerged), `gone` (remote branch deleted), and `idle` (quiet for `worktree.cleanup.idle_after`, default `14d`). Pass `--keep-branches` to keep merged branches.

Hard holds block bulk removal: dirty or untracked files, unpushed commits, conflicts, locked worktrees, busy or queued agents, running terminal commands, outside processes, or an incomplete scan. Soft holds (non-disposable ignored files, activity in the last hour, unread agent output) show as warnings. Ignored names in `worktree.cleanup.disposable` (`target`, `node_modules`, `.venv`, `dist`, `build`, `.next`, `.DS_Store`, `__pycache__`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache`, `.turbo`, `.cache`), symlinks, and cache directories (`CACHEDIR.TAG` or `*`-only `.gitignore`) are deleted without asking.

To auto-remove worktrees after their PRs merge, list project names under `worktree.remove_on_merge` in `config.yaml` (empty by default). Once a tracked open PR merges and `HEAD` is at or below its head, `chasmd` waits a 2-minute grace period and a 10-minute quiet window, then removes the worktree, deletes its branch, and saves a 30-day snapshot (retrying for up to 24 hours). Any uncommitted or unpushed work, non-disposable ignored files, open terminal (even idle), active or unread agent, outside process, or open app view of that worktree holds removal. Restoring it later will not re-arm removal for the same PR.

### 30-day snapshots and restoring

Before deleting any worktree, Chasm saves a 30-day snapshot under `refs/chasm/removed/<handle>-<timestamp>` with `HEAD`, reachable commits, staged and unstaged changes, and untracked non-ignored files. **Gitignored files are never stored in snapshots.**

Restore from **Recently removed…** (command palette or project menu), or from the CLI:

```sh
chasm worktree removed [--project <path>]
chasm worktree restore <snapshot> [--project <path>]
```

Restoring reuses the original branch and path when free (else `<branch>-restored`), restores staged, unstaged, and untracked files, and refills missing ignored files from `.chasm.yaml` `files.copy` and `files.symlink` (plus `CLAUDE.local.md`) without overwriting snapshot files or running `post_create` hooks.

Sessions from removed worktrees stay readable. **Restore worktree** appears when the branch is gone and the snapshot can return to the same path; it restores snapshot files, reconnects the session, and resumes queued prompts. **Recreate worktree…** appears when the branch still exists; it asks first, then checks out the branch at that path with **committed files only**, leaving out uncommitted snapshot edits.
