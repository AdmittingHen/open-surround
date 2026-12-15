// SPDX-License-Identifier: AGPL-3.0-only
//! Uniformly partitioned overlap-save FFT convolution.
//!
//! The design lets many sources share frequency-domain accumulators: each
//! source keeps an [`InputHistory`] (its recent input spectra), each filter is
//! a [`FilterSpectra`], and products are summed into an [`OutputAccumulator`]
//! that is turned back into samples with a single inverse FFT. Rendering 12
//! virtual speakers to two ears therefore costs 12 forward FFTs + 2 inverse
//! FFTs per block, regardless of the number of speakers per ear.
//!
//! Latency equals the partition (block) length. All `process`-path methods are
//! allocation-free; constructors and `set_*` methods allocate.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

/// Shared FFT plan for one partition length `B` (FFT size `2B`).
#[derive(Clone)]
pub struct ConvPlan {
    block: usize,
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
}

impl std::fmt::Debug for ConvPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConvPlan")
            .field("block", &self.block)
            .finish()
    }
}

impl ConvPlan {
    /// # Panics
    /// If `block` is zero.
    pub fn new(block: usize) -> Self {
        assert!(block > 0, "block length must be positive");
        let mut planner = RealFftPlanner::<f32>::new();
        Self {
            block,
            r2c: planner.plan_fft_forward(2 * block),
            c2r: planner.plan_fft_inverse(2 * block),
        }
    }

    #[inline]
    pub fn block(&self) -> usize {
        self.block
    }

    #[inline]
    fn bins(&self) -> usize {
        self.block + 1
    }

    fn scratch_len(&self) -> usize {
        self.r2c
            .get_scratch_len()
            .max(self.c2r.get_scratch_len())
            .max(1)
    }
}

/// Spectra of an impulse response split into partitions of length `B`.
#[derive(Debug, Clone)]
pub struct FilterSpectra {
    parts: Vec<Vec<Complex32>>,
}

impl FilterSpectra {
    pub fn new(plan: &ConvPlan, impulse_response: &[f32]) -> Self {
        let b = plan.block;
        let count = impulse_response.len().div_ceil(b).max(1);
        let mut time = vec![0f32; 2 * b];
        let mut scratch = vec![Complex32::default(); plan.scratch_len()];
        let mut parts = Vec::with_capacity(count);
        for k in 0..count {
            time.iter_mut().for_each(|s| *s = 0.0);
            let start = k * b;
            let end = (start + b).min(impulse_response.len());
            if start < end {
                time[..end - start].copy_from_slice(&impulse_response[start..end]);
            }
            let mut spec = vec![Complex32::default(); plan.bins()];
            plan.r2c
                .process_with_scratch(&mut time, &mut spec, &mut scratch)
                .expect("buffer sizes match plan");
            parts.push(spec);
        }
        Self { parts }
    }

    #[inline]
    pub fn partitions(&self) -> usize {
        self.parts.len()
    }
}

/// Frequency-domain delay line of one input signal.
#[derive(Debug, Clone)]
pub struct InputHistory {
    plan: ConvPlan,
    fdl: Vec<Vec<Complex32>>,
    newest: usize,
    time: Vec<f32>,
    work: Vec<f32>,
    scratch: Vec<Complex32>,
}

impl InputHistory {
    /// `max_partitions` must be at least the partition count of every filter
    /// this input will be convolved with.
    pub fn new(plan: &ConvPlan, max_partitions: usize) -> Self {
        let max_partitions = max_partitions.max(1);
        Self {
            plan: plan.clone(),
            fdl: vec![vec![Complex32::default(); plan.bins()]; max_partitions],
            newest: 0,
            time: vec![0.0; 2 * plan.block],
            work: vec![0.0; 2 * plan.block],
            scratch: vec![Complex32::default(); plan.scratch_len()],
        }
    }

    /// Push one block of exactly `B` input samples.
    ///
    /// # Panics
    /// If `block.len()` differs from the plan's block length.
    pub fn push(&mut self, block: &[f32]) {
        let b = self.plan.block;
        assert_eq!(block.len(), b, "input block length must equal plan block");
        // time = [previous block, current block]
        self.time.copy_within(b.., 0);
        self.time[b..].copy_from_slice(block);
        self.newest = (self.newest + 1) % self.fdl.len();
        // realfft overwrites its input, so transform a copy.
        self.work.copy_from_slice(&self.time);
        self.plan
            .r2c
            .process_with_scratch(
                &mut self.work,
                &mut self.fdl[self.newest],
                &mut self.scratch,
            )
            .expect("buffer sizes match plan");
    }

    /// Accumulate `input ⊛ filter` (scaled by `gain`) into `acc`.
    pub fn mac(&self, filter: &FilterSpectra, gain: f32, acc: &mut OutputAccumulator) {
        let n = self.fdl.len();
        for (k, part) in filter.parts.iter().enumerate().take(n) {
            let x = &self.fdl[(self.newest + n - k) % n];
            for ((a, &xv), &hv) in acc.spec.iter_mut().zip(x).zip(part) {
                *a += xv * hv * gain;
            }
        }
    }

    /// Clear all history (e.g. after a stream restart).
    pub fn reset(&mut self) {
        self.time.iter_mut().for_each(|s| *s = 0.0);
        for spec in &mut self.fdl {
            spec.iter_mut().for_each(|c| *c = Complex32::default());
        }
    }
}

/// Frequency-domain accumulator for one output channel.
#[derive(Debug, Clone)]
pub struct OutputAccumulator {
    plan: ConvPlan,
    spec: Vec<Complex32>,
    time: Vec<f32>,
    scratch: Vec<Complex32>,
}

impl OutputAccumulator {
    pub fn new(plan: &ConvPlan) -> Self {
        Self {
            plan: plan.clone(),
            spec: vec![Complex32::default(); plan.bins()],
            time: vec![0.0; 2 * plan.block],
            scratch: vec![Complex32::default(); plan.scratch_len()],
        }
    }

    /// Convert the accumulated spectrum to `B` output samples, **adding** them
    /// to `out`, then clear the accumulator.
    ///
    /// # Panics
    /// If `out.len()` differs from the plan's block length.
    pub fn finish_add(&mut self, out: &mut [f32]) {
        let b = self.plan.block;
        assert_eq!(out.len(), b, "output block length must equal plan block");
        // DC and Nyquist bins of a real signal's spectrum are real.
        self.spec[0].im = 0.0;
        self.spec[b].im = 0.0;
        self.plan
            .c2r
            .process_with_scratch(&mut self.spec, &mut self.time, &mut self.scratch)
            .expect("buffer sizes match plan");
        let scale = 1.0 / (2 * b) as f32;
        for (o, &t) in out.iter_mut().zip(&self.time[b..]) {
            *o += t * scale;
        }
        self.spec.iter_mut().for_each(|c| *c = Complex32::default());
    }
}

/// Convenience single-input, single-output convolver (used in tests and for
/// simple filters).
#[derive(Debug, Clone)]
pub struct Convolver {
    input: InputHistory,
    filter: FilterSpectra,
    acc: OutputAccumulator,
}

impl Convolver {
    pub fn new(block: usize, impulse_response: &[f32]) -> Self {
        let plan = ConvPlan::new(block);
        let filter = FilterSpectra::new(&plan, impulse_response);
        Self {
            input: InputHistory::new(&plan, filter.partitions()),
            acc: OutputAccumulator::new(&plan),
            filter,
        }
    }

    /// Process one block in place.
    pub fn process(&mut self, block: &mut [f32]) {
        self.input.push(block);
        self.input.mac(&self.filter, 1.0, &mut self.acc);
        block.iter_mut().for_each(|s| *s = 0.0);
        self.acc.finish_add(block);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(x: &[f32], h: &[f32]) -> Vec<f32> {
        let mut y = vec![0.0; x.len()];
        for n in 0..x.len() {
            let mut acc = 0.0f64;
            for (k, &hk) in h.iter().enumerate() {
                if n >= k {
                    acc += f64::from(x[n - k]) * f64::from(hk);
                }
            }
            y[n] = acc as f32;
        }
        y
    }

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
            })
            .collect()
    }

    #[test]
    fn matches_direct_convolution() {
        for (block, ir_len) in [(64, 1), (64, 64), (64, 200), (128, 513), (32, 7)] {
            let x = noise(block * 20, 1);
            let h = noise(ir_len, 2);
            let expected = direct(&x, &h);
            let mut conv = Convolver::new(block, &h);
            let mut got = Vec::new();
            for chunk in x.chunks(block) {
                let mut b = chunk.to_vec();
                conv.process(&mut b);
                got.extend(b);
            }
            let err = expected
                .iter()
                .zip(&got)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0f32, f32::max);
            assert!(err < 1e-3, "block {block} ir {ir_len}: max error {err}");
        }
    }

    #[test]
    fn shared_accumulator_sums_sources() {
        let block = 64;
        let plan = ConvPlan::new(block);
        let (h1, h2) = (noise(100, 3), noise(70, 4));
        let (f1, f2) = (
            FilterSpectra::new(&plan, &h1),
            FilterSpectra::new(&plan, &h2),
        );
        let mut in1 = InputHistory::new(&plan, 2);
        let mut in2 = InputHistory::new(&plan, 2);
        let mut acc = OutputAccumulator::new(&plan);
        let (x1, x2) = (noise(block * 8, 5), noise(block * 8, 6));
        let mut got = Vec::new();
        for (c1, c2) in x1.chunks(block).zip(x2.chunks(block)) {
            in1.push(c1);
            in2.push(c2);
            in1.mac(&f1, 1.0, &mut acc);
            in2.mac(&f2, 0.5, &mut acc);
            let mut out = vec![0.0; block];
            acc.finish_add(&mut out);
            got.extend(out);
        }
        let e1 = direct(&x1, &h1);
        let e2 = direct(&x2, &h2);
        for i in 0..got.len() {
            let want = e1[i] + 0.5 * e2[i];
            assert!((got[i] - want).abs() < 1e-3, "sample {i}");
        }
    }
}
