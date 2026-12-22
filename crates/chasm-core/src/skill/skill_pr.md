# Open a pull request for the current Chasm worktree

When the user invokes `/pr`, publish the current branch as a GitHub pull
request. Text after `/pr` is guidance for the title, body or target, such
as `--draft`, a base branch or what to stress. Creating the pull request
and pushing are visible to others, so the user confirms both first.

1. Find the current worktree by path in the list below. Read its branch
   and base. If HEAD is detached, or the branch is the project's main
   branch or its own base, stop before staging or committing anything
   and report its state.

   ```sh
   chasm worktree list --json
   ```
2. If the branch already has a pull request, don't create another. Run
   `gh pr view --json url,state`. For an open one, commit as in step 3,
   ask the user before pushing new commits to its branch, and report its
   URL.
3. Check `git status --porcelain`. If there are changes, stage them with
   `git add -A`, then unstage files that look accidental (build output,
   secrets, scratch files) and say which. Review the staged diff and
   commit using the project's commit conventions.
4. Choose where to push and where to open the pull request.

   - Push to the branch's upstream remote if it has one.
   - Otherwise push to `origin`. When `origin` and another remote such
     as `upstream` both exist and `origin` is a fork of it (compare
     `gh repo view origin-owner/repo --json parent`), push to the fork
     and open the pull request against the parent repository with
     `--repo <owner/repo> --head <fork-owner>:<branch>`. A default set
     with `gh repo set-default` wins over this guess.
   - Target the worktree's base branch if the target repository has it,
     else the repository's default branch. A base named in the
     invocation wins.
   - If the choice is still unclear, ask the user.
5. Write the title and body from the branch's commits since the base
   (`git log --reverse <base>..HEAD` and the diff). The title is one line
   in the project's commit style. The body says what changed and why,
   for a reviewer, with how it was tested when the commits say. If the
   repository has a pull request template (`.github/pull_request_template.md`,
   `.github/PULL_REQUEST_TEMPLATE.md`, `docs/` or the root, or a
   `.github/PULL_REQUEST_TEMPLATE/` directory), fill in its sections
   instead of writing a free-form body. Follow the project's own rules
   for pull request descriptions if it has any.
6. Show the user the remote and branch you will push, the target
   repository and base, the title and the full body. Ask them to confirm
   or edit, and wait for their answer. Don't push or create anything
   before they confirm.
7. After they confirm, push with `git push -u <remote> <branch>` and
   create the pull request with `gh pr create --title <title> --body-file
   <file>` plus `--repo`, `--base`, `--head` and `--draft` as chosen.
   Pass the body through a file to keep its formatting. If the push is
   rejected, report why; don't force-push unless the user agrees.
8. Report the pull request's URL. Offer to watch its CI, and if the
   user wants that, run:

   ```sh
   chasm agent ci watch --head <full-sha-just-pushed> --success
   ```

   Handle the signup result at once, including any failures, then yield.
   Chasm wakes you when a check fails or all are green.
