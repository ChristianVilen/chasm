# Merge the current Chasm worktree

When the user invokes `/merge`, merge the current branch into its local
base and remove the worktree. With `/merge --keep` or `/merge -k`, keep
the worktree, branch, agents and terminals. For a merge requested in prose,
follow the requested cleanup. When it is unspecified, remove the worktree if
another agent asked for the merge, and use `--keep` if the user did.

1. Find the current worktree by path in the list below. Read its branch
   and base. If it is the main worktree or has a detached HEAD, stop
   before staging or committing anything.

   ```sh
   chasm worktree list --json
   ```
2. Check `git status --porcelain`. If there are changes, stage them with
   `git add -A`, review the staged diff and commit using the project's
   commit conventions.
3. If the merge will remove the worktree, first write your report as a
   message: what was wrong, what changed, and what you verified with the
   results. Removal stops you mid-command. Chasm forwards the message you
   wrote before your first merge attempt to your parent agent, and your
   last message after it if you retried.
4. Merge directly. Rely on the project's configured `pre_merge` hooks
   for merge checks. Don't run those checks separately.

   ```sh
   chasm worktree merge
   ```

   Add `--keep` if keeping the worktree and `--into <base>` if the
   request named a different base. Use `--keep-branch` if asked to
   remove the worktree but keep the branch.
   If another merge is targeting the same branch, leave the command
   running. It prints how many merges are ahead and waits its turn.
   The merge rebases onto the current base when needed, runs the project's
   `pre_merge` hooks, and fast-forwards the base. If the base moves while
   it runs, it rebases and runs the hooks again on its own. If the user
   explicitly passed `--no-verify` or `-n`, use `--no-verify` only if the
   project permits it.
   Stopping the command, or letting it time out, cancels the merge unless
   it is already landing. Give it a timeout long enough for the hooks and
   the queue, or run it in the background. If a stopped merge landed
   anyway, Chasm tells you with your next prompt. Run the command again
   to merge, or to remove a worktree left behind.
5. If the merge fails, address the cause and retry step 4.

   - If a check fails, investigate it. For a genuine failure, fix it and
     commit the fix as in step 2.
   - If the merge reports rebase conflicts, nothing landed. Run
     `chasm worktree rebase` (`--onto <base>` for a named base), inspect the
     base branch's recent changes to each conflicting file, reconcile both
     branches' changes, stage the resolutions and run
     `git rebase --continue`. Ask for guidance if the intended result is
     unclear.

With `--keep`, briefly report what landed. Removal stops the worktree's
agents, closes its terminals and deletes its branch. Chasm keeps a snapshot
for 30 days and automatically reports the merge to your parent agent.
