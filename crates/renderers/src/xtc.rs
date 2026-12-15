// SPDX-License-Identifier: AGPL-3.0-only
//! Recursive crosstalk cancellation for "Stereo speakers" mode (plan 7.3).
//!
//! Each speaker also reaches the far ear, slightly later and duller. We
//! subtract a delayed, band-limited, attenuated copy of the opposite output so
//! the binaural cues survive playback over two speakers:
//!
//! `yL[n] = bL[n] − g·F(yR[n−Δ])`, `yR[n] = bR[n] − g·F(yL[n−Δ])`
//!
//! `Δ` is the extra path to the far ear (Woodworth), `F` a band-pass that
//! keeps cancellation away from the bass (avoids large low-frequency boosts).

use dsp_core::biquad::{BUTTERWORTH_Q, Biquad, FilterKind};
use dsp_core::delay::DelayLine;

const HEAD_RADIUS_M: f32 = 0.0875;
const SPEED_OF_SOUND: f32 = 343.0;

#[derive(Debug, Clone)]
pub struct Crosstalk {
    sample_rate: f32,
    lines: [DelayLine; 2],
    hp: [Biquad; 2],
    lp: [Biquad; 2],
    gain: f32,
    angle_deg: f32,
}

impl Crosstalk {
    pub fn new(sample_rate: f32) -> Self {
        let hp = Biquad::design(FilterKind::HighPass, 250.0, BUTTERWORTH_Q, sample_rate);
        let lp = Biquad::design(FilterKind::LowPass, 5000.0, BUTTERWORTH_Q, sample_rate);
        let max = (0.002 * sample_rate) as usize;
        let mut x = Self {
            sample_rate,
            lines: [DelayLine::new(max), DelayLine::new(max)],
            hp: [hp, hp],
            lp: [lp, lp],
            gain: 0.0,
            angle_deg: -1.0,
        };
        x.configure(30.0, 0.7);
        x
    }

    /// `angle_deg`: each speaker's angle from centre; `strength` 0..1.
    pub fn configure(&mut self, angle_deg: f32, strength: f32) {
        self.gain = 0.9 * strength.clamp(0.0, 1.0);
        if (angle_deg - self.angle_deg).abs() > 1e-3 {
            self.angle_deg = angle_deg;
            let th = angle_deg.to_radians();
            let dt = HEAD_RADIUS_M / SPEED_OF_SOUND * (th + th.sin());
            let d = ((dt * self.sample_rate).round() as usize).max(1);
            self.lines.iter_mut().for_each(|l| l.set_delay(d));
        }
    }

    /// Path difference in samples (for tests and the capability panel).
    pub fn delay_samples(&self) -> usize {
        self.lines[0].delay()
    }

    pub fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::reset);
        self.hp.iter_mut().for_each(Biquad::reset);
        self.lp.iter_mut().for_each(Biquad::reset);
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.gain == 0.0 {
            return;
        }
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let from_r = self.lp[0].tick(self.hp[0].tick(self.lines[1].read()));
            let from_l = self.lp[1].tick(self.hp[1].tick(self.lines[0].read()));
            let yl = *l - self.gain * from_r;
            let yr = *r - self.gain * from_l;
            self.lines[0].tick(yl);
            self.lines[1].tick(yr);
            *l = yl;
            *r = yr;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_matches_head_geometry() {
        let x = Crosstalk::new(48_000.0);
        // ~0.26 ms at 30° → ~12–13 samples at 48 kHz.
        assert!(
            (11..=14).contains(&x.delay_samples()),
            "{}",
            x.delay_samples()
        );
    }

    #[test]
    fn stable_on_noise_at_full_strength() {
        let mut x = Crosstalk::new(48_000.0);
        x.configure(10.0, 1.0);
        let mut s = 1u32;
        let mut l = vec![0.0f32; 96_000];
        let mut r = vec![0.0f32; 96_000];
        for i in 0..l.len() {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            l[i] = (s >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
            r[i] = -l[i];
        }
        x.process(&mut l, &mut r);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak.is_finite() && peak < 5.0, "peak {peak}");
    }

    #[test]
    fn zero_strength_is_bypass() {
        let mut x = Crosstalk::new(48_000.0);
        x.configure(30.0, 0.0);
        let mut l = vec![0.3, -0.2, 0.1];
        let mut r = vec![0.0, 0.5, -0.5];
        x.process(&mut l, &mut r);
        assert_eq!(l, vec![0.3, -0.2, 0.1]);
        assert_eq!(r, vec![0.0, 0.5, -0.5]);
    }
}
