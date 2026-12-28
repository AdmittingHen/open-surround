// SPDX-License-Identifier: AGPL-3.0-only
//! Live figures for one app's info view, written lock-free by the audio
//! thread for the app being inspected (and nothing for the others).

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use dsp_core::DEVICE_CHANNELS;
use renderers::Engine;
use renderers::speakers::SLOTS;

use crate::multi::AppKey;
use crate::status::{MAX_DYN, MAX_OUT};

/// Samples of the before/after dynamic EQ signals kept for the spectrum.
pub const SCOPE: usize = 8192;
const NOBODY: u32 = u32::MAX;

fn st(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed);
}

fn ld(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}

/// Shared between the audio thread and the UI.
#[derive(Debug)]
pub struct Insight {
    key: AtomicU32,
    blocks: AtomicU64,
    in_peak: [AtomicU32; DEVICE_CHANNELS],
    out_peak: [AtomicU32; MAX_OUT],
    out_channels: AtomicU8,
    slot_in: [AtomicU32; SLOTS],
    slot_out: [AtomicU32; SLOTS],
    surround: AtomicBool,
    placed: AtomicBool,
    passthrough: AtomicBool,
    dyn_gain: [AtomicU32; MAX_DYN],
    dyn_freq: [AtomicU32; MAX_DYN],
    dyn_bands: AtomicU8,
    limiter_db: AtomicU32,
    volume: AtomicU32,
    speed: AtomicU32,
    cuts: AtomicU32,
    pre: Box<[AtomicU32]>,
    post: Box<[AtomicU32]>,
    write: AtomicUsize,
}

impl Default for Insight {
    fn default() -> Self {
        let z = || AtomicU32::new(0);
        Self {
            key: AtomicU32::new(NOBODY),
            blocks: AtomicU64::new(0),
            in_peak: std::array::from_fn(|_| z()),
            out_peak: std::array::from_fn(|_| z()),
            out_channels: AtomicU8::new(2),
            slot_in: std::array::from_fn(|_| z()),
            slot_out: std::array::from_fn(|_| z()),
            surround: AtomicBool::new(false),
            placed: AtomicBool::new(false),
            passthrough: AtomicBool::new(false),
            dyn_gain: std::array::from_fn(|_| z()),
            dyn_freq: std::array::from_fn(|_| z()),
            dyn_bands: AtomicU8::new(0),
            limiter_db: z(),
            volume: AtomicU32::new(1.0f32.to_bits()),
            speed: AtomicU32::new(1.0f32.to_bits()),
            cuts: AtomicU32::new(0),
            pre: (0..SCOPE).map(|_| z()).collect(),
            post: (0..SCOPE).map(|_| z()).collect(),
            write: AtomicUsize::new(0),
        }
    }
}

/// A copy for the UI.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InsightSnapshot {
    /// The stream being looked at (`None`: nothing yet).
    pub key: Option<AppKey>,
    /// Blocks seen since it was picked (0: no audio yet).
    pub blocks: u64,
    /// The app's own channels (device order), peak.
    pub in_peak: [f32; DEVICE_CHANNELS],
    /// What it sends to the output, after its volume, peak per channel.
    pub out_peak: Vec<f32>,
    /// Mean square per virtual speaker slot: as it came in, and as
    /// surround placed it (smoothed over a few blocks).
    pub slot_in: [f32; SLOTS],
    pub slot_out: [f32; SLOTS],
    pub surround: bool,
    pub placed: bool,
    pub passthrough: bool,
    /// Dynamic EQ bands now: (centre Hz, gain dB).
    pub dynamic: Vec<(f32, f32)>,
    pub limiter_db: f32,
    pub volume: f32,
    /// How fast its audio is played to keep up with the output's clock
    /// (1.0: the clocks agree), and pile-ups cut since it was picked.
    pub speed: f32,
    pub cuts: u32,
    /// The latest samples (mono) before and after the dynamic EQ, oldest
    /// first, equal lengths.
    pub before_dynamic: Vec<f32>,
    pub after_dynamic: Vec<f32>,
}

impl Insight {
    /// Look at this stream from now on (`None`: stop).
    pub fn inspect(&self, key: Option<AppKey>) {
        let k = key.unwrap_or(NOBODY);
        if self.key.swap(k, Ordering::Relaxed) != k {
            self.blocks.store(0, Ordering::Relaxed);
            self.cuts.store(0, Ordering::Relaxed);
            for a in self.slot_in.iter().chain(&self.slot_out) {
                st(a, 0.0);
            }
            for a in self.pre.iter().chain(self.post.iter()) {
                st(a, 0.0);
            }
        }
    }

    pub(crate) fn wants(&self, key: AppKey) -> bool {
        self.key.load(Ordering::Relaxed) == key
    }

    /// One block of the inspected app (audio thread).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record(
        &self,
        timing: (f64, bool),
        input: &[f32],
        output: &[f32],
        out_ch: usize,
        volume: f32,
        passthrough: bool,
        engine: Option<&Engine>,
    ) {
        const DECAY: f32 = 0.85;
        const SMOOTH: f32 = 0.7;
        let frames = input.len() / DEVICE_CHANNELS;
        for c in 0..DEVICE_CHANNELS {
            let p = (0..frames)
                .map(|f| input[f * DEVICE_CHANNELS + c].abs())
                .fold(0.0f32, f32::max);
            st(&self.in_peak[c], p.max(ld(&self.in_peak[c]) * DECAY));
        }
        let n = out_ch.clamp(1, MAX_OUT);
        let of = output.len() / out_ch.max(1);
        for c in 0..n {
            let p = (0..of)
                .map(|f| (output[f * out_ch + c] * volume).abs())
                .fold(0.0f32, f32::max);
            st(&self.out_peak[c], p.max(ld(&self.out_peak[c]) * DECAY));
        }
        self.out_channels.store(n as u8, Ordering::Relaxed);
        self.passthrough.store(passthrough, Ordering::Relaxed);
        st(&self.volume, volume);
        st(&self.speed, timing.0 as f32);
        if timing.1 {
            self.cuts.fetch_add(1, Ordering::Relaxed);
        }

        let view = engine
            .map(Engine::stage_view)
            .filter(|v| v.on && !passthrough);
        if let (Some(v), Some(e)) = (view, engine) {
            for s in 0..SLOTS {
                let a = ld(&self.slot_in[s]);
                st(&self.slot_in[s], v.slot_in[s] + (a - v.slot_in[s]) * SMOOTH);
                let a = ld(&self.slot_out[s]);
                st(
                    &self.slot_out[s],
                    v.slot_out[s] + (a - v.slot_out[s]) * SMOOTH,
                );
            }
            self.surround.store(v.surround, Ordering::Relaxed);
            self.placed.store(v.placed, Ordering::Relaxed);
            let mut d = 0;
            for ((g, f), (sg, sf)) in e
                .dynamic_band_gains_db()
                .zip(e.dynamic_band_freqs())
                .zip(self.dyn_gain.iter().zip(&self.dyn_freq))
            {
                st(sg, g);
                st(sf, f);
                d += 1;
            }
            self.dyn_bands.store(d as u8, Ordering::Relaxed);
            st(&self.limiter_db, e.limiter_reduction_db());
            let mut w = self.write.load(Ordering::Relaxed);
            for (a, b) in v.pre_dynamic.iter().zip(&v.post_dynamic) {
                st(&self.pre[w], *a * volume);
                st(&self.post[w], *b * volume);
                w = (w + 1) % SCOPE;
            }
            self.write.store(w, Ordering::Release);
        } else {
            // Untouched: what goes in is what comes out.
            self.surround.store(false, Ordering::Relaxed);
            self.dyn_bands.store(0, Ordering::Relaxed);
            st(&self.limiter_db, 0.0);
            let mut w = self.write.load(Ordering::Relaxed);
            for f in 0..of {
                let m = (0..out_ch).map(|c| output[f * out_ch + c]).sum::<f32>()
                    / out_ch.max(1) as f32
                    * volume;
                st(&self.pre[w], m);
                st(&self.post[w], m);
                w = (w + 1) % SCOPE;
            }
            self.write.store(w, Ordering::Release);
        }
        self.blocks.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> InsightSnapshot {
        let key = self.key.load(Ordering::Relaxed);
        let n = usize::from(self.out_channels.load(Ordering::Relaxed)).min(MAX_OUT);
        let d = usize::from(self.dyn_bands.load(Ordering::Relaxed)).min(MAX_DYN);
        let w = self.write.load(Ordering::Acquire);
        let ring =
            |r: &[AtomicU32]| -> Vec<f32> { (0..SCOPE).map(|i| ld(&r[(w + i) % SCOPE])).collect() };
        InsightSnapshot {
            key: (key != NOBODY).then_some(key),
            blocks: self.blocks.load(Ordering::Relaxed),
            in_peak: std::array::from_fn(|i| ld(&self.in_peak[i])),
            out_peak: (0..n).map(|i| ld(&self.out_peak[i])).collect(),
            slot_in: std::array::from_fn(|i| ld(&self.slot_in[i])),
            slot_out: std::array::from_fn(|i| ld(&self.slot_out[i])),
            surround: self.surround.load(Ordering::Relaxed),
            placed: self.placed.load(Ordering::Relaxed),
            passthrough: self.passthrough.load(Ordering::Relaxed),
            dynamic: (0..d)
                .map(|i| (ld(&self.dyn_freq[i]), ld(&self.dyn_gain[i])))
                .collect(),
            limiter_db: ld(&self.limiter_db),
            volume: ld(&self.volume),
            speed: ld(&self.speed),
            cuts: self.cuts.load(Ordering::Relaxed),
            before_dynamic: ring(&self.pre),
            after_dynamic: ring(&self.post),
        }
    }
}

impl InsightSnapshot {
    /// How much surround changed where the sound is, 0..1: half the total
    /// difference between the share of sound in each slot before and
    /// after (0: left as it was, 1: all of it moved elsewhere).
    pub fn surround_change(&self) -> f32 {
        let tin: f32 = self.slot_in.iter().sum();
        let tout: f32 = self.slot_out.iter().sum();
        if tin <= 1e-12 || tout <= 1e-12 {
            return 0.0;
        }
        0.5 * self
            .slot_in
            .iter()
            .zip(&self.slot_out)
            .map(|(a, b)| (a / tin - b / tout).abs())
            .sum::<f32>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surround_change_is_zero_when_untouched_and_one_when_all_moved() {
        let mut s = InsightSnapshot::default();
        s.slot_in[0] = 1.0;
        s.slot_out[0] = 2.0;
        assert!(s.surround_change() < 1e-6);
        s.slot_out = [0.0; SLOTS];
        s.slot_out[3] = 1.0;
        assert!((s.surround_change() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn only_the_picked_stream_is_wanted() {
        let i = Insight::default();
        assert!(!i.wants(7));
        i.inspect(Some(7));
        assert!(i.wants(7) && !i.wants(8));
        i.inspect(None);
        assert!(!i.wants(7));
        assert_eq!(i.snapshot().key, None);
    }
}
