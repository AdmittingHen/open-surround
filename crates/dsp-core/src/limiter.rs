// SPDX-License-Identifier: AGPL-3.0-only
//! Stereo-linked look-ahead peak limiter (plan section 7.2: always on).

/// Look-ahead limiter for up to [`Limiter::MAX_CHANNELS`] linked channels.
#[derive(Debug, Clone)]
pub struct Limiter {
    ceiling: f32,
    lookahead: usize,
    release_coeff: f32,
    gain: f32,
    buf: Vec<f32>,
    channels: usize,
    pos: usize,
    // Peak hold over the look-ahead window, recomputed incrementally.
    held: f32,
    hold_left: usize,
}

impl Limiter {
    pub const MAX_CHANNELS: usize = 16;

    /// `ceiling_db` is the maximum output peak, `lookahead_ms` the look-ahead
    /// (adds that much latency), `release_ms` the release time constant.
    pub fn new(
        channels: usize,
        sample_rate: f32,
        ceiling_db: f32,
        lookahead_ms: f32,
        release_ms: f32,
    ) -> Self {
        assert!((1..=Self::MAX_CHANNELS).contains(&channels));
        let lookahead = ((lookahead_ms * 1e-3 * sample_rate).round() as usize).max(1);
        Self {
            ceiling: 10f32.powf(ceiling_db / 20.0),
            lookahead,
            release_coeff: (-1.0 / (release_ms.max(1.0) * 1e-3 * sample_rate)).exp(),
            gain: 1.0,
            buf: vec![0.0; lookahead * channels],
            channels,
            pos: 0,
            held: 0.0,
            hold_left: 0,
        }
    }

    /// Latency in samples.
    pub fn latency(&self) -> usize {
        self.lookahead
    }

    /// Current gain reduction in dB (0 or negative).
    pub fn gain_reduction_db(&self) -> f32 {
        20.0 * self.gain.max(1e-9).log10()
    }

    /// Process interleaved audio in place.
    pub fn process_interleaved(&mut self, data: &mut [f32]) {
        let ch = self.channels;
        assert_eq!(data.len() % ch, 0);
        for frame in data.chunks_exact_mut(ch) {
            let peak = frame.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            // Hold the largest peak seen within the look-ahead window.
            if peak >= self.held || self.hold_left == 0 {
                self.held = peak;
                self.hold_left = self.lookahead;
            } else {
                self.hold_left -= 1;
            }
            let target = if self.held > self.ceiling {
                self.ceiling / self.held
            } else {
                1.0
            };
            // Attack: ramp linearly toward the target across the look-ahead so
            // the gain is fully reduced when the peak leaves the delay line.
            if target < self.gain {
                let step = (self.gain - target) / self.lookahead as f32;
                self.gain = (self.gain - step.max(1e-6)).max(target);
            } else {
                self.gain = target + (self.gain - target) * self.release_coeff;
            }
            let base = self.pos * ch;
            for (c, s) in frame.iter_mut().enumerate() {
                let delayed = self.buf[base + c];
                self.buf[base + c] = *s;
                *s = (delayed * self.gain).clamp(-self.ceiling, self.ceiling);
            }
            self.pos = (self.pos + 1) % self.lookahead;
        }
    }

    pub fn reset(&mut self) {
        self.buf.iter_mut().for_each(|s| *s = 0.0);
        self.gain = 1.0;
        self.held = 0.0;
        self.hold_left = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_exceeds_ceiling() {
        let mut lim = Limiter::new(2, 48_000.0, -1.0, 1.0, 50.0);
        let ceiling = 10f32.powf(-1.0 / 20.0);
        let mut data: Vec<f32> = (0..48_000)
            .flat_map(|i| {
                let x = 3.0 * (i as f32 * 0.05).sin();
                [x, -x * 0.5]
            })
            .collect();
        lim.process_interleaved(&mut data);
        let max = data.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(max <= ceiling + 1e-6, "{max}");
    }

    #[test]
    fn quiet_signal_is_only_delayed() {
        let mut lim = Limiter::new(1, 48_000.0, -1.0, 1.0, 50.0);
        let la = lim.latency();
        let input: Vec<f32> = (0..1000).map(|i| 0.5 * (i as f32 * 0.01).sin()).collect();
        let mut data = input.clone();
        lim.process_interleaved(&mut data);
        for i in la..1000 {
            assert!((data[i] - input[i - la]).abs() < 1e-6);
        }
    }
}
