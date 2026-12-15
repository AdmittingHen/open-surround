// SPDX-License-Identifier: AGPL-3.0-only
//! "Real surround speakers" output (plan 7.3): route virtual speakers to the
//! user's actual speakers, pan channels the system lacks, bass-manage into the
//! subwoofer, and apply per-speaker level and delay.

use dsp_core::biquad::{BUTTERWORTH_Q, Biquad, FilterKind};
use dsp_core::db_to_gain;
use dsp_core::delay::DelayLine;
use layout_detect::{Channel, ChannelSet};

use crate::params::GlobalParams;
use crate::speakers::{Position, SLOT_CHANNELS, SLOTS, nominal_position};

const MAX_DELAY_MS: f32 = 50.0;

#[derive(Debug, Clone)]
pub struct SpeakerOut {
    sample_rate: f32,
    /// Output channels in device order.
    channels: Vec<Channel>,
    lfe_index: Option<usize>,
    /// `matrix[slot][out]` gains.
    matrix: Vec<Vec<f32>>,
    lfe_matrix: Vec<f32>,
    level: Vec<f32>,
    delay: Vec<DelayLine>,
    hp: Vec<[Biquad; 2]>,
    lp: Vec<[Biquad; 2]>,
    crossover_hz: f32,
    virtualize: bool,
}

impl SpeakerOut {
    /// # Panics
    /// If `outputs` lacks a front left/right pair.
    pub fn new(sample_rate: f32, outputs: ChannelSet, g: &GlobalParams) -> Self {
        assert!(
            outputs.contains(Channel::FrontLeft) && outputs.contains(Channel::FrontRight),
            "speaker output needs at least front left and right"
        );
        let channels: Vec<Channel> = Channel::ALL
            .iter()
            .copied()
            .filter(|c| outputs.contains(*c))
            .collect();
        let n = channels.len();
        let lfe_index = channels.iter().position(|c| *c == Channel::Lfe);
        let max_delay = (MAX_DELAY_MS * 1e-3 * sample_rate).ceil() as usize;
        let mut me = Self {
            sample_rate,
            lfe_index,
            matrix: vec![vec![0.0; n]; SLOTS],
            lfe_matrix: vec![0.0; n],
            level: vec![1.0; n],
            delay: (0..n).map(|_| DelayLine::new(max_delay)).collect(),
            hp: vec![[Biquad::default(); 2]; n],
            lp: vec![[Biquad::default(); 2]; n],
            crossover_hz: -1.0,
            virtualize: !g.virtualize_missing,
            channels,
        };
        me.configure(g);
        me
    }

    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    pub fn configure(&mut self, g: &GlobalParams) {
        for (i, ch) in self.channels.iter().enumerate() {
            self.level[i] = db_to_gain(g.speaker_level_db[*ch as usize]);
            let d = (g.speaker_delay_ms[*ch as usize] * 1e-3 * self.sample_rate).round() as usize;
            self.delay[i].set_delay(d);
        }
        if (g.bass_crossover_hz - self.crossover_hz).abs() > 0.5 {
            self.crossover_hz = g.bass_crossover_hz;
            let hp = Biquad::design(
                FilterKind::HighPass,
                g.bass_crossover_hz,
                BUTTERWORTH_Q,
                self.sample_rate,
            );
            let lp = Biquad::design(
                FilterKind::LowPass,
                g.bass_crossover_hz,
                BUTTERWORTH_Q,
                self.sample_rate,
            );
            self.hp.iter_mut().for_each(|f| *f = [hp, hp]);
            self.lp.iter_mut().for_each(|f| *f = [lp, lp]);
        }
        if g.virtualize_missing != self.virtualize {
            self.virtualize = g.virtualize_missing;
            self.build_matrix();
        }
    }

    fn build_matrix(&mut self) {
        let n = self.channels.len();
        let present: Vec<(usize, Position)> = self
            .channels
            .iter()
            .enumerate()
            .filter(|(_, c)| **c != Channel::Lfe)
            .map(|(i, c)| (i, nominal_position(*c)))
            .collect();
        for slot in 0..SLOTS {
            let row = &mut self.matrix[slot];
            row.iter_mut().for_each(|g| *g = 0.0);
            let ch = SLOT_CHANNELS[slot];
            if let Some(i) = self.channels.iter().position(|c| *c == ch) {
                row[i] = 1.0;
            } else if self.virtualize {
                let target = nominal_position(ch);
                // Heights fold down at −3 dB onto the horizontal ring.
                let gain = if target.elevation_deg > 0.0 {
                    std::f32::consts::FRAC_1_SQRT_2
                } else {
                    1.0
                };
                let horizontal: Vec<(usize, Position)> = present
                    .iter()
                    .copied()
                    .filter(|(_, p)| p.elevation_deg == 0.0)
                    .collect();
                let ring = if horizontal.len() >= 2 {
                    &horizontal
                } else {
                    &present
                };
                let (a, b, t) = pair_for(ring, target.azimuth_deg);
                let theta = t * std::f32::consts::FRAC_PI_2;
                row[a] += gain * theta.cos();
                row[b] += gain * theta.sin();
            }
        }
        // LFE: to the sub if present, otherwise split to the fronts at −3 dB.
        self.lfe_matrix = vec![0.0; n];
        match self.lfe_index {
            Some(i) => self.lfe_matrix[i] = 1.0,
            None => {
                for (i, c) in self.channels.iter().enumerate() {
                    if matches!(c, Channel::FrontLeft | Channel::FrontRight) {
                        self.lfe_matrix[i] = std::f32::consts::FRAC_1_SQRT_2;
                    }
                }
            }
        }
    }

    /// Mix `feeds` + `lfe` into interleaved `out` (one frame per `lfe` sample).
    pub fn process(&mut self, feeds: &[Vec<f32>; SLOTS], lfe: &[f32], out: &mut [f32]) {
        let n = self.channels.len();
        let frames = lfe.len();
        assert_eq!(out.len(), frames * n);
        for f in 0..frames {
            let frame = &mut out[f * n..(f + 1) * n];
            for (o, &g) in frame.iter_mut().zip(&self.lfe_matrix) {
                *o = lfe[f] * g;
            }
            for (slot, feed) in feeds.iter().enumerate() {
                let x = feed[f];
                if x != 0.0 {
                    for (o, &g) in frame.iter_mut().zip(&self.matrix[slot]) {
                        *o += x * g;
                    }
                }
            }
            // Bass management: mains' lows go to the sub.
            if let Some(sub) = self.lfe_index {
                let mut lows = 0.0;
                for i in 0..n {
                    if i == sub {
                        continue;
                    }
                    let x = frame[i];
                    let [lp0, lp1] = &mut self.lp[i];
                    lows += lp1.tick(lp0.tick(x));
                    let [hp0, hp1] = &mut self.hp[i];
                    frame[i] = hp1.tick(hp0.tick(x));
                }
                frame[sub] += lows;
            }
            for i in 0..n {
                frame[i] = self.delay[i].tick(frame[i] * self.level[i]);
            }
        }
    }

    pub fn reset(&mut self) {
        self.delay.iter_mut().for_each(DelayLine::reset);
        for f in self.hp.iter_mut().chain(self.lp.iter_mut()) {
            f.iter_mut().for_each(Biquad::reset);
        }
    }
}

/// Adjacent pair of speakers (by azimuth) around `az`, and the pan position
/// `t` (0 = first, 1 = second) between them.
fn pair_for(ring: &[(usize, Position)], az: f32) -> (usize, usize, f32) {
    let norm = |a: f32| a.rem_euclid(360.0);
    let mut sorted: Vec<(usize, f32)> = ring
        .iter()
        .map(|(i, p)| (*i, norm(p.azimuth_deg)))
        .collect();
    sorted.sort_by(|a, b| a.1.total_cmp(&b.1));
    let target = norm(az);
    for k in 0..sorted.len() {
        let (ia, aa) = sorted[k];
        let (ib, mut ab) = sorted[(k + 1) % sorted.len()];
        if ab <= aa {
            ab += 360.0;
        }
        let mut t_az = target;
        if t_az < aa {
            t_az += 360.0;
        }
        if t_az >= aa && t_az <= ab {
            let span = (ab - aa).max(1e-3);
            return (ia, ib, (t_az - aa) / span);
        }
    }
    (sorted[0].0, sorted[0].0, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speakers::{BL, FL, TFL};

    fn set(chs: &[Channel]) -> ChannelSet {
        ChannelSet::of(chs)
    }

    const S51: [Channel; 6] = [
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::Lfe,
        Channel::SideLeft,
        Channel::SideRight,
    ];

    #[test]
    fn present_channels_route_directly() {
        let out = SpeakerOut::new(48_000.0, set(&S51), &GlobalParams::default());
        let fl = out
            .channels
            .iter()
            .position(|c| *c == Channel::FrontLeft)
            .unwrap();
        assert_eq!(out.matrix[FL][fl], 1.0);
        assert_eq!(out.matrix[FL].iter().sum::<f32>(), 1.0);
    }

    #[test]
    fn missing_back_left_pans_to_side_left() {
        let out = SpeakerOut::new(48_000.0, set(&S51), &GlobalParams::default());
        let row = &out.matrix[BL];
        let sl = out
            .channels
            .iter()
            .position(|c| *c == Channel::SideLeft)
            .unwrap();
        let loudest = row
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap()
            .0;
        assert_eq!(loudest, sl);
        let power: f32 = row.iter().map(|g| g * g).sum();
        assert!((power - 1.0).abs() < 1e-4, "constant power: {power}");
    }

    #[test]
    fn missing_height_folds_down_quieter() {
        let out = SpeakerOut::new(48_000.0, set(&S51), &GlobalParams::default());
        let power: f32 = out.matrix[TFL].iter().map(|g| g * g).sum();
        assert!((power - 0.5).abs() < 1e-4);
    }

    #[test]
    fn virtualize_off_drops_missing() {
        let g = GlobalParams {
            virtualize_missing: false,
            ..GlobalParams::default()
        };
        let out = SpeakerOut::new(48_000.0, set(&S51), &g);
        assert!(out.matrix[BL].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn no_sub_sends_lfe_to_fronts() {
        let out = SpeakerOut::new(
            48_000.0,
            set(&[Channel::FrontLeft, Channel::FrontRight]),
            &GlobalParams::default(),
        );
        assert!(
            out.lfe_matrix
                .iter()
                .all(|g| (*g - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6)
        );
    }
}
