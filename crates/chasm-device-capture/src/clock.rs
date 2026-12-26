//! The capture clock.

/// Nanoseconds on macOS's continuous clock (`mach_continuous_time`), which
/// every process shares, never jumps, and runs on while the Mac sleeps.
pub fn now_ns() -> u64 {
    // SAFETY: no preconditions.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_MONOTONIC_RAW) }
}

unsafe extern "C" {
    fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
}
