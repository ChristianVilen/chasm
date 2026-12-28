# shellcheck shell=bash
# Sourced by scripts/install: a copy of a checkout to build from, which a
# merge into the checkout during the build doesn't change.

# Brings the checkout at $1 (an absolute path) into its copy and sets
# `fixed_copy` to the copy's path and `fixed_copy_time` to the commit time of
# its HEAD. The copy has the checkout's files as they are, uncommitted and
# untracked ones too, but not the ignored ones.
#
# The copy lives in the checkout's git directory, so each checkout has its
# own, which goes when the checkout goes, and git doesn't know it as a
# worktree. It stays between builds: only files that differ are written, so
# Cargo rebuilds only what changed. Anything else in it is put right, apart
# from its target directory.
#
# File descriptor 9 holds the copy's lock until the caller closes it. Start
# what may outlive the build with `9>&-`.
take_fixed_copy() {
  local root=$1 git_dir dir objects head tree try
  git_dir="$(git -C "$root" rev-parse --absolute-git-dir)" || return
  dir="$git_dir/chasm-install"
  objects="$(cd "$root" && cd "$(git rev-parse --git-path objects)" && pwd)" || return
  mkdir -p "$dir/src" || return

  exec 9>>"$dir/lock"
  # macOS has no flock command. The lock belongs to the open file, so it
  # outlasts perl.
  perl -e 'use Fcntl ":flock"; open(my $f, ">&=", 9) or die $!;
    exit if flock($f, LOCK_EX | LOCK_NB);
    print STDERR "waiting for another install from this checkout\n";
    flock($f, LOCK_EX) or die $!;' || return
  # Left by an interrupted run.
  rm -rf "$dir/objects" "$dir"/*.lock

  # Git holds index.lock while it updates a checkout's files, then replaces
  # the index and moves HEAD. A scan during which none of that happened saw
  # one state of the checkout. It uses its own index and object directory,
  # so it writes nothing to the repository.
  for ((try = 1; ; try++)); do
    if [[ ! -e "$git_dir/index.lock" ]] &&
      head="$(git -C "$root" rev-parse HEAD)" &&
      cp "$git_dir/index" "$dir/before" && cp "$dir/before" "$dir/scan" &&
      mkdir -p "$dir/objects" &&
      tree="$(
        export GIT_INDEX_FILE="$dir/scan" GIT_OBJECT_DIRECTORY="$dir/objects" \
          GIT_ALTERNATE_OBJECT_DIRECTORIES="$objects"
        git -C "$root" add -A && git -C "$root" write-tree
      )" &&
      [[ ! -e "$git_dir/index.lock" ]] &&
      cmp -s "$dir/before" "$git_dir/index" &&
      [[ "$(git -C "$root" rev-parse HEAD)" == "$head" ]]; then
      break
    fi
    if ((try == 60)); then
      echo "$root keeps changing, or a git command left $git_dir/index.lock behind" >&2
      return 1
    fi
    sleep 1
  done

  # The index of the copy tells which of its files differ from the tree.
  local copy_git=(env GIT_INDEX_FILE="$dir/index" GIT_OBJECT_DIRECTORY="$dir/objects"
    GIT_ALTERNATE_OBJECT_DIRECTORIES="$objects"
    git -C "$dir/src" --git-dir="$git_dir" --work-tree="$dir/src")
  if ! "${copy_git[@]}" read-tree --reset -u "$tree" 2>/dev/null; then
    rm -f "$dir/index"
    "${copy_git[@]}" read-tree --reset -u "$tree" || return
  fi
  "${copy_git[@]}" clean -ffdxq -e /target || return
  rm -rf "$dir/objects" "$dir/before" "$dir/scan"

  git -C "$root" log -1 --format=%ct "$head" >"$dir/time" || return
  find_fixed_copy "$root"
}

# Sets the same variables from the copy as it was last taken, if it was.
find_fixed_copy() {
  local dir
  dir="$(git -C "$1" rev-parse --absolute-git-dir)/chasm-install" || return
  # shellcheck disable=SC2034 # read by the caller
  fixed_copy="$dir/src" fixed_copy_time="$(cat "$dir/time" 2>/dev/null || true)"
}
