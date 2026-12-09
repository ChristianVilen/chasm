# Merging your branch

Follow these steps when you were told to merge your work. `chasm worktree
merge` merges and then removes your worktree, so the message that told you
says which of two endings you want:

- **throwaway work**: plain `chasm worktree merge`; the worktree goes away
  with the merge;
- **a standing worktree**, such as one for small fixes: `chasm worktree merge
  --keep`; the worktree stays for the next task.

If it says neither, use `--keep`: it is the one you can't undo by mistake.

`<base>` is the branch your worktree was created from, usually `main`; the
message names it when it isn't.

1. Commit everything. `chasm worktree merge` refuses uncommitted changes.
2. Rebase onto the base, so your branch sits on top of its latest commits:

   ```sh
   git rebase <base>
   ```

   `chasm worktree rebase` does the same onto the base recorded for the
   worktree. On a conflict, resolve it, `git add` the files and `git rebase
   --continue`.
3. Run the project's checks (its `just check`, test script or the like) on
   the rebased branch, and fix what fails.
4. Look at what the branch changes against the base:

   ```sh
   git diff <base>...HEAD --stat
   ```

   Every file listed must be one you meant to change. A file you never
   touched, or a change that undoes someone else's, means your branch was
   built on a stale base: rebase again, or drop that change, before going on.
5. Merge, by the ending you were told:

   ```sh
   chasm worktree merge                # throwaway: merge, then remove yourself
   chasm worktree merge --keep         # standing: merge and keep the worktree
   ```

   Add `--into <base>` when the message named a base other than the branch
   you were created from. It runs the project's `pre_merge` hooks first, then
   fast-forwards the base to your branch. If it stops because the base gained
   commits meanwhile, go back to step 2: rebase, run the checks and look at
   the diff stat again, then merge. `--rebase` would land the rebased branch
   without those checks.
6. With `--keep`, report what was merged, then stop.

Without `--keep`, the removal ends you. It removes the worktree, keeping a
snapshot for 30 days and deleting the branch (`--keep-branch` keeps it), and
it stops you and closes your terminals: nothing after it runs, so do
everything else first, and don't expect to report afterwards. Your
coordinator sees you gone.

- Don't pass `--no-verify` unless you were told to.
- If a step fails and you can't fix it, say which and why, and leave the
  branch as it is.
