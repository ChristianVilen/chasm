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
   results. Make it the last thing you write before the merge command:
   Chasm sends your parent agent the one message before your first merge
   attempt, with the news that the merge landed. Your last message after
   that attempt, if any, follows it. Removal stops you mid-command, so
   there is no turn afterwards to report in.
4. Merge directly. Rely on the project's configured `pre_merge` hooks
   for merge checks. Don't run those checks separately.

   ```sh
   chasm worktree merge
   ```

   Add `--keep` if keeping the worktree and `--into <base>` if the
   request named a different base. Use `--keep-branch` if asked to
   remove the worktree but keep the branch.
   Leave the command running: it waits its turn behind other merges into
   the same branch, and rebases and runs the hooks again on its own if the
   base moves. If the user explicitly passed `--no-verify` or `-n`, use
   `--no-verify` only if the project permits it.
   Stopping the command, or letting it time out, cancels the merge unless
   it is already landing. Give it a timeout long enough for the hooks and
   the queue. Run it in the background only if a background command that
   ends starts a new turn for you, so that you hear of a failure. Then end
   your turn with one short line, and put nothing in it that your report
   lacks. If a stopped merge landed anyway, Chasm tells you with your next
   prompt. Run the command again to merge, or to remove a worktree left
   behind.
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
