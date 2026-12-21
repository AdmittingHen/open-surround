// SPDX-License-Identifier: AGPL-3.0-only
//! Period and buffer arithmetic for the Windows low-latency output (kept
//! apart from the Windows calls so it is tested everywhere).

/// Frames to write so that `queued` (already in the device buffer) reaches
/// `target`, within the `free` space.
pub fn fill_up_to(queued: usize, free: usize, target: usize) -> usize {
    target.saturating_sub(queued).min(free)
}

/// How full to keep Windows' buffer: one period plus some slack for our
/// thread to wake up — two blocks, or a second period if that is less.
pub fn fill_target(period: usize, block: usize) -> usize {
    (2 * period).min(period + 2 * block)
}

/// Pick the period: the smallest the device allows that is a whole number
/// of its fundamental steps and not below one engine block (smaller would
/// only add wake-ups). `None` if it is no shorter than the default.
pub fn choose_period(min: u32, fundamental: u32, default: u32, block: u32) -> Option<u32> {
    let step = fundamental.max(1);
    let want = min.max(block);
    let period = want.div_ceil(step) * step;
    (period >= min && period < default).then_some(period)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_buffer_target() {
        // 10 ms periods: 480 + 256 (15 ms), not 960 (20 ms).
        assert_eq!(fill_target(480, 128), 736);
        // 2.67 ms periods: two periods (256) is less than 128 + 256.
        assert_eq!(fill_target(128, 128), 256);
    }

    #[test]
    fn windows_buffer_holds_about_two_periods() {
        // Empty 1024-frame buffer, 128-frame period: fill 256, not 1024.
        assert_eq!(fill_up_to(0, 1024, 256), 256);
        // One period left: top up one.
        assert_eq!(fill_up_to(128, 896, 256), 128);
        // Already enough.
        assert_eq!(fill_up_to(300, 724, 256), 0);
        // Less free than wanted.
        assert_eq!(fill_up_to(0, 100, 256), 100);
    }

    #[test]
    fn periods_are_whole_steps_and_shorter_than_the_default() {
        // A typical Windows class driver at 48 kHz: 128..480 in steps of 16.
        assert_eq!(choose_period(128, 16, 480, 128), Some(128));
        // Steps of 48 (1 ms): the first step at or above one block.
        assert_eq!(choose_period(48, 48, 480, 128), Some(144));
        // A driver with no shorter period.
        assert_eq!(choose_period(480, 480, 480, 128), None);
        // Bigger engine blocks than the minimum.
        assert_eq!(choose_period(128, 16, 480, 256), Some(256));
    }
}
