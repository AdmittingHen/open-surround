// SPDX-License-Identifier: AGPL-3.0-only
//! Layout interpreters (plan section 7.1): turn the 12 device channels into
//! 11 virtual-speaker feeds + an LFE feed, according to the detected layout.

use dsp_core::biquad::{BUTTERWORTH_Q, Biquad, FilterKind};
use dsp_core::db_to_gain;
use dsp_core::delay::{Decorrelator, DelayLine};
use layout_detect::{Channel, Layout};

use crate::params::{GlobalParams, LayoutParams};
use crate::speakers::{BL, BR, FC, FL, FR, SL, SLOTS, SR, TBL, TBR, TFL, TFR};
use crate::split::{DirectAmbient, Split};

/// High-pass corner for synthesized height content.
const HEIGHT_HPF_HZ: f32 = 1500.0;
/// Longest rear delay slider value (ms) the delay lines are sized for.
const MAX_REAR_DELAY_MS: f32 = 40.0;

#[derive(Debug, Clone)]
pub struct Interpreter {
    sample_rate: f32,
    rear_delay: [DelayLine; 2],
    rear_decorr: [Decorrelator; 2],
    height_decorr: [Decorrelator; 2],
    height_hpf: [Biquad; 2],
    /// Direct / ambient split of the front pair: only the ambience is
    /// sent to the rears and heights, so panned sounds aren't copied.
    split: DirectAmbient,
    lfe_lpf: [Biquad; 2],
    lfe_crossover_hz: f32,
}

impl Interpreter {
    pub fn new(sample_rate: f32) -> Self {
        let max = (MAX_REAR_DELAY_MS * 1e-3 * sample_rate).ceil() as usize;
        let lp = Biquad::design(FilterKind::LowPass, 120.0, BUTTERWORTH_Q, sample_rate);
        Self {
            sample_rate,
            rear_delay: [DelayLine::new(max), DelayLine::new(max)],
            rear_decorr: [
                Decorrelator::new(sample_rate, 1),
                Decorrelator::new(sample_rate, 2),
            ],
            height_decorr: [
                Decorrelator::new(sample_rate, 3),
                Decorrelator::new(sample_rate, 4),
            ],
            height_hpf: [Biquad::design(
                FilterKind::HighPass,
                HEIGHT_HPF_HZ,
                BUTTERWORTH_Q,
                sample_rate,
            ); 2],
            split: DirectAmbient::new(sample_rate),
            lfe_lpf: [lp, lp],
            lfe_crossover_hz: 120.0,
        }
    }

    pub fn reset(&mut self) {
        self.rear_delay.iter_mut().for_each(DelayLine::reset);
        self.rear_decorr.iter_mut().for_each(Decorrelator::reset);
        self.height_decorr.iter_mut().for_each(Decorrelator::reset);
        self.height_hpf.iter_mut().for_each(Biquad::reset);
        self.split.reset();
        self.lfe_lpf.iter_mut().for_each(Biquad::reset);
    }

    /// Fill `feeds` (11 slots) and `lfe` from deinterleaved `input` channels.
    /// Real-time safe.
    pub fn process(
        &mut self,
        layout: Layout,
        p: &LayoutParams,
        g: &GlobalParams,
        input: &[Vec<f32>; 12],
        feeds: &mut [Vec<f32>; SLOTS],
        lfe: &mut [f32],
    ) {
        let frames = lfe.len();
        for f in feeds.iter_mut() {
            f[..frames].iter_mut().for_each(|s| *s = 0.0);
        }
        let ch = |c: Channel| &input[c as usize][..frames];

        // --- LFE: Linkwitz-Riley (2× Butterworth) low-pass + gain ---
        if (p.lfe_crossover_hz - self.lfe_crossover_hz).abs() > 0.5 {
            self.lfe_crossover_hz = p.lfe_crossover_hz;
            for f in &mut self.lfe_lpf {
                f.coeffs = dsp_core::biquad::Coeffs::design(
                    FilterKind::LowPass,
                    p.lfe_crossover_hz,
                    BUTTERWORTH_Q,
                    self.sample_rate,
                );
            }
        }
        let lfe_gain = db_to_gain(p.lfe_gain_db);
        for (o, &x) in lfe.iter_mut().zip(ch(Channel::Lfe)) {
            let [a, b] = &mut self.lfe_lpf;
            let y = b.tick(a.tick(x));
            *o = y * lfe_gain;
        }

        let center_gain = db_to_gain(p.center_level_db);
        let height_gain = db_to_gain(p.height_level_db) * g.height_strength;
        let synth_gain = p.height_synthesis * g.height_strength;
        let rear_delay = (p.rear_delay_ms * 1e-3 * self.sample_rate).round() as usize;
        for d in &mut self.rear_delay {
            d.set_delay(rear_delay);
        }

        match layout {
            Layout::Stereo | Layout::Stereo21 => {
                let (l, r) = (ch(Channel::FrontLeft), ch(Channel::FrontRight));
                let c = p.center_extraction;
                let w = p.stereo_width;
                let a = p.ambience_to_rear;
                for i in 0..frames {
                    let sp = self
                        .split
                        .tick(l[i], r[i], a * std::f32::consts::FRAC_1_SQRT_2);
                    // Centre extraction blends from the plain pair to the
                    // direct sound re-placed across L/C/R, where each sound
                    // plays from at most two speakers (fewer copies at the
                    // ears, no comb filtering). Width acts on the direct
                    // left/right only.
                    let fl = (1.0 - c) * sp.left_direct + c * sp.front[0];
                    let fr = (1.0 - c) * sp.right_direct + c * sp.front[2];
                    let m = 0.5 * (fl + fr);
                    let s = 0.5 * (fl - fr);
                    feeds[FL][i] = m + w * s + sp.left_rest;
                    feeds[FR][i] = m - w * s + sp.right_rest;
                    feeds[FC][i] = c * sp.front[1] * center_gain;
                    self.ambience(i, &sp, a, synth_gain, feeds);
                }
            }
            Layout::Surround30 => {
                let (l, r, cc) = (
                    ch(Channel::FrontLeft),
                    ch(Channel::FrontRight),
                    ch(Channel::FrontCenter),
                );
                let a = p.ambience_to_rear;
                for i in 0..frames {
                    let sp = self
                        .split
                        .tick(l[i], r[i], a * std::f32::consts::FRAC_1_SQRT_2);
                    feeds[FL][i] = sp.left_direct + sp.left_rest;
                    feeds[FR][i] = sp.right_direct + sp.right_rest;
                    feeds[FC][i] = cc[i] * center_gain;
                    self.ambience(i, &sp, a, synth_gain, feeds);
                }
            }
            _ => {
                // Direct mapping: every device channel feeds its own slot.
                for (slot, chan) in crate::speakers::SLOT_CHANNELS.iter().enumerate() {
                    let gain = match slot {
                        FC => center_gain,
                        TFL | TFR | TBL | TBR => height_gain,
                        _ => 1.0,
                    };
                    for (o, &x) in feeds[slot][..frames].iter_mut().zip(ch(*chan)) {
                        *o = x * gain;
                    }
                }
                // Height synthesis for beds without real heights.
                // Only the ambience of each side goes up, so sounds the mix
                // placed somewhere aren't copied overhead.
                if !layout.has_height() && synth_gain > 0.0 {
                    let has_back = feeds[BL][..frames].iter().any(|&x| x != 0.0)
                        || feeds[BR][..frames].iter().any(|&x| x != 0.0);
                    for i in 0..frames {
                        let back = if has_back { 0.5 } else { 0.0 };
                        let l = feeds[FL][i] + 0.5 * feeds[SL][i] + back * feeds[BL][i];
                        let r = feeds[FR][i] + 0.5 * feeds[SR][i] + back * feeds[BR][i];
                        let sp = self.split.tick(l, r, 0.0);
                        self.height(i, &sp, synth_gain, feeds);
                    }
                }
            }
        }
    }

    /// Rear ambience and height from the ambient part of the front pair.
    #[inline]
    fn ambience(
        &mut self,
        i: usize,
        sp: &Split,
        rear: f32,
        height: f32,
        feeds: &mut [Vec<f32>; SLOTS],
    ) {
        // Same rear level as the old side-signal feed for wide content
        // (side = half of left − right carried half the power).
        let rear = rear * std::f32::consts::FRAC_1_SQRT_2;
        let dl = self.rear_delay[0].tick(sp.left_ambient);
        let dr = self.rear_delay[1].tick(sp.right_ambient);
        feeds[SL][i] = rear * self.rear_decorr[0].tick(dl);
        feeds[SR][i] = rear * self.rear_decorr[1].tick(dr);
        self.height(i, sp, height, feeds);
    }

    /// High-passed, decorrelated ambience overhead.
    #[inline]
    fn height(&mut self, i: usize, sp: &Split, height: f32, feeds: &mut [Vec<f32>; SLOTS]) {
        if height > 0.0 {
            let hl = self.height_hpf[0].tick(sp.left_ambient) * height;
            let hr = self.height_hpf[1].tick(sp.right_ambient) * height;
            feeds[TFL][i] += self.height_decorr[0].tick(hl);
            feeds[TFR][i] += self.height_decorr[1].tick(hr);
        }
    }
}

/// ITU-style plain stereo downmix of the 12 device channels (used for the
/// "Surround intensity" blend and as a reference).
pub fn stereo_downmix(input: &[Vec<f32>; 12], frames: usize, left: &mut [f32], right: &mut [f32]) {
    const K: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let c = |ch: Channel| &input[ch as usize];
    for i in 0..frames {
        let center = K * (c(Channel::FrontCenter)[i] + c(Channel::Lfe)[i]);
        left[i] = c(Channel::FrontLeft)[i]
            + center
            + K * (c(Channel::SideLeft)[i] + c(Channel::BackLeft)[i])
            + 0.5 * (c(Channel::TopFrontLeft)[i] + c(Channel::TopBackLeft)[i]);
        right[i] = c(Channel::FrontRight)[i]
            + center
            + K * (c(Channel::SideRight)[i] + c(Channel::BackRight)[i])
            + 0.5 * (c(Channel::TopFrontRight)[i] + c(Channel::TopBackRight)[i]);
    }
}
