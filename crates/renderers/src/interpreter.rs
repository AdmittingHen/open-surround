// SPDX-License-Identifier: AGPL-3.0-only
//! Layout interpreters (plan section 7.1): turn the 12 device channels into
//! 11 virtual-speaker feeds + an LFE feed, according to the detected layout.

use dsp_core::biquad::{BUTTERWORTH_Q, Biquad, FilterKind};
use dsp_core::db_to_gain;
use dsp_core::delay::{Decorrelator, DelayLine};
use layout_detect::{Channel, Layout};

use crate::params::{GlobalParams, LayoutParams};
use crate::speakers::{BL, BR, FC, FL, FR, SL, SLOTS, SR, TBL, TBR, TFL, TFR};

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
    height_hpf: Biquad,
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
            height_hpf: Biquad::design(
                FilterKind::HighPass,
                HEIGHT_HPF_HZ,
                BUTTERWORTH_Q,
                sample_rate,
            ),
            lfe_lpf: [lp, lp],
            lfe_crossover_hz: 120.0,
        }
    }

    pub fn reset(&mut self) {
        self.rear_delay.iter_mut().for_each(DelayLine::reset);
        self.rear_decorr.iter_mut().for_each(Decorrelator::reset);
        self.height_decorr.iter_mut().for_each(Decorrelator::reset);
        self.height_hpf.reset();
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
                    let m = 0.5 * (l[i] + r[i]);
                    let s = 0.5 * (l[i] - r[i]);
                    feeds[FL][i] = (1.0 - c) * m + w * s;
                    feeds[FR][i] = (1.0 - c) * m - w * s;
                    feeds[FC][i] = c * m * std::f32::consts::SQRT_2 * center_gain;
                    self.ambience(i, s, a, synth_gain, feeds);
                }
            }
            Layout::Surround30 => {
                let (l, r, cc) = (
                    ch(Channel::FrontLeft),
                    ch(Channel::FrontRight),
                    ch(Channel::FrontCenter),
                );
                for i in 0..frames {
                    feeds[FL][i] = l[i];
                    feeds[FR][i] = r[i];
                    feeds[FC][i] = cc[i] * center_gain;
                    let s = 0.5 * (l[i] - r[i]);
                    self.ambience(i, s, p.ambience_to_rear, synth_gain, feeds);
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
                if !layout.has_height() && synth_gain > 0.0 {
                    for i in 0..frames {
                        let s = 0.5 * (feeds[FL][i] - feeds[FR][i])
                            + 0.25 * (feeds[SL][i] - feeds[SR][i] + feeds[BL][i] - feeds[BR][i]);
                        let h = self.height_hpf.tick(s) * synth_gain;
                        feeds[TFL][i] += self.height_decorr[0].tick(h);
                        feeds[TFR][i] -= self.height_decorr[1].tick(h);
                    }
                }
            }
        }
    }

    /// Synthesized rear ambience and height from the side (L−R) signal.
    #[inline]
    fn ambience(
        &mut self,
        i: usize,
        s: f32,
        rear: f32,
        height: f32,
        feeds: &mut [Vec<f32>; SLOTS],
    ) {
        let dl = self.rear_delay[0].tick(s);
        let dr = self.rear_delay[1].tick(s);
        feeds[SL][i] = rear * self.rear_decorr[0].tick(dl);
        feeds[SR][i] = -rear * self.rear_decorr[1].tick(dr);
        if height > 0.0 {
            let h = self.height_hpf.tick(s) * height;
            feeds[TFL][i] = self.height_decorr[0].tick(h);
            feeds[TFR][i] = -self.height_decorr[1].tick(h);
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
