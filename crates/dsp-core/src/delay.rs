// SPDX-License-Identifier: AGPL-3.0-only
//! Integer delay lines and Schroeder all-pass decorrelators.

/// Fixed-capacity integer-sample delay line.
#[derive(Debug, Clone)]
pub struct DelayLine {
    buf: Vec<f32>,
    pos: usize,
    delay: usize,
}

impl DelayLine {
    /// Allocate for delays up to `max_delay` samples.
    pub fn new(max_delay: usize) -> Self {
        Self {
            buf: vec![0.0; max_delay + 1],
            pos: 0,
            delay: 0,
        }
    }

    /// Set the delay in samples (clamped to capacity). Not glitch-free.
    pub fn set_delay(&mut self, samples: usize) {
        self.delay = samples.min(self.buf.len() - 1);
    }

    #[inline]
    pub fn delay(&self) -> usize {
        self.delay
    }

    /// Read the sample written `delay` ticks ago without advancing.
    #[inline]
    pub fn read(&self) -> f32 {
        let n = self.buf.len();
        self.buf[(self.pos + n - self.delay) % n]
    }

    /// Write `x`, return the delayed sample.
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        self.buf[self.pos] = x;
        let y = self.read();
        self.pos = (self.pos + 1) % self.buf.len();
        y
    }

    pub fn process(&mut self, block: &mut [f32]) {
        for s in block {
            *s = self.tick(*s);
        }
    }

    pub fn reset(&mut self) {
        self.buf.iter_mut().for_each(|s| *s = 0.0);
    }
}

/// Schroeder all-pass: flat magnitude, smeared phase. Chains of these with
/// mutually prime delays decorrelate a signal without colouring it.
#[derive(Debug, Clone)]
pub struct Allpass {
    line: DelayLine,
    g: f32,
}

impl Allpass {
    pub fn new(delay: usize, g: f32) -> Self {
        let mut line = DelayLine::new(delay.max(1));
        line.set_delay(delay.max(1));
        Self { line, g }
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        // v[n] = x[n] + g·v[n−D];  y[n] = −g·v[n] + v[n−D]
        let delayed = self.line.read();
        let v = x + self.g * delayed;
        self.line.tick(v);
        delayed - self.g * v
    }

    pub fn reset(&mut self) {
        self.line.reset();
    }
}

/// A short chain of all-passes. Different `seed`s give mutually decorrelated
/// outputs from the same input.
#[derive(Debug, Clone)]
pub struct Decorrelator {
    stages: Vec<Allpass>,
}

impl Decorrelator {
    pub fn new(sample_rate: f32, seed: usize) -> Self {
        // Prime-ish delays in milliseconds, rotated by seed.
        const MS: [f32; 6] = [1.31, 2.27, 3.13, 4.07, 5.21, 6.43];
        let stages = (0..3)
            .map(|i| {
                let ms = MS[(seed * 2 + i) % MS.len()] * (1.0 + 0.07 * seed as f32);
                Allpass::new((ms * 1e-3 * sample_rate).round() as usize, 0.5)
            })
            .collect();
        Self { stages }
    }

    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        self.stages.iter_mut().fold(x, |s, ap| ap.tick(s))
    }

    pub fn reset(&mut self) {
        self.stages.iter_mut().for_each(Allpass::reset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_line_delays() {
        let mut d = DelayLine::new(10);
        d.set_delay(3);
        let out: Vec<f32> = (1..=6).map(|i| d.tick(i as f32)).collect();
        assert_eq!(out, vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0]);
    }

    #[test]
    fn zero_delay_is_passthrough() {
        let mut d = DelayLine::new(4);
        assert_eq!(d.tick(5.0), 5.0);
    }

    #[test]
    fn allpass_preserves_energy() {
        let mut ap = Decorrelator::new(48_000.0, 1);
        let mut e_out = 0.0f64;
        for n in 0..48_000 {
            let x = if n == 0 { 1.0 } else { 0.0 };
            let y = ap.tick(x);
            e_out += f64::from(y * y);
        }
        assert!((e_out - 1.0).abs() < 1e-3, "energy {e_out}");
    }
}
