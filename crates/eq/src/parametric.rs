// SPDX-License-Identifier: AGPL-3.0-only
//! Parametric EQ (plan 8.2): unlimited slots, each with up to
//! [`MAX_BANDS`](crate::MAX_BANDS) bands.

use dsp_core::biquad::{Biquad, Coeffs, FilterKind};
use serde::{Deserialize, Serialize};

use crate::{MAX_BANDS, MAX_CHANNELS};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BandType {
    Peak,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    Notch,
}

impl BandType {
    pub const ALL: [BandType; 6] = [
        BandType::Peak,
        BandType::LowShelf,
        BandType::HighShelf,
        BandType::LowPass,
        BandType::HighPass,
        BandType::Notch,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            BandType::Peak => "Peak",
            BandType::LowShelf => "Low shelf",
            BandType::HighShelf => "High shelf",
            BandType::LowPass => "Low-pass",
            BandType::HighPass => "High-pass",
            BandType::Notch => "Notch",
        }
    }

    /// Whether the gain control applies.
    pub const fn has_gain(self) -> bool {
        matches!(
            self,
            BandType::Peak | BandType::LowShelf | BandType::HighShelf
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Band {
    #[serde(rename = "type")]
    pub kind: BandType,
    pub freq_hz: f32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_q")]
    pub q: f32,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_q() -> f32 {
    std::f32::consts::FRAC_1_SQRT_2
}

fn default_true() -> bool {
    true
}

impl Band {
    pub fn new(kind: BandType, freq_hz: f32, gain_db: f32, q: f32) -> Self {
        Self {
            kind,
            freq_hz,
            gain_db,
            q,
            enabled: true,
        }
    }

    /// Clamp into safe ranges (imports are never trusted).
    pub fn clamped(mut self) -> Self {
        self.freq_hz = finite_or(self.freq_hz, 1000.0).clamp(10.0, 24_000.0);
        self.gain_db = finite_or(self.gain_db, 0.0).clamp(-24.0, 24.0);
        self.q = finite_or(self.q, default_q()).clamp(0.05, 20.0);
        self
    }

    pub fn coeffs(&self, sample_rate: f32) -> Coeffs {
        if !self.enabled {
            return Coeffs::IDENTITY;
        }
        let kind = match self.kind {
            BandType::Peak => FilterKind::Peak {
                gain_db: self.gain_db,
            },
            BandType::LowShelf => FilterKind::LowShelf {
                gain_db: self.gain_db,
            },
            BandType::HighShelf => FilterKind::HighShelf {
                gain_db: self.gain_db,
            },
            BandType::LowPass => FilterKind::LowPass,
            BandType::HighPass => FilterKind::HighPass,
            BandType::Notch => FilterKind::Notch,
        };
        if self.freq_hz >= sample_rate * 0.499 {
            // Above Nyquist at this rate: shelves/peaks do nothing audible,
            // low-pass is transparent, high-pass removes everything — treat
            // all as bypass rather than designing an unstable filter.
            return Coeffs::IDENTITY;
        }
        Coeffs::design(kind, self.freq_hz, self.q, sample_rate)
    }
}

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

/// One EQ (a user slot or a headphone correction).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ParametricEq {
    #[serde(default)]
    pub preamp_db: f32,
    #[serde(default)]
    pub bands: Vec<Band>,
}

impl ParametricEq {
    pub fn clamped(mut self) -> Self {
        self.preamp_db = finite_or(self.preamp_db, 0.0).clamp(-30.0, 12.0);
        self.bands.truncate(MAX_BANDS);
        self.bands = self.bands.into_iter().map(Band::clamped).collect();
        self
    }

    /// Combined magnitude response (dB) at `freq_hz`, preamp included —
    /// drives the response graph in the EQ editor.
    pub fn response_db(&self, freq_hz: f32, sample_rate: f32) -> f32 {
        self.preamp_db
            + self
                .bands
                .iter()
                .map(|b| b.coeffs(sample_rate).magnitude_db(freq_hz, sample_rate))
                .sum::<f32>()
    }

    /// Highest point of the response (dB) between 20 Hz and 20 kHz — used to
    /// suggest a preamp that avoids clipping.
    pub fn peak_gain_db(&self, sample_rate: f32) -> f32 {
        (0..200)
            .map(|i| 20.0 * 1000f32.powf(i as f32 / 199.0))
            .filter(|f| *f < sample_rate * 0.49)
            .map(|f| self.response_db(f, sample_rate))
            .fold(f32::NEG_INFINITY, f32::max)
    }
}

/// Runs a [`ParametricEq`] on up to [`MAX_CHANNELS`] interleaved channels.
#[derive(Debug, Clone)]
pub struct EqProcessor {
    sample_rate: f32,
    channels: usize,
    bands: usize,
    preamp: f32,
    /// `filters[band * MAX_CHANNELS + channel]`
    filters: Vec<Biquad>,
}

impl EqProcessor {
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        assert!((1..=MAX_CHANNELS).contains(&channels));
        Self {
            sample_rate,
            channels,
            bands: 0,
            preamp: 1.0,
            filters: vec![Biquad::default(); MAX_BANDS * MAX_CHANNELS],
        }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Load new settings, keeping filter state where bands persist so live
    /// edits do not click. Real-time safe (no allocation).
    pub fn set(&mut self, eq: &ParametricEq) {
        self.preamp = 10f32.powf(eq.preamp_db / 20.0);
        let n = eq.bands.len().min(MAX_BANDS);
        for (i, band) in eq.bands.iter().take(n).enumerate() {
            let c = band.coeffs(self.sample_rate);
            for ch in 0..self.channels {
                let f = &mut self.filters[i * MAX_CHANNELS + ch];
                if i >= self.bands {
                    f.reset();
                }
                f.coeffs = c;
            }
        }
        self.bands = n;
    }

    /// Process interleaved audio in place.
    pub fn process(&mut self, data: &mut [f32]) {
        if self.bands == 0 && self.preamp == 1.0 {
            return;
        }
        let ch = self.channels;
        for frame in data.chunks_exact_mut(ch) {
            for (c, s) in frame.iter_mut().enumerate() {
                let mut x = *s * self.preamp;
                for b in 0..self.bands {
                    x = self.filters[b * MAX_CHANNELS + c].tick(x);
                }
                *s = x;
            }
        }
    }

    pub fn reset(&mut self) {
        self.filters.iter_mut().for_each(Biquad::reset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn sine_gain_db(eq: &ParametricEq, freq: f32) -> f32 {
        let mut p = EqProcessor::new(SR, 2);
        p.set(eq);
        let n = 48_000;
        let mut data: Vec<f32> = (0..n)
            .flat_map(|i| {
                let x = (2.0 * std::f32::consts::PI * freq * i as f32 / SR).sin();
                [x, x]
            })
            .collect();
        p.process(&mut data);
        let peak = data[n..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        20.0 * peak.log10()
    }

    #[test]
    fn response_matches_processing() {
        let eq = ParametricEq {
            preamp_db: -3.0,
            bands: vec![
                Band::new(BandType::Peak, 1000.0, 6.0, 1.0),
                Band::new(BandType::LowShelf, 100.0, 4.0, 0.7),
            ],
        };
        for f in [60.0, 1000.0, 5000.0] {
            let predicted = eq.response_db(f, SR);
            let measured = sine_gain_db(&eq, f);
            assert!(
                (predicted - measured).abs() < 0.2,
                "{f}: {predicted} vs {measured}"
            );
        }
    }

    #[test]
    fn disabled_band_is_bypassed() {
        let mut b = Band::new(BandType::Peak, 1000.0, 12.0, 1.0);
        b.enabled = false;
        let eq = ParametricEq {
            preamp_db: 0.0,
            bands: vec![b],
        };
        assert!(eq.response_db(1000.0, SR).abs() < 1e-3);
    }

    #[test]
    fn clamps_hostile_values() {
        let eq = ParametricEq {
            preamp_db: f32::NAN,
            bands: vec![Band::new(BandType::Peak, -5.0, 300.0, 0.0); 500],
        }
        .clamped();
        assert_eq!(eq.preamp_db, 0.0);
        assert_eq!(eq.bands.len(), MAX_BANDS);
        assert!(
            eq.bands
                .iter()
                .all(|b| b.freq_hz >= 10.0 && b.gain_db <= 24.0 && b.q >= 0.05)
        );
    }

    #[test]
    fn json_round_trip_uses_plan_format() {
        let json = r#"{"preamp_db":-4.0,"bands":[{"type":"low_shelf","freq_hz":105,"gain_db":4.0,"q":0.7,"enabled":true},{"type":"peak","freq_hz":3200,"gain_db":-2.5,"q":1.4}]}"#;
        let eq: ParametricEq = serde_json::from_str(json).expect("parse");
        assert_eq!(eq.bands.len(), 2);
        assert_eq!(eq.bands[0].kind, BandType::LowShelf);
        assert!(eq.bands[1].enabled, "enabled defaults to true");
        let back: ParametricEq =
            serde_json::from_str(&serde_json::to_string(&eq).unwrap()).unwrap();
        assert_eq!(back, eq);
    }

    #[test]
    fn peak_gain_suggests_preamp() {
        let eq = ParametricEq {
            preamp_db: 0.0,
            bands: vec![Band::new(BandType::Peak, 2000.0, 6.0, 1.0)],
        };
        assert!((eq.peak_gain_db(SR) - 6.0).abs() < 0.3);
    }
}
