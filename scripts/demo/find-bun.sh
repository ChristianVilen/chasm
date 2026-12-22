# shellcheck shell=bash
# Sets `bun` to the Bun that runs the code here, or ends the script that
# sources this. A hook's PATH may lack it.
bun="$(command -v bun || true)"
if [[ -z "$bun" ]]; then
  for bun in "${BUN_INSTALL:-${HOME:-}/.bun}/bin/bun" "${HOME:-}/.bun/bin/bun" "${HOME:-}/.local/bin/bun" \
    /opt/homebrew/bin/bun /usr/local/bin/bun ""; do
    [[ ! -x "$bun" ]] || break
  done
fi
[[ -n "$bun" ]] || {
  echo "${0##*/}: needs Bun, which isn't on PATH or in ~/.bun/bin; install it from https://bun.sh" >&2
  exit 127
}
