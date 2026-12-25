// SPDX-License-Identifier: AGPL-3.0-only
//! Level per frequency band, for the info view's before/after picture.

use realfft::RealFftPlanner;

/// FFT length (85 ms at 48 kHz: steady enough to read, quick to follow).
pub const FFT: usize = 4096;
/// Bands shown, spaced evenly in pitch from `LOW_HZ` to `HIGH_HZ`.
pub const BANDS: usize = 56;
pub const LOW_HZ: f32 = 30.0;
pub const HIGH_HZ: f32 = 18_000.0;
/// Bottom of the picture (dBFS).
pub const FLOOR_DB: f32 = -90.0;

/// Centre frequency of band `i`.
#[cfg(test)]
pub fn band_hz(i: usize) -> f32 {
    LOW_HZ * (HIGH_HZ / LOW_HZ).powf((i as f32 + 0.5) / BANDS as f32)
}

/// Where `hz` sits across the picture, 0..1.
pub fn position(hz: f32) -> f32 {
    ((hz / LOW_HZ).ln() / (HIGH_HZ / LOW_HZ).ln()).clamp(0.0, 1.0)
}

/// Band levels (dBFS, sine-peak scale) of the last `FFT` samples.
pub fn bands(samples: &[f32], rate: f32) -> Vec<f32> {
    let n = FFT.min(samples.len());
    if n < 64 {
        return vec![FLOOR_DB; BANDS];
    }
    let x = &samples[samples.len() - n..];
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n);
    let mut buf: Vec<f32> = x
        .iter()
        .enumerate()
        .map(|(i, v)| v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()))
        .collect();
    let mut spec = fft.make_output_vec();
    if fft.process(&mut buf, &mut spec).is_err() {
        return vec![FLOOR_DB; BANDS];
    }
    // Hann window: amplitude sum n/2.
    let norm = 2.0 / (n as f32 * 0.5);
    let bin_hz = rate / n as f32;
    (0..BANDS)
        .map(|i| {
            let lo = LOW_HZ * (HIGH_HZ / LOW_HZ).powf(i as f32 / BANDS as f32);
            let hi = LOW_HZ * (HIGH_HZ / LOW_HZ).powf((i + 1) as f32 / BANDS as f32);
            let (a, b) = (
                (lo / bin_hz).floor() as usize,
                (hi / bin_hz).ceil() as usize,
            );
            let b = b.clamp(a + 1, spec.len());
            // Strongest bin in the band (a tone reads at its level).
            let peak = spec[a.min(spec.len() - 1)..b]
                .iter()
                .map(|c| c.norm() * norm)
                .fold(0.0f32, f32::max);
            (20.0 * peak.max(1e-9).log10()).max(FLOOR_DB)
        })
        .collect()
}

/// Glide shown levels toward new ones: up quickly, down slowly (easy to
/// read, like a level meter).
pub fn smooth(shown: &mut Vec<f32>, new: &[f32]) {
    if shown.len() != new.len() {
        *shown = new.to_vec();
        return;
    }
    for (s, n) in shown.iter_mut().zip(new) {
        *s = if n > s {
            *s + (n - *s) * 0.6
        } else {
            *s + (n - *s) * 0.2
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_shows_in_its_band_at_its_level() {
        let rate = 48_000.0;
        let x: Vec<f32> = (0..FFT)
            .map(|i| 0.5 * (std::f32::consts::TAU * 1000.0 * i as f32 / rate).sin())
            .collect();
        let b = bands(&x, rate);
        let k = (0..BANDS)
            .min_by(|&a, &c| {
                (band_hz(a) - 1000.0)
                    .abs()
                    .total_cmp(&(band_hz(c) - 1000.0).abs())
            })
            .unwrap();
        let want = 20.0 * 0.5f32.log10();
        assert!((b[k] - want).abs() < 1.5, "{} vs {want}", b[k]);
        assert!(b[2] < want - 40.0, "far bands quiet: {}", b[2]);
    }
}
