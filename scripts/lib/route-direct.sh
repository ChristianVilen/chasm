# shellcheck shell=bash
# Sourced by the check scripts that agents call directly.
#
# route_direct SCRIPT [ARG]...: on macOS, replaces the calling scripts/SCRIPT
# with the rroute.toml route of the same name, which runs it on the Linux
# worker. Returns where SCRIPT should run on this machine: on Linux, inside a
# route, with RROUTE=0, or outside SCRIPT's checkout.
route_direct() {
  local script=$1 root
  shift
  [[ $(uname -s) == Darwin && -z ${RROUTE_SIDE-} && ${RROUTE-} != 0 ]] || return 0
  root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
  if [[ $(git rev-parse --show-toplevel 2>/dev/null) == "$root" ]]; then
    exec "$root/scripts/route-check" run "$script" -- "$@"
  fi
  if [[ ${RROUTE-} == 1 ]]; then
    echo "$script: remote execution requires a directory in $root" >&2
    exit 1
  fi
  echo "$script: the current directory is not in $root; running on this machine" >&2
}
