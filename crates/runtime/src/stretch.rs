// SPDX-License-Identifier: AGPL-3.0-only
//! Plays a stream a touch faster or slower to follow the output device's
//! clock (single-stream path). Band-limited (the same windowed-sinc
//! interpolator as the per-app feed); an exact, slightly delayed copy
//! while the speed is exactly 1.

use crate::feed::{AHEAD, HIST, PHASES, TAPS, table};

pub(crate) struct Stretch {
    ch: usize,
    table: Vec<f32>,
    buf: Vec<f32>,
    len: usize,
    pos: f64,
}

impl Stretch {
    pub(crate) fn new(ch: usize, block: usize) -> Self {
        let ch = ch.max(1);
        let mut buf = vec![0.0; (2 * block + TAPS + 16) * ch];
        buf[..HIST * ch].fill(0.0);
        Self {
            ch,
            table: table(),
            buf,
            len: HIST,
            pos: HIST as f64,
        }
    }

    /// Most frames one call can produce for a `block`-frame input.
    pub(crate) fn max_out(block: usize) -> usize {
        block + block / 100 + 4
    }

    /// Take `input` (whole frames) and write frames to `out` advancing
    /// `step` input frames per output frame (> 1: fewer frames come out).
    /// Returns how many frames were written.
    pub(crate) fn process(&mut self, input: &[f32], step: f64, out: &mut [f32]) -> usize {
        let ch = self.ch;
        let n_in = input.len() / ch;
        let at = self.len * ch;
        if at + input.len() > self.buf.len() {
            // Never expected (inputs are one block); start over rather than
            // write out of bounds.
            self.len = HIST;
            self.pos = HIST as f64;
            self.buf[..HIST * ch].fill(0.0);
            return 0;
        }
        self.buf[at..at + input.len()].copy_from_slice(input);
        self.len += n_in;
        let cap = out.len() / ch;
        let mut n = 0;
        while n < cap && (self.pos.floor() as usize) + AHEAD < self.len {
            let k = self.pos.floor() as usize;
            let frac = self.pos - k as f64;
            let p = frac * PHASES as f64;
            let pi = (p.floor() as usize).min(PHASES - 1);
            let pf = (p - pi as f64) as f32;
            let (h0, h1) = (
                &self.table[pi * TAPS..(pi + 1) * TAPS],
                &self.table[(pi + 1) * TAPS..(pi + 2) * TAPS],
            );
            let base = (k - HIST) * ch;
            for c in 0..ch {
                let mut acc = 0.0f32;
                for j in 0..TAPS {
                    acc += (h0[j] + (h1[j] - h0[j]) * pf) * self.buf[base + j * ch + c];
                }
                out[n * ch + c] = acc;
            }
            n += 1;
            self.pos += step;
        }
        let keep_from = (self.pos.floor() as usize).saturating_sub(HIST);
        if keep_from > 0 {
            let keep_from = keep_from.min(self.len);
            self.buf.copy_within(keep_from * ch..self.len * ch, 0);
            self.len -= keep_from;
            self.pos -= keep_from as f64;
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_one_is_an_exact_delayed_copy() {
        let mut s = Stretch::new(2, 128);
        let mut out = vec![0.0; Stretch::max_out(128) * 2];
        let mut got = Vec::new();
        for blk in 0..20 {
            let input: Vec<f32> = (0..256).map(|i| (blk * 256 + i) as f32).collect();
            let n = s.process(&input, 1.0, &mut out);
            // The first call holds back the interpolator's look-ahead.
            assert_eq!(n, if blk == 0 { 128 - AHEAD } else { 128 });
            got.extend_from_slice(&out[..n * 2]);
        }
        // Exactly the same samples, in order.
        for (i, v) in got.iter().enumerate() {
            assert_eq!(*v, i as f32, "sample {i}");
        }
    }

    #[test]
    fn a_speed_change_makes_more_or_fewer_frames_and_no_clicks() {
        for step in [1.004f64, 0.996] {
            let mut s = Stretch::new(1, 128);
            let mut out = vec![0.0; Stretch::max_out(128)];
            let mut total = 0usize;
            let mut sig = Vec::new();
            let mut t = 0usize;
            for _ in 0..1000 {
                let input: Vec<f32> = (0..128)
                    .map(|_| {
                        t += 1;
                        (t as f32 * 0.05).sin() * 0.5
                    })
                    .collect();
                let n = s.process(&input, step, &mut out);
                total += n;
                sig.extend_from_slice(&out[..n]);
            }
            let want = (128_000.0 / step) as isize;
            assert!(
                (total as isize - want).abs() < 20,
                "{step}: {total} vs {want}"
            );
            let bend = sig[1000..]
                .windows(3)
                .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
                .fold(0.0f32, f32::max);
            assert!(bend < 0.0015, "{step}: bend {bend}");
        }
    }
}
