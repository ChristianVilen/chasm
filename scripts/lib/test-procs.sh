# shellcheck shell=bash
# Shared process-selection and teardown helpers for scripts/upgrade-test and
# scripts/update-test. Source after defining `die`, then call:
#   test_procs_init LABEL PREFIX MAX_OURS
# Callers maintain `work` (validated by check_work) and `pids` (array of
# recorded child PIDs).

test_procs_label=""
test_procs_prefix=""
test_procs_max=0
test_procs_tmp_root=""
test_procs_uid=""
pids=()

# Configures the helper for a test script:
#   $1: script label for error messages (e.g. upgrade-test)
#   $2: mktemp directory prefix under /tmp (e.g. chasm-upgrade)
#   $3: maximum matching processes before refusing to signal any
test_procs_init() {
  (($# == 3)) || die "test_procs_init expects 3 arguments (label, prefix, max_ours)"
  test_procs_label=$1
  test_procs_prefix=$2
  test_procs_max=$3
  test_procs_tmp_root="$(CDPATH='' cd /tmp && pwd -P)"
  test_procs_uid="$(id -u)"
  [[ -n "$test_procs_label" ]] ||
    die "empty script label"
  [[ "$test_procs_prefix" =~ ^[a-z0-9-]+$ ]] ||
    die "invalid work prefix: $test_procs_prefix"
  [[ "$test_procs_max" =~ ^[1-9][0-9]*$ ]] ||
    die "invalid max_ours: $test_procs_max"
}

# Fails unless $1 is a directory name mktemp gave this test, the only
# needle process selection accepts.
check_work() {
  local base pattern
  [[ -n "$test_procs_prefix" && "$1" == "$test_procs_tmp_root"/* ]] || return 1
  base="${1#"$test_procs_tmp_root"/}"
  pattern="^${test_procs_prefix}\\.[A-Za-z0-9]{6}$"
  [[ "$base" != */* && "$base" =~ $pattern ]]
}

# PIDs of the test's processes still running: the recorded ones whose
# command still names $work/, and any of this user's processes whose
# command starts with $work/ (chasmd, apps, shims, fake-claude and
# helpers run from there). Never this script or its parent.
ours() {
  local needle="${work-}/" pid cmd table
  check_work "${work-}" || return 1
  table="$(ps -x -U "$test_procs_uid" -o pid=,command=)" || return 1
  while read -r pid cmd; do
    [[ "$pid" == "$$" || "$pid" == "$PPID" ]] && continue
    if [[ "$cmd" == "$needle"* ]]; then
      echo "$pid"
    elif ((${#pids[@]})) && [[ " ${pids[*]} " == *" $pid "* && "$cmd" == *"$needle"* ]]; then
      echo "$pid"
    fi
  done <<<"$table"
  return 0
}

# Prints the test's processes, one PID per line; fails, printing none, if
# ps fails or more than $test_procs_max match, which only a selection bug
# would give.
select_ours() {
  local list count
  list="$(ours)" || return 1
  [[ -n "$list" ]] || return 0
  count="$(wc -l <<<"$list" | tr -d ' ')"
  if ((count > test_procs_max)); then
    echo "${test_procs_label}: ${count} processes match; refusing to signal any" >&2
    return 1
  fi
  echo "$list"
}

# Sends signal $1 to the test's processes.
signal_ours() {
  local pid list
  list="$(select_ours)" || return 1
  for pid in $list; do
    kill "$1" "$pid" 2>/dev/null || true
  done
  return 0
}

# Implements `--dry-run-cleanup DIR`: prints what cleanup would signal and
# returns 0 (caller exits).
dry_run_cleanup() {
  local dir=$1 selected pid
  [[ -d "$dir" ]] || die "not a directory: $dir"
  work="$(CDPATH='' cd -- "$dir" && pwd -P)"
  check_work "$work" || die "not a /tmp/${test_procs_prefix}.XXXXXX directory: $work"
  selected="$(select_ours)" || return 1
  for pid in $selected; do
    echo "would signal $pid: $(ps -o command= -p "$pid")"
  done
}

# Stops the test's processes with TERM, waits $1 seconds, then KILL, waits
# $2 seconds, and returns 0 iff none remain.
reap_ours() {
  local term_wait=${1:-0.5} kill_wait=${2:-0.2} remaining
  remaining="$(select_ours)" || return 1
  [[ -n "$remaining" ]] || return 0
  signal_ours -TERM || return 1
  sleep "$term_wait"
  remaining="$(select_ours)" || return 1
  [[ -n "$remaining" ]] || return 0
  signal_ours -KILL || return 1
  sleep "$kill_wait"
  remaining="$(select_ours)" || return 1
  [[ -z "$remaining" ]]
}
