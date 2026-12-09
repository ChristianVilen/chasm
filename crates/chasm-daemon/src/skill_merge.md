# Merging your branch

Follow these steps when you were told to merge your work. `<base>` is the
branch your worktree was created from, usually `main`; the coordinator's
message names it when it isn't.

1. Commit everything. `chasm worktree merge` refuses uncommitted changes.
2. Rebase onto the base, so your branch sits on top of its latest commits:

   ```sh
   git rebase <base>
   ```

   On a conflict, resolve it, `git add` the files and `git rebase --continue`.
3. Run the project's checks (its `just check`, test script or the like) on
   the rebased branch, and fix what fails.
4. Look at what the branch changes against the base:

   ```sh
   git diff <base>...HEAD --stat
   ```

   Every file listed must be one you meant to change. A file you never
   touched, or a change that undoes someone else's, means your branch was
   built on a stale base: rebase again, or drop that change, before going on.
5. Merge:

   ```sh
   chasm worktree merge --into <base>
   ```

   It runs the project's `pre_merge` hooks first, then fast-forwards `<base>`
   to your branch. If it stops because `<base>` gained commits meanwhile, go
   back to step 2: rebase, run the checks and look at the diff stat again,
   then merge. `--rebase` would land the rebased branch without those checks.
6. Report what was merged, then stop.

- Don't pass `--remove`. It removes the worktree you are running in, which
  stops you and your terminals. Removing it is the coordinator's job, from
  outside the worktree.
- Don't pass `--no-verify` unless you were told to.
- If a step fails and you can't fix it, say which and why, and leave the
  branch as it is.
