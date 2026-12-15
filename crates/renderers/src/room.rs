// SPDX-License-Identifier: AGPL-3.0-only
//! Small feedback-delay-network room ("Room size" / "Room mix" sliders).
//! Adds a sense of space that helps the virtual speakers sound outside the
//! head. Mono send in, decorrelated stereo out.

use dsp_core::biquad::{BUTTERWORTH_Q, Biquad, FilterKind};
use dsp_core::delay::DelayLine;

const LINES: usize = 4;
/// Base delay lengths in ms (mutually prime at 48 kHz).
const BASE_MS: [f32; LINES] = [21.5, 27.6, 31.7, 37.5];

#[derive(Debug, Clone)]
pub struct Room {
    sample_rate: f32,
    lines: [DelayLine; LINES],
    damping: [Biquad; LINES],
    feedback: [f32; LINES],
    pre_hpf: Biquad,
    size: f32,
}

impl Room {
    pub fn new(sample_rate: f32) -> Self {
        let max = (BASE_MS[LINES - 1] * 1.6 * 1e-3 * sample_rate).ceil() as usize + 1;
        let damp = Biquad::design(FilterKind::LowPass, 6000.0, BUTTERWORTH_Q, sample_rate);
        let mut room = Self {
            sample_rate,
            lines: std::array::from_fn(|_| DelayLine::new(max)),
            damping: [damp; LINES],
            feedback: [0.0; LINES],
            pre_hpf: Biquad::design(FilterKind::HighPass, 150.0, BUTTERWORTH_Q, sample_rate),
            size: -1.0,
        };
        room.set_size(0.35);
        room
    }

    /// `size` 0..1 → delay scale 0.6–1.6 and RT60 0.25–1.2 s.
    pub fn set_size(&mut self, size: f32) {
        let size = size.clamp(0.0, 1.0);
        if (size - self.size).abs() < 1e-4 {
            return;
        }
        self.size = size;
        let scale = 0.6 + size;
        let rt60 = 0.25 + 0.95 * size;
        for i in 0..LINES {
            let len = (BASE_MS[i] * scale * 1e-3 * self.sample_rate).round() as usize;
            self.lines[i].set_delay(len.max(1));
            // Gain per pass for −60 dB after rt60 seconds.
            self.feedback[i] = 10f32.powf(-3.0 * len as f32 / (rt60 * self.sample_rate));
        }
    }

    pub fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::reset);
        self.damping.iter_mut().for_each(Biquad::reset);
        self.pre_hpf.reset();
    }

    /// Process a mono send into stereo wet output (overwrites `left`/`right`).
    pub fn process(&mut self, send: &[f32], left: &mut [f32], right: &mut [f32]) {
        for ((&x, l), r) in send.iter().zip(left.iter_mut()).zip(right.iter_mut()) {
            let x = self.pre_hpf.tick(x);
            let outs: [f32; LINES] = std::array::from_fn(|i| self.lines[i].read());
            // 4×4 Hadamard mix (orthogonal, energy preserving).
            let h = [
                outs[0] + outs[1] + outs[2] + outs[3],
                outs[0] - outs[1] + outs[2] - outs[3],
                outs[0] + outs[1] - outs[2] - outs[3],
                outs[0] - outs[1] - outs[2] + outs[3],
            ];
            for i in 0..LINES {
                let fb = self.damping[i].tick(h[i] * 0.5) * self.feedback[i];
                self.lines[i].tick(x + fb);
            }
            *l = outs[0] + outs[2];
            *r = outs[1] + outs[3];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decays_and_stays_finite() {
        let mut room = Room::new(48_000.0);
        room.set_size(1.0);
        let n = 48_000 * 3;
        let mut send = vec![0.0f32; n];
        send[0] = 1.0;
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        room.process(&send, &mut l, &mut r);
        assert!(l.iter().chain(&r).all(|s| s.is_finite()));
        let early: f32 = l[..48_000].iter().map(|s| s * s).sum();
        let late: f32 = l[2 * 48_000..].iter().map(|s| s * s).sum();
        assert!(early > 0.0);
        assert!(late < early * 1e-4, "tail must decay: {late} vs {early}");
    }

    #[test]
    fn outputs_are_decorrelated() {
        let mut room = Room::new(48_000.0);
        let n = 48_000;
        let mut send = vec![0.0f32; n];
        send[0] = 1.0;
        let (mut l, mut r) = (vec![0.0; n], vec![0.0; n]);
        room.process(&send, &mut l, &mut r);
        let dot: f32 = l.iter().zip(&r).map(|(a, b)| a * b).sum();
        let el: f32 = l.iter().map(|s| s * s).sum();
        let er: f32 = r.iter().map(|s| s * s).sum();
        let corr = dot / (el * er).sqrt();
        assert!(corr.abs() < 0.5, "correlation {corr}");
    }
}
