// SPDX-License-Identifier: AGPL-3.0-only
//! Dynamic EQ (plan 8.3): each band boosts or cuts only while the level in
//! its frequency region is below / above a threshold. Presets for Music,
//! Game and Movie; every preset is editable and scaled by an Intensity slider.

use dsp_core::biquad::{Biquad, Coeffs, FilterKind};
use serde::{Deserialize, Serialize};

use crate::MAX_CHANNELS;

/// Most bands per dynamic preset.
pub const MAX_DYNAMIC_BANDS: usize = 16;
/// Gain is recomputed every this many samples.
const CONTROL_INTERVAL: usize = 32;
/// Boosts are not applied to content this far below threshold (avoids
/// lifting noise in near-silence).
const BOOST_GATE_DB: f32 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DynamicDirection {
    /// Boost while the band is quieter than the threshold.
    BoostBelow,
    /// Cut while the band is louder than the threshold.
    CutAbove,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DynamicBand {
    pub freq_hz: f32,
    pub q: f32,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    /// Largest boost or cut (dB, positive).
    pub max_db: f32,
    pub direction: DynamicDirection,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

impl DynamicBand {
    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        freq_hz: f32,
        q: f32,
        threshold_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        max_db: f32,
        direction: DynamicDirection,
    ) -> Self {
        Self {
            freq_hz,
            q,
            threshold_db,
            ratio,
            attack_ms,
            release_ms,
            max_db,
            direction,
            enabled: true,
        }
    }

    pub fn clamped(mut self) -> Self {
        let fin = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.freq_hz = fin(self.freq_hz, 1000.0).clamp(20.0, 20_000.0);
        self.q = fin(self.q, 1.0).clamp(0.1, 10.0);
        self.threshold_db = fin(self.threshold_db, -30.0).clamp(-80.0, 0.0);
        self.ratio = fin(self.ratio, 2.0).clamp(1.0, 20.0);
        self.attack_ms = fin(self.attack_ms, 10.0).clamp(0.1, 500.0);
        self.release_ms = fin(self.release_ms, 200.0).clamp(1.0, 5000.0);
        self.max_db = fin(self.max_db, 6.0).clamp(0.0, 18.0);
        self
    }

    /// Static gain (dB) for a detected band level, before intensity.
    pub fn gain_for_level(&self, level_db: f32) -> f32 {
        let slope = 1.0 - 1.0 / self.ratio.max(1.0);
        match self.direction {
            DynamicDirection::CutAbove => {
                let over = level_db - self.threshold_db;
                if over > 0.0 {
                    -(over * slope).min(self.max_db)
                } else {
                    0.0
                }
            }
            DynamicDirection::BoostBelow => {
                let under = self.threshold_db - level_db;
                if under > 0.0 && under < BOOST_GATE_DB {
                    (under * slope).min(self.max_db)
                } else {
                    0.0
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetKind {
    Music,
    Game,
    Movie,
}

impl PresetKind {
    pub const ALL: [PresetKind; 3] = [PresetKind::Music, PresetKind::Game, PresetKind::Movie];

    pub const fn label(self) -> &'static str {
        match self {
            PresetKind::Music => "Music",
            PresetKind::Game => "Game",
            PresetKind::Movie => "Movie",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DynamicPreset {
    pub kind: PresetKind,
    /// 0..1, scales every band's boost/cut.
    pub intensity: f32,
    pub bands: Vec<DynamicBand>,
}

impl DynamicPreset {
    /// Factory defaults (plan 8.3 — proposed, tunable).
    pub fn default_for(kind: PresetKind) -> Self {
        use DynamicDirection::{BoostBelow, CutAbove};
        let bands = match kind {
            PresetKind::Music => vec![
                // Loudness compensation at low volume.
                DynamicBand::new(80.0, 0.7, -32.0, 2.0, 30.0, 400.0, 6.0, BoostBelow),
                DynamicBand::new(10_000.0, 0.7, -36.0, 2.0, 30.0, 400.0, 4.0, BoostBelow),
                // Gentle de-harshness when loud.
                DynamicBand::new(4_500.0, 1.5, -18.0, 3.0, 5.0, 150.0, 4.0, CutAbove),
            ],
            PresetKind::Game => vec![
                // Lift quiet footsteps / reloads.
                DynamicBand::new(3_500.0, 1.2, -36.0, 2.5, 5.0, 120.0, 6.0, BoostBelow),
                DynamicBand::new(1_000.0, 0.7, -40.0, 1.5, 10.0, 200.0, 2.0, BoostBelow),
                // Duck bass during loud low-frequency events.
                DynamicBand::new(80.0, 0.8, -16.0, 4.0, 3.0, 250.0, 8.0, CutAbove),
            ],
            PresetKind::Movie => vec![
                // Dialog lift when masked.
                DynamicBand::new(2_500.0, 0.9, -30.0, 2.0, 10.0, 250.0, 5.0, BoostBelow),
                // Tame explosions.
                DynamicBand::new(200.0, 0.9, -14.0, 3.0, 3.0, 300.0, 6.0, CutAbove),
                DynamicBand::new(60.0, 0.7, -10.0, 4.0, 3.0, 300.0, 6.0, CutAbove),
            ],
        };
        Self {
            kind,
            intensity: 0.7,
            bands,
        }
    }

    pub fn clamped(mut self) -> Self {
        self.intensity = if self.intensity.is_finite() {
            self.intensity.clamp(0.0, 1.0)
        } else {
            0.7
        };
        self.bands.truncate(MAX_DYNAMIC_BANDS);
        self.bands = self.bands.into_iter().map(DynamicBand::clamped).collect();
        self
    }
}

#[derive(Debug, Clone, Copy)]
struct BandState {
    band: DynamicBand,
    detector: Biquad,
    env: f32,
    attack: f32,
    release: f32,
    gain_db: f32,
    applied_db: f32,
}

/// Runs a [`DynamicPreset`] on interleaved audio (linked detection).
#[derive(Debug, Clone)]
pub struct DynamicProcessor {
    sample_rate: f32,
    channels: usize,
    intensity: f32,
    count: usize,
    bands: [Option<BandState>; MAX_DYNAMIC_BANDS],
    /// `filters[band * MAX_CHANNELS + channel]`
    filters: Vec<Biquad>,
    counter: usize,
}

impl DynamicProcessor {
    pub fn new(sample_rate: f32, channels: usize) -> Self {
        assert!((1..=MAX_CHANNELS).contains(&channels));
        Self {
            sample_rate,
            channels,
            intensity: 0.0,
            count: 0,
            bands: [None; MAX_DYNAMIC_BANDS],
            filters: vec![Biquad::default(); MAX_DYNAMIC_BANDS * MAX_CHANNELS],
            counter: 0,
        }
    }

    /// Load a preset (`None` = off). Real-time safe.
    pub fn set(&mut self, preset: Option<&DynamicPreset>) {
        let Some(p) = preset else {
            self.count = 0;
            return;
        };
        self.intensity = p.intensity;
        let n = p.bands.len().min(MAX_DYNAMIC_BANDS);
        for (i, band) in p.bands.iter().take(n).enumerate() {
            let coeff = |ms: f32| (-1.0 / (ms * 1e-3 * self.sample_rate)).exp();
            let keep =
                self.bands[i].filter(|s| s.band.freq_hz == band.freq_hz && s.band.q == band.q);
            self.bands[i] = Some(BandState {
                band: *band,
                detector: keep.map_or_else(
                    || Biquad::design(FilterKind::BandPass, band.freq_hz, band.q, self.sample_rate),
                    |s| s.detector,
                ),
                env: keep.map_or(-120.0, |s| s.env),
                attack: coeff(band.attack_ms),
                release: coeff(band.release_ms),
                gain_db: keep.map_or(0.0, |s| s.gain_db),
                applied_db: f32::NAN,
            });
        }
        self.count = n;
    }

    /// Current gain (dB) of each band — for meters in the UI.
    pub fn band_gains_db(&self) -> impl Iterator<Item = f32> + '_ {
        self.bands[..self.count].iter().flatten().map(|s| s.gain_db)
    }

    pub fn process(&mut self, data: &mut [f32]) {
        if self.count == 0 {
            return;
        }
        let ch = self.channels;
        for frame in data.chunks_exact_mut(ch) {
            let mono = frame.iter().sum::<f32>() / ch as f32;
            for b in 0..self.count {
                let st = self.bands[b].as_mut().expect("set() fills 0..count");
                let d = st.detector.tick(mono);
                let level = 10.0 * (2.0 * d * d).max(1e-12).log10();
                let k = if level > st.env {
                    st.attack
                } else {
                    st.release
                };
                st.env = level + (st.env - level) * k;
            }
            if self.counter == 0 {
                self.update_filters();
            }
            self.counter = (self.counter + 1) % CONTROL_INTERVAL;
            for (c, s) in frame.iter_mut().enumerate() {
                let mut x = *s;
                for b in 0..self.count {
                    x = self.filters[b * MAX_CHANNELS + c].tick(x);
                }
                *s = x;
            }
        }
    }

    fn update_filters(&mut self) {
        for b in 0..self.count {
            let st = self.bands[b].as_mut().expect("set() fills 0..count");
            let target = if st.band.enabled {
                st.band.gain_for_level(st.env) * self.intensity
            } else {
                0.0
            };
            st.gain_db = target;
            if (target - st.applied_db).abs() > 0.05 || st.applied_db.is_nan() {
                st.applied_db = target;
                let c = Coeffs::design(
                    FilterKind::Peak { gain_db: target },
                    st.band.freq_hz,
                    st.band.q,
                    self.sample_rate,
                );
                for chn in 0..self.channels {
                    self.filters[b * MAX_CHANNELS + chn].coeffs = c;
                }
            }
        }
    }

    pub fn reset(&mut self) {
        self.filters.iter_mut().for_each(Biquad::reset);
        for st in self.bands.iter_mut().flatten() {
            st.detector.reset();
            st.env = -120.0;
            st.gain_db = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn tone(freq: f32, amp: f32, secs: f32) -> Vec<f32> {
        (0..(secs * SR) as usize)
            .flat_map(|i| {
                let x = amp * (2.0 * std::f32::consts::PI * freq * i as f32 / SR).sin();
                [x, x]
            })
            .collect()
    }

    fn out_db(p: &mut DynamicProcessor, mut data: Vec<f32>) -> f32 {
        p.process(&mut data);
        let tail = &data[data.len() / 2..];
        let rms = (tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt();
        20.0 * rms.max(1e-9).log10()
    }

    #[test]
    fn cut_above_threshold_only_when_loud() {
        let band = DynamicBand::new(
            1000.0,
            1.0,
            -20.0,
            4.0,
            1.0,
            50.0,
            12.0,
            DynamicDirection::CutAbove,
        );
        let preset = DynamicPreset {
            kind: PresetKind::Movie,
            intensity: 1.0,
            bands: vec![band],
        };
        let mut p = DynamicProcessor::new(SR, 2);
        p.set(Some(&preset));
        let loud_in = 20.0 * (0.5f32 / 2f32.sqrt()).log10();
        let loud = out_db(&mut p, tone(1000.0, 0.5, 1.0));
        assert!(
            loud < loud_in - 5.0,
            "loud tone should be cut: {loud} vs {loud_in}"
        );

        let mut p = DynamicProcessor::new(SR, 2);
        p.set(Some(&preset));
        let quiet_in = 20.0 * (0.01f32 / 2f32.sqrt()).log10();
        let quiet = out_db(&mut p, tone(1000.0, 0.01, 1.0));
        assert!(
            (quiet - quiet_in).abs() < 0.5,
            "quiet tone untouched: {quiet} vs {quiet_in}"
        );
    }

    #[test]
    fn boost_below_lifts_quiet_but_not_silence() {
        let band = DynamicBand::new(
            3000.0,
            1.0,
            -30.0,
            3.0,
            1.0,
            50.0,
            6.0,
            DynamicDirection::BoostBelow,
        );
        assert!(band.gain_for_level(-45.0) > 5.0);
        assert_eq!(band.gain_for_level(-20.0), 0.0, "above threshold: no boost");
        assert_eq!(band.gain_for_level(-100.0), 0.0, "near silence: gated");
    }

    #[test]
    fn intensity_zero_is_transparent() {
        let mut preset = DynamicPreset::default_for(PresetKind::Game);
        preset.intensity = 0.0;
        let mut p = DynamicProcessor::new(SR, 2);
        p.set(Some(&preset));
        let input = tone(3500.0, 0.02, 0.5);
        let mut out = input.clone();
        p.process(&mut out);
        let err = input
            .iter()
            .zip(&out)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(err < 1e-4, "{err}");
    }

    #[test]
    fn factory_presets_are_valid_and_serializable() {
        for kind in PresetKind::ALL {
            let p = DynamicPreset::default_for(kind);
            assert_eq!(p.clone().clamped(), p, "{kind:?} defaults already in range");
            let json = serde_json::to_string(&p).unwrap();
            let back: DynamicPreset = serde_json::from_str(&json).unwrap();
            assert_eq!(back, p);
        }
    }
}
