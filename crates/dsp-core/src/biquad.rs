// SPDX-License-Identifier: AGPL-3.0-only
//! RBJ "Audio EQ Cookbook" biquads in transposed direct form II.

use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FilterKind {
    LowPass,
    HighPass,
    Peak {
        gain_db: f32,
    },
    LowShelf {
        gain_db: f32,
    },
    HighShelf {
        gain_db: f32,
    },
    Notch,
    /// Band-pass with 0 dB peak gain.
    BandPass,
}

/// Normalized biquad coefficients (`a0 == 1`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coeffs {
    pub b0: f32,
    pub b1: f32,
    pub b2: f32,
    pub a1: f32,
    pub a2: f32,
}

impl Coeffs {
    pub const IDENTITY: Coeffs = Coeffs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Design a filter. `freq_hz` is clamped below Nyquist; `q` must be > 0.
    pub fn design(kind: FilterKind, freq_hz: f32, q: f32, sample_rate: f32) -> Self {
        let f = freq_hz.clamp(1.0, sample_rate * 0.499);
        let q = q.max(1e-3);
        let w0 = 2.0 * PI * f / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let (b0, b1, b2, a0, a1, a2) = match kind {
            FilterKind::LowPass => {
                let b1 = 1.0 - cos;
                (b1 / 2.0, b1, b1 / 2.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha)
            }
            FilterKind::HighPass => {
                let b1 = -(1.0 + cos);
                (
                    -b1 / 2.0,
                    b1,
                    -b1 / 2.0,
                    1.0 + alpha,
                    -2.0 * cos,
                    1.0 - alpha,
                )
            }
            FilterKind::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            FilterKind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            FilterKind::Peak { gain_db } => {
                let a = 10f32.powf(gain_db / 40.0);
                (
                    1.0 + alpha * a,
                    -2.0 * cos,
                    1.0 - alpha * a,
                    1.0 + alpha / a,
                    -2.0 * cos,
                    1.0 - alpha / a,
                )
            }
            FilterKind::LowShelf { gain_db } => {
                let a = 10f32.powf(gain_db / 40.0);
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos + sq),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                    a * ((a + 1.0) - (a - 1.0) * cos - sq),
                    (a + 1.0) + (a - 1.0) * cos + sq,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                    (a + 1.0) + (a - 1.0) * cos - sq,
                )
            }
            FilterKind::HighShelf { gain_db } => {
                let a = 10f32.powf(gain_db / 40.0);
                let sq = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos + sq),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                    a * ((a + 1.0) + (a - 1.0) * cos - sq),
                    (a + 1.0) - (a - 1.0) * cos + sq,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos),
                    (a + 1.0) - (a - 1.0) * cos - sq,
                )
            }
        };
        Coeffs {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// Magnitude response in dB at `freq_hz`.
    pub fn magnitude_db(&self, freq_hz: f32, sample_rate: f32) -> f32 {
        let w = 2.0 * PI * freq_hz / sample_rate;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        let num = nr * nr + ni * ni;
        let den = dr * dr + di * di;
        10.0 * (num / den).max(1e-30).log10()
    }
}

/// One biquad section with state.
#[derive(Debug, Clone, Copy)]
pub struct Biquad {
    pub coeffs: Coeffs,
    z1: f32,
    z2: f32,
}

impl Default for Biquad {
    fn default() -> Self {
        Self::new(Coeffs::IDENTITY)
    }
}

impl Biquad {
    pub const fn new(coeffs: Coeffs) -> Self {
        Self {
            coeffs,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn design(kind: FilterKind, freq_hz: f32, q: f32, sample_rate: f32) -> Self {
        Self::new(Coeffs::design(kind, freq_hz, q, sample_rate))
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        let c = &self.coeffs;
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    pub fn process(&mut self, block: &mut [f32]) {
        for s in block {
            *s = self.tick(*s);
        }
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Butterworth Q for a single 2nd-order section.
pub const BUTTERWORTH_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    #[test]
    fn lowpass_passes_low_and_cuts_high() {
        let c = Coeffs::design(FilterKind::LowPass, 1000.0, BUTTERWORTH_Q, SR);
        assert!(c.magnitude_db(20.0, SR).abs() < 0.1);
        assert!((c.magnitude_db(1000.0, SR) + 3.01).abs() < 0.1);
        assert!(c.magnitude_db(10_000.0, SR) < -35.0);
    }

    #[test]
    fn bandpass_peaks_at_zero_db() {
        let c = Coeffs::design(FilterKind::BandPass, 1000.0, 2.0, SR);
        assert!(c.magnitude_db(1000.0, SR).abs() < 0.05);
        assert!(c.magnitude_db(100.0, SR) < -15.0);
    }

    #[test]
    fn peak_has_requested_gain() {
        for g in [-12.0, -3.0, 6.0, 12.0] {
            let c = Coeffs::design(FilterKind::Peak { gain_db: g }, 2000.0, 1.0, SR);
            assert!((c.magnitude_db(2000.0, SR) - g).abs() < 0.05, "gain {g}");
            assert!(c.magnitude_db(20.0, SR).abs() < 0.1);
        }
    }

    #[test]
    fn shelves_reach_their_gain() {
        let lo = Coeffs::design(
            FilterKind::LowShelf { gain_db: 6.0 },
            200.0,
            BUTTERWORTH_Q,
            SR,
        );
        assert!((lo.magnitude_db(20.0, SR) - 6.0).abs() < 0.2);
        assert!(lo.magnitude_db(10_000.0, SR).abs() < 0.2);
        let hi = Coeffs::design(
            FilterKind::HighShelf { gain_db: -6.0 },
            4000.0,
            BUTTERWORTH_Q,
            SR,
        );
        assert!((hi.magnitude_db(20_000.0, SR) + 6.0).abs() < 0.3);
        assert!(hi.magnitude_db(50.0, SR).abs() < 0.1);
    }

    #[test]
    fn time_domain_matches_magnitude() {
        let mut f = Biquad::design(FilterKind::Peak { gain_db: 9.0 }, 1000.0, 2.0, SR);
        let n = 48_000;
        let mut peak = 0.0f32;
        for i in 0..n {
            let x = (2.0 * PI * 1000.0 * i as f32 / SR).sin();
            let y = f.tick(x);
            if i > n / 2 {
                peak = peak.max(y.abs());
            }
        }
        let db = 20.0 * peak.log10();
        assert!((db - 9.0).abs() < 0.1, "{db}");
    }
}
