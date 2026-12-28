# shellcheck shell=bash
# frontend_threads: on the Linux worker, has rustc check each crate on eight
# threads. After a rebase that halves the time of the gate's compiles, for up
# to 1.5 GB more memory at chasm-app's peak.
#
# The flag is unstable, so stable rustc takes it only with RUSTC_BOOTSTRAP,
# which also lets build scripts choose nightly code. CI and releases, whose
# results count for users, therefore build without it.
#
# Every script that builds in a check's target directory on the worker needs
# this: other flags would rebuild all of it.
frontend_threads() {
  [[ ${RROUTE_SIDE-} == remote ]] || return 0
  export RUSTC_BOOTSTRAP=1 RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-Zthreads=8"
}
