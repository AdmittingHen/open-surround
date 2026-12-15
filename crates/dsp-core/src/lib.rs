// SPDX-License-Identifier: AGPL-3.0-only
//! Platform-independent DSP building blocks for Open Surround.
//!
//! Everything here must be real-time safe: no allocation, locking or
//! blocking inside per-sample or per-block processing functions.

pub mod biquad;
pub mod conv;
pub mod delay;
pub mod limiter;

pub use realfft::num_complex::Complex32;

/// Number of channels the Open Surround device always delivers (7.1.4).
pub const DEVICE_CHANNELS: usize = 12;

/// Mean-square energy of a block of samples. Returns 0.0 for an empty block.
#[inline]
pub fn mean_square(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum / samples.len() as f64) as f32
}

/// Convert a mean-square value to dBFS (RMS). Silence maps to `f32::NEG_INFINITY`.
#[inline]
pub fn mean_square_to_dbfs(ms: f32) -> f32 {
    if ms <= 0.0 {
        f32::NEG_INFINITY
    } else {
        10.0 * ms.log10()
    }
}

/// Convert dBFS to a linear mean-square threshold.
#[inline]
pub fn dbfs_to_mean_square(db: f32) -> f32 {
    10f32.powf(db / 10.0)
}

/// Convert decibels to a linear amplitude factor.
#[inline]
pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Convert a linear amplitude factor to decibels.
#[inline]
pub fn gain_to_db(gain: f32) -> f32 {
    20.0 * gain.max(1e-12).log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_scale_square_wave_is_zero_dbfs() {
        let block = [1.0f32, -1.0, 1.0, -1.0];
        let db = mean_square_to_dbfs(mean_square(&block));
        assert!(db.abs() < 1e-5, "got {db}");
    }

    #[test]
    fn silence_is_negative_infinity() {
        assert_eq!(
            mean_square_to_dbfs(mean_square(&[0.0; 64])),
            f32::NEG_INFINITY
        );
        assert_eq!(mean_square(&[]), 0.0);
    }

    #[test]
    fn db_round_trip() {
        for db in [-80.0f32, -60.0, -20.0, 0.0] {
            let back = mean_square_to_dbfs(dbfs_to_mean_square(db));
            assert!((back - db).abs() < 1e-3, "{db} -> {back}");
        }
    }
}
