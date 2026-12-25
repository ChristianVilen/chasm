# shellcheck shell=bash
# shared_features [CARGO_ARG]...: sets `shared` to the arguments that select
# chasm-check-features too, if the given ones select packages and none of them
# is a GPUI crate. scripts/nextest.py does the same; that crate's Cargo.toml
# says why.
shared_features() {
  local gpui arg package next='' selects=''
  gpui=$(<"$(dirname "${BASH_SOURCE[0]}")/gpui-packages")
  shared=()
  for arg in "$@"; do
    package=
    if [[ -n $next ]]; then
      package=$arg next=
    else
      case $arg in
        --) break ;;
        -p | --package) next=1 ;;
        --package=*) package=${arg#*=} ;;
        -p*) package=${arg#-p} ;;
      esac
    fi
    [[ -n $package ]] || continue
    selects=1
    [[ $package != chasm-check-features ]] || return 0
    ! grep -qxF -- "$package" <<<"$gpui" || return 0
  done
  # shellcheck disable=SC2034 # for the caller
  [[ -z $selects ]] || shared=(-p chasm-check-features)
}
