// SPDX-License-Identifier: AGPL-3.0-only
//! Stereo-linked look-ahead peak limiter (plan section 7.2: always on).

/// Look-ahead peak limiter for up to [`Limiter::MAX_CHANNELS`] linked
/// channels.
///
/// For each incoming frame it works out the gain that frame needs, takes
/// the smallest such gain over the look-ahead window, lets it recover
/// with the release time, then averages it over the window. The audio is
/// delayed by the window, so the gain has finished coming down, smoothly,
/// exactly when the peak that needs it comes out: nothing is left over to
/// clip (hard clipping is heard as crackles and pops on loud music).
#[derive(Debug, Clone)]
pub struct Limiter {
    ceiling: f32,
    lookahead: usize,
    release_coeff: f32,
    /// Audio delay line, interleaved.
    buf: Vec<f32>,
    channels: usize,
    pos: usize,
    /// Sliding minimum of the needed gains: a ring of (gain, frame index)
    /// kept increasing from front to back (monotonic queue).
    queue: Vec<(f32, u64)>,
    q_head: usize,
    q_len: usize,
    frame: u64,
    /// The minimum, with release applied.
    released: f32,
    /// Box average of `released` over the window.
    ring: Vec<f32>,
    sum: f64,
    gain: f32,
}

impl Limiter {
    pub const MAX_CHANNELS: usize = 16;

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
            buf: vec![0.0; lookahead * channels],
            channels,
            pos: 0,
            queue: vec![(1.0, 0); lookahead + 1],
            q_head: 0,
            q_len: 0,
            frame: 0,
            released: 1.0,
            ring: vec![1.0; lookahead],
            sum: lookahead as f64,
            gain: 1.0,
        }
    }

    pub fn latency(&self) -> usize {
        self.lookahead
    }

    pub fn gain_reduction_db(&self) -> f32 {
        20.0 * self.gain.max(1e-9).log10()
    }

    pub fn process_interleaved(&mut self, data: &mut [f32]) {
        let ch = self.channels;
        assert_eq!(data.len() % ch, 0);
        let l = self.lookahead;
        let cap = self.queue.len();
        for frame in data.chunks_exact_mut(ch) {
            let peak = frame.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            let need = if peak > self.ceiling {
                self.ceiling / peak
            } else {
                1.0
            };

            // Sliding minimum over this frame and the `l` before it.
            let n = self.frame;
            while self.q_len > 0 {
                let back = (self.q_head + self.q_len - 1) % cap;
                if self.queue[back].0 >= need {
                    self.q_len -= 1;
                } else {
                    break;
                }
            }
            self.queue[(self.q_head + self.q_len) % cap] = (need, n);
            self.q_len += 1;
            while n - self.queue[self.q_head].1 > l as u64 {
                self.q_head = (self.q_head + 1) % cap;
                self.q_len -= 1;
            }
            let min = self.queue[self.q_head].0;
            self.frame += 1;

            self.released = if min < self.released {
                min
            } else {
                min + (self.released - min) * self.release_coeff
            };
            // Box average over the window (f64 sum: no drift).
            let slot = self.pos;
            self.sum += f64::from(self.released) - f64::from(self.ring[slot]);
            self.ring[slot] = self.released;
            self.gain = (self.sum / l as f64) as f32;

            let base = slot * ch;
            for (c, s) in frame.iter_mut().enumerate() {
                let delayed = self.buf[base + c];
                self.buf[base + c] = *s;
                // The clamp only guards against rounding.
                *s = (delayed * self.gain).clamp(-self.ceiling, self.ceiling);
            }
            self.pos = (slot + 1) % l;
        }
    }

    pub fn reset(&mut self) {
        self.buf.iter_mut().for_each(|s| *s = 0.0);
        self.ring.iter_mut().for_each(|g| *g = 1.0);
        self.sum = self.lookahead as f64;
        self.q_head = 0;
        self.q_len = 0;
        self.frame = 0;
        self.released = 1.0;
        self.gain = 1.0;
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
    fn loud_peaks_are_turned_down_not_clipped() {
        // A burst well over the ceiling must come out as a smoothly scaled
        // copy of itself. Clipping shows up as the output/input ratio
        // jumping on the samples that hit the ceiling.
        let mut lim = Limiter::new(1, 48_000.0, -1.0, 1.0, 80.0);
        let la = lim.latency();
        let ceiling = 10f32.powf(-1.0 / 20.0);
        let input: Vec<f32> = (0..9600)
            .map(|i| {
                let env = if (2400..4800).contains(&i) { 2.5 } else { 0.4 };
                env * (i as f32 * 0.07).sin()
            })
            .collect();
        let mut data = input.clone();
        lim.process_interleaved(&mut data);
        let ratio: Vec<(usize, f32)> = (la..data.len())
            .filter(|&i| input[i - la].abs() > 0.05)
            .map(|i| (i, data[i] / input[i - la]))
            .collect();
        for w in ratio.windows(2) {
            let ((i, a), (j, b)) = (w[0], w[1]);
            let per_sample = (b - a).abs() / (j - i) as f32;
            // A smooth ramp from 1 to the 0.36 this burst needs over the 48-sample
            // window moves about 0.013 per sample.
            assert!(
                per_sample < 0.025,
                "gain jumped {a} -> {b} at {j}: clipping"
            );
        }
        let max = data.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(max <= ceiling + 1e-6, "over the ceiling: {max}");
        assert!(
            max > ceiling * 0.9,
            "but it gets close to the ceiling: {max}"
        );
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
