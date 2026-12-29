# Rebase the current Chasm worktree

Rebase the current branch and leave the worktree open. Find its branch,
base and path with `chasm worktree list --json`. If this is the main
worktree, HEAD is detached, or a Git operation is already in progress,
stop and report its state.

1. Choose the target from the invocation. With no argument, use the
   worktree's recorded base (chasm falls back to the project's main
   branch). For a local branch such as `main` or `feature/login`, use
   that branch directly. For `origin`, fetch `origin` and use
   `origin/main`. For `<remote>/<branch>` with a configured remote,
   fetch that remote and use its remote-tracking branch. Fetch only for
   a remote target. Resolve the target to a commit before stashing.
2. Check `git status --porcelain`. If there are staged, unstaged or
   untracked changes, stash them with `git stash push --include-untracked`
   and a unique message. Record the new stash's commit ID. If the stash
   fails or the worktree is still dirty, stop and report its state.
3. Use Chasm to rebase onto the default target.

   ```sh
   chasm worktree rebase
   ```

   For an explicit target, run `chasm worktree rebase --onto <target>`.
   If a rebase stops on conflicts, inspect the commit being replayed and
   the target's recent changes to each conflicting file. Reconcile both
   changes and run `chasm worktree rebase --continue`, which stages the
   resolved text files. `git add` or `git rm` others, such as a file one
   side deleted. Repeat until complete. If the intended resolution is unclear, leave
   the rebase and stash in place and ask for guidance.
4. After success (including “already on”), or if the command refused
   before starting a rebase, restore any stash created above using
   `git stash apply --index <stash-commit>`. After a successful restore,
   drop only the stash entry matching its unique message and commit ID.
   If restoration conflicts, keep the stash, report its ID and the
   affected files, and leave the changes for the user.
5. Report the branch, target and whether local edits were restored.
