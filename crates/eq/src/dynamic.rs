// SPDX-License-Identifier: AGPL-3.0-only
//! Dynamic EQ (plan 8.3): each band boosts or cuts only while the level in
//! its frequency region is below / above a threshold. Presets for Music,
//! Game and Movie; every preset is editable and scaled by an Intensity slider.

use dsp_core::biquad::{Biquad, FilterKind};
use serde::{Deserialize, Serialize};

use crate::MAX_CHANNELS;

/// Most bands per dynamic preset.
pub const MAX_DYNAMIC_BANDS: usize = 16;
/// Gain is recomputed every this many samples.
const CONTROL_INTERVAL: usize = 32;
/// Boosts are not applied to content this far below threshold (avoids
/// lifting noise in near-silence). They fade out over the last
/// `BOOST_GATE_FADE_DB` before it: a hard edge would snap the gain by the
/// whole boost as a sound's tail crossed it (a click at word endings).
const BOOST_GATE_DB: f32 = 40.0;
const BOOST_GATE_FADE_DB: f32 = 12.0;
/// The level detector averages power over at least this long, and over at
/// least two periods of the band's frequency, so the gain follows the
/// sound's loudness rather than the shape of each wave (gain that moves
/// within a cycle is distortion).
const MIN_DETECT_MS: f32 = 10.0;
/// The detector's averaging time at change speed 0 (slowest): only sound
/// that lasts moves the EQ. At speed 1 it is `MIN_DETECT_MS`.
const SLOWEST_DETECT_MS: f32 = 600.0;
/// Factory change speed (about 120 ms of averaging): a drum hit or a
/// gunshot barely moves the gain, a held note or a speech passage does.
pub const DEFAULT_CHANGE_SPEED: f32 = 0.4;

/// How long the detector averages over at a change speed (0..1).
pub fn detect_window_ms(change_speed: f32) -> f32 {
    let s = change_speed.clamp(0.0, 1.0);
    SLOWEST_DETECT_MS * (MIN_DETECT_MS / SLOWEST_DETECT_MS).powf(s)
}

fn default_change_speed() -> f32 {
    DEFAULT_CHANGE_SPEED
}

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
                    let fade = ((BOOST_GATE_DB - under) / BOOST_GATE_FADE_DB).min(1.0);
                    (under * slope).min(self.max_db) * fade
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
    /// 0..1: how quickly the EQ follows the sound. Slow means it reacts to
    /// what lasts (held notes, speech, a long rumble) and barely to short,
    /// sharp sounds; fast follows every hit.
    #[serde(default = "default_change_speed")]
    pub change_speed: f32,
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
            change_speed: DEFAULT_CHANGE_SPEED,
            bands,
        }
    }

    pub fn clamped(mut self) -> Self {
        self.intensity = if self.intensity.is_finite() {
            self.intensity.clamp(0.0, 1.0)
        } else {
            0.7
        };
        self.change_speed = if self.change_speed.is_finite() {
            self.change_speed.clamp(0.0, 1.0)
        } else {
            DEFAULT_CHANGE_SPEED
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
    /// Smoothing for the detector's power (see `MIN_DETECT_MS`).
    power_k: f32,
    power: f32,
    env: f32,
    attack: f32,
    release: f32,
    gain_db: f32,
    /// Linear gain of the band's bell now, and its per-sample glide.
    gain: f32,
    step: f32,
}

/// Runs a [`DynamicPreset`] on interleaved audio (linked detection).
///
/// Each band is a fixed 0 dB-peak band-pass added back in parallel:
/// `y = x + (g − 1)·bandpass(x)`, which is a bell of gain `g` at the
/// band's frequency. Only `g` moves, gliding sample by sample, so gain
/// changes never disturb a filter's state (swapping a bell filter's
/// coefficients mid-signal clicks).
#[derive(Debug, Clone)]
pub struct DynamicProcessor {
    sample_rate: f32,
    channels: usize,
    intensity: f32,
    count: usize,
    bands: [Option<BandState>; MAX_DYNAMIC_BANDS],
    /// `filters[band * MAX_CHANNELS + channel]`: the bands' band-passes.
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
        let sr = self.sample_rate;
        for (i, band) in p.bands.iter().take(n).enumerate() {
            let coeff = |ms: f32| (-1.0 / (ms * 1e-3 * sr)).exp();
            let keep =
                self.bands[i].filter(|s| s.band.freq_hz == band.freq_hz && s.band.q == band.q);
            if keep.is_none() {
                let bp = Biquad::design(FilterKind::BandPass, band.freq_hz, band.q, sr);
                for c in 0..MAX_CHANNELS {
                    self.filters[i * MAX_CHANNELS + c] = bp;
                }
            }
            let window_ms = detect_window_ms(p.change_speed).max(2000.0 / band.freq_hz.max(1.0));
            self.bands[i] = Some(BandState {
                band: *band,
                detector: keep.map_or_else(
                    || Biquad::design(FilterKind::BandPass, band.freq_hz, band.q, sr),
                    |s| s.detector,
                ),
                power_k: 1.0 - coeff(window_ms),
                power: keep.map_or(0.0, |s| s.power),
                env: keep.map_or(-120.0, |s| s.env),
                attack: coeff(band.attack_ms),
                release: coeff(band.release_ms),
                gain_db: keep.map_or(0.0, |s| s.gain_db),
                gain: keep.map_or(1.0, |s| s.gain),
                step: 0.0,
            });
        }
        self.count = n;
    }

    /// Current gain (dB) of each band — for meters in the UI.
    pub fn band_gains_db(&self) -> impl Iterator<Item = f32> + '_ {
        self.bands[..self.count].iter().flatten().map(|s| s.gain_db)
    }

    /// Centre frequency of each band (same order as the gains).
    pub fn band_freqs(&self) -> impl Iterator<Item = f32> + '_ {
        self.bands[..self.count]
            .iter()
            .flatten()
            .map(|s| s.band.freq_hz)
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
                st.power += st.power_k * (d * d - st.power);
                // Twice the mean power: a sine's peak level, as before.
                let level = 10.0 * (2.0 * st.power).max(1e-12).log10();
                let k = if level > st.env {
                    st.attack
                } else {
                    st.release
                };
                st.env = level + (st.env - level) * k;
            }
            if self.counter == 0 {
                self.update_gains();
            }
            self.counter = (self.counter + 1) % CONTROL_INTERVAL;
            for b in 0..self.count {
                let st = self.bands[b].as_mut().expect("set() fills 0..count");
                st.gain += st.step;
                let extra = st.gain - 1.0;
                for (c, s) in frame.iter_mut().enumerate() {
                    // Band-passes run in series on the running signal, like
                    // the bells they stand for.
                    let bp = self.filters[b * MAX_CHANNELS + c].tick(*s);
                    *s += extra * bp;
                }
            }
        }
    }

    fn update_gains(&mut self) {
        for b in 0..self.count {
            let st = self.bands[b].as_mut().expect("set() fills 0..count");
            let target = if st.band.enabled {
                st.band.gain_for_level(st.env) * self.intensity
            } else {
                0.0
            };
            st.gain_db = target;
            let lin = 10f32.powf(target / 20.0);
            st.step = (lin - st.gain) / CONTROL_INTERVAL as f32;
        }
    }

    pub fn reset(&mut self) {
        self.filters.iter_mut().for_each(Biquad::reset);
        for st in self.bands.iter_mut().flatten() {
            st.detector.reset();
            st.power = 0.0;
            st.env = -120.0;
            st.gain_db = 0.0;
            st.gain = 1.0;
            st.step = 0.0;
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
            change_speed: DEFAULT_CHANGE_SPEED,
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
    fn short_hits_barely_move_it_but_lasting_sound_does() {
        // A loud 15 ms hit against a sustained loud tone of the same level:
        // at the default (slow-ish) speed the hit should cut far less.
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
        let cut_after = |speed: f32, secs: f32| {
            let preset = DynamicPreset {
                kind: PresetKind::Movie,
                intensity: 1.0,
                change_speed: speed,
                bands: vec![band],
            };
            let mut p = DynamicProcessor::new(SR, 2);
            p.set(Some(&preset));
            let mut data = tone(1000.0, 0.5, secs);
            p.process(&mut data);
            -p.band_gains_db().next().unwrap()
        };
        let hit = cut_after(DEFAULT_CHANGE_SPEED, 0.015);
        let held = cut_after(DEFAULT_CHANGE_SPEED, 1.0);
        assert!(held > 5.0, "a held loud tone is cut: {held} dB");
        assert!(hit < held * 0.35, "a short hit barely: {hit} vs {held} dB");
        // At full speed the same hit moves it much more.
        let fast_hit = cut_after(1.0, 0.015);
        assert!(
            fast_hit > hit * 2.0,
            "fast follows hits: {fast_hit} vs {hit}"
        );
    }

    #[test]
    fn presets_saved_without_change_speed_still_load() {
        let mut v = serde_json::to_value(DynamicPreset::default_for(PresetKind::Game)).unwrap();
        v.as_object_mut().unwrap().remove("change_speed");
        let p: DynamicPreset = serde_json::from_value(v).unwrap();
        assert_eq!(p.change_speed, DEFAULT_CHANGE_SPEED);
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
