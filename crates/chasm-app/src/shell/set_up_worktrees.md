Set up this project's worktrees in Chasm.

A new worktree has only the files in git. Ignored files such as `.env.local` and installed dependencies have to come from `.chasm.yaml` in the project's root. Write that file, or improve the one that is there and keep what it already does.

`.env` files hold secrets. Go by their names only. Never open, print, search or diff them, and don't run commands that show their values. To check a copy, use `cmp -s`, which prints nothing.

1. Read the format: `chasm docs 'configuration#project-configuration-chasmyaml'` and `chasm docs 'worktrees#reusing-installed-dependencies-and-build-output'`.
2. Look at the project. Find the ignored files it needs to run (`git status --short --ignored` lists names) and how its dependencies are installed.
3. Write `.chasm.yaml` with only what a new worktree needs to run: `files` for the ignored files, `post_create` hooks for the dependencies. Leave out panes, merge checks and other settings I didn't ask for.
4. Run `chasm config show --project`. It fails if the file has a mistake, and names the file beside each setting it takes from it.
5. Create a test worktree with `chasm worktree add <new branch> --no-agent`. Check in it that the ignored files are there and that the project builds, starts or passes its tests. If something is missing, fix `.chasm.yaml` and try again in a new test worktree.
6. Remove each test worktree you made, and only those, with `chasm worktree remove <branch>`. That deletes its branch too. It refuses at first because of the copied files, which its snapshot leaves out; add `-f` once you know that nothing else is there.
7. Show me the final `.chasm.yaml`, why each part is there, and what you checked.

Don't commit anything, including `.chasm.yaml`, unless I ask.
