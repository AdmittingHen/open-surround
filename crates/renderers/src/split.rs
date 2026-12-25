// SPDX-License-Identifier: AGPL-3.0-only
//! Direct / ambient split of a stereo pair, band by band (after Avendano &
//! Jot, "A Frequency-Domain Approach to Multichannel Upmix", JAES 2004, and
//! the primary–ambient model of Merimaa, Goodwin & Jot, AES 2007).
//!
//! A plain matrix upmix (mid to the centre, side to the rears) copies every
//! panned sound into several virtual speakers at different delays; at the
//! ears those copies comb-filter, which sounds hollow and phasey. Here each
//! band of the pair is modelled as one panned source plus uncorrelated,
//! equal-level ambience. Bands that are mostly a panned source stay in the
//! front untouched (all-direct gains sum back to the exact input), and only
//! the uncorrelated part is handed to the rears and heights.
//!
//! Zero latency: the bands come from a complementary filter tree
//! (band = low-pass of what is left, the rest is what remains), so with
//! every gain at 1 the bands add back to the input sample for sample.

use dsp_core::biquad::{BUTTERWORTH_Q, Biquad, FilterKind};

/// Band edges (Hz). Seven bands.
const EDGES: [f32; 6] = [250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0];
const BANDS: usize = EDGES.len() + 1;
/// How long the level and correlation estimates average over (seconds),
/// per band: longer for the low bands, whose estimates are noisier and
/// whose products ripple at twice slow frequencies. Two smoothing stages,
/// so a steady tone's ripple doesn't wobble the gains (that wobble is
/// heard as a vibrating, "underwater" sound).
const AVERAGE_SECS: [f32; BANDS] = [0.3, 0.25, 0.2, 0.15, 0.15, 0.15, 0.15];
/// Below this left/right coherence a band counts as all ambience; above
/// `FULL_COHERENCE` the model is trusted as is. Estimates of truly
/// unrelated sides never come out exactly 0, and without this floor
/// their noise would flicker small direct gains on and off.
const NO_COHERENCE: f32 = 0.15;
const FULL_COHERENCE: f32 = 0.35;
/// Gains are worked out every this many samples and glided in between.
const UPDATE: usize = 16;
/// Below this band power the band is treated as all direct (silence, or
/// a sound just starting), so nothing is pushed backwards by accident.
const SILENT: f32 = 1e-10;

/// One sample of the split.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Split {
    /// The panned (direct) part of the left and right channels.
    pub left_direct: f32,
    pub right_direct: f32,
    /// The same direct sound placed across left, centre and right: each
    /// band's source goes only to the two speakers either side of where
    /// it was panned (a sound halfway left plays from left and centre, not
    /// also from the right). Centred sound plays from the centre at +3 dB
    /// (the level a phantom centre has from two speakers).
    pub front: [f32; 3],
    /// The uncorrelated (ambient) part of each channel.
    pub left_ambient: f32,
    pub right_ambient: f32,
    /// What stays in the front of each channel besides its direct part:
    /// the rest of the channel, so the front always carries all of the
    /// sound (direct plus rest = the input). Ambience is only ever added
    /// behind, never taken from the front: a double-tracked guitar looks
    /// like "ambience" (the two sides don't match), and moving it away
    /// made it fade out.
    pub left_rest: f32,
    pub right_rest: f32,
}

/// Per-band gains: direct L, direct R, ambient L, ambient R, then the
/// left/centre/right placement as (from x, from y) pairs.
type Gains = [f32; 10];
const DL: usize = 0;
const DR: usize = 1;
const AL: usize = 2;
const AR: usize = 3;
const FRONT: usize = 4;

/// All direct, placed as it was (left stays left, right stays right).
const ALL_DIRECT: Gains = [1.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// The streaming splitter. Real-time safe (fixed-size state).
#[derive(Debug, Clone)]
pub struct DirectAmbient {
    /// Two cascaded Butterworth low-passes per edge per channel (LR4).
    lp: [[[Biquad; 2]; EDGES.len()]; 2],
    /// Smoothed powers and cross power per band: left, right, cross
    /// (first stage, then second).
    pre: [[f32; 3]; BANDS],
    cov: [[f32; 3]; BANDS],
    k: [f32; BANDS],
    gains: [Gains; BANDS],
    step: [Gains; BANDS],
    count: usize,
}

impl DirectAmbient {
    pub fn new(sample_rate: f32) -> Self {
        let lp = std::array::from_fn(|_| {
            std::array::from_fn(|e| {
                let f = EDGES[e].min(sample_rate * 0.45);
                let b = Biquad::design(FilterKind::LowPass, f, BUTTERWORTH_Q, sample_rate);
                [b, b]
            })
        });
        Self {
            lp,
            pre: [[0.0; 3]; BANDS],
            cov: [[0.0; 3]; BANDS],
            // Each of the two stages takes half the time.
            k: AVERAGE_SECS.map(|t| 1.0 - (-2.0 / (t * sample_rate)).exp()),
            gains: [ALL_DIRECT; BANDS],
            step: [[0.0; 10]; BANDS],
            count: 0,
        }
    }

    pub fn reset(&mut self) {
        for ch in &mut self.lp {
            for pair in ch.iter_mut() {
                pair.iter_mut().for_each(Biquad::reset);
            }
        }
        self.pre = [[0.0; 3]; BANDS];
        self.cov = [[0.0; 3]; BANDS];
        self.gains = [ALL_DIRECT; BANDS];
        self.step = [[0.0; 10]; BANDS];
        self.count = 0;
    }

    /// Split one stereo sample.
    #[inline]
    pub fn tick(&mut self, l: f32, r: f32) -> Split {
        let bands = [self.bands(0, l), self.bands(1, r)];
        if self.count == 0 {
            self.retarget();
        }
        self.count = (self.count + 1) % UPDATE;

        let mut out = Split::default();
        for b in 0..BANDS {
            let (x, y) = (bands[0][b], bands[1][b]);
            let k = self.k[b];
            let (p, c) = (&mut self.pre[b], &mut self.cov[b]);
            for (i, v) in [x * x, y * y, x * y].into_iter().enumerate() {
                p[i] += k * (v - p[i]);
                c[i] += k * (p[i] - c[i]);
            }

            let g = &mut self.gains[b];
            for (v, d) in g.iter_mut().zip(&self.step[b]) {
                *v += d;
            }
            out.left_direct += g[DL] * x;
            out.right_direct += g[DR] * y;
            for (o, pair) in out.front.iter_mut().zip(g[FRONT..].as_chunks::<2>().0) {
                *o += pair[0] * x + pair[1] * y;
            }
            out.left_ambient += g[AL] * x;
            out.right_ambient += g[AR] * y;
            out.left_rest += (1.0 - g[DL]) * x;
            out.right_rest += (1.0 - g[DR]) * y;
        }
        out
    }

    /// The complementary band tree for one channel.
    #[inline]
    fn bands(&mut self, ch: usize, x: f32) -> [f32; BANDS] {
        let mut out = [0.0; BANDS];
        let mut rest = x;
        for (e, pair) in self.lp[ch].iter_mut().enumerate() {
            let half = pair[0].tick(rest);
            let low = pair[1].tick(half);
            out[e] = low;
            rest -= low;
        }
        out[BANDS - 1] = rest;
        out
    }

    /// New target gains from the current estimates; glide to them over the
    /// next `UPDATE` samples.
    fn retarget(&mut self) {
        for b in 0..BANDS {
            let Some(target) = gains_for(self.cov[b]) else {
                self.step[b] = [0.0; 10];
                continue;
            };
            for ((d, t), g) in self.step[b].iter_mut().zip(target).zip(self.gains[b]) {
                *d = (t - g) / UPDATE as f32;
            }
        }
    }
}

/// Model: left = S + A₁, right = a·S + A₂, with A₁, A₂ uncorrelated and of
/// equal power. Solve for the source power and pan from the band's
/// powers and cross power, then share each channel between direct and
/// ambient so its energy is kept, and place the source across L/C/R.
fn gains_for([pl, pr, x]: [f32; 3]) -> Option<Gains> {
    if pl + pr < SILENT {
        // Silence: keep the gains the sound had, so it comes back where it
        // was instead of jumping from a default.
        return None;
    }
    // Coherence below the floor: treat as unrelated; ease in above it.
    let coherence = (x.abs() / (pl * pr).max(f32::MIN_POSITIVE).sqrt()).min(1.0);
    let trust = ((coherence - NO_COHERENCE) / (FULL_COHERENCE - NO_COHERENCE)).clamp(0.0, 1.0);
    let x = x * trust;
    // Source power in the left (`ps`) and right (`q` = a²·ps) channels:
    // the two roots of the model, ps·q = x² and q − ps = pr − pl. Each is
    // worked out in the form that stays accurate, so the gains change
    // smoothly as the two sides drift apart: an unrelated, slightly
    // louder side counts as a little direct sound on that side, rather
    // than flipping between "all ambience" and "mostly direct".
    let d = pr - pl;
    let root = (d * d + 4.0 * x * x).sqrt();
    // The direct forms are exact and symmetric unless one root is a small
    // difference of large numbers; only then use the product form.
    let (ps, q) = if d > 0.5 * root {
        let q = 0.5 * (root + d);
        (x * x / q.max(f32::MIN_POSITIVE), q)
    } else if -d > 0.5 * root {
        let ps = 0.5 * (root - d);
        (ps, x * x / ps.max(f32::MIN_POSITIVE))
    } else {
        (0.5 * (root - d), 0.5 * (root + d))
    };
    // Within 0.5 % of all-direct counts as all-direct: the ambient gain is
    // a square root, which would turn rounding into an audible trickle.
    let full = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        if v > 0.995 { 1.0 } else { v }
    };
    let dl = full(ps / pl.max(f32::MIN_POSITIVE));
    let dr = full(q / pr.max(f32::MIN_POSITIVE));
    let (gl, gr) = (dl.sqrt(), dr.sqrt());
    let mut g = [
        gl,
        gr,
        (1.0 - dl).sqrt(),
        (1.0 - dr).sqrt(),
        gl,
        0.0,
        0.0,
        0.0,
        0.0,
        gr,
    ];
    let total = ps + q;
    if x > 0.0 && total > 0.0 {
        // Least-squares source estimate from the direct parts, at the
        // level the pair carried it (power Ps·(1 + a²); a centred sound
        // comes out at √2 of each side, +3 dB).
        let (sx, sy) = ((ps / total).sqrt() * gl, (q / total).sqrt() * gr);
        // Pan angle: 0 hard left, ¼π centre, ½π hard right.
        let theta = q.sqrt().atan2(ps.sqrt());
        let q = std::f32::consts::FRAC_PI_4;
        let (wl, wc, wr) = if theta < q {
            let u = theta / q * std::f32::consts::FRAC_PI_2;
            (u.cos(), u.sin(), 0.0)
        } else {
            let u = (theta - q) / q * std::f32::consts::FRAC_PI_2;
            (0.0, u.cos(), u.sin())
        };
        g[FRONT..].copy_from_slice(&[wl * sx, wl * sy, wc * sx, wc * sy, wr * sx, wr * sy]);
    }
    Some(g)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn noise(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5
    }

    fn run(mut f: impl FnMut(usize) -> (f32, f32)) -> Vec<(f32, f32, Split)> {
        let mut s = DirectAmbient::new(SR);
        (0..SR as usize)
            .map(|i| {
                let (l, r) = f(i);
                (l, r, s.tick(l, r))
            })
            .collect()
    }

    fn power(v: impl Iterator<Item = f32>) -> f32 {
        let (s, n) = v.fold((0.0f64, 0usize), |(s, n), x| (s + f64::from(x * x), n + 1));
        (s / n.max(1) as f64) as f32
    }

    #[test]
    fn all_direct_gains_give_back_the_input_exactly() {
        // A centred source is all direct: the split adds back to the input.
        let mut seed = 1;
        let out = run(|_| {
            let s = noise(&mut seed);
            (s, s)
        });
        let err = power(out[4800..].iter().map(|(l, _, s)| s.left_direct - l));
        let sig = power(out[4800..].iter().map(|(l, _, _)| *l));
        assert!(
            err < sig * 1e-6,
            "direct part should be the input: {err} vs {sig}"
        );
        let amb = power(out[4800..].iter().map(|(_, _, s)| s.left_ambient));
        assert!(amb < sig * 1e-3, "no ambience from a centred source");
        let side = power(out[4800..].iter().map(|(_, _, s)| s.front[0]));
        let mid = power(
            out[4800..]
                .iter()
                .map(|(l, _, s)| s.front[1] - std::f32::consts::SQRT_2 * l),
        );
        assert!(side < sig * 1e-4, "centred sound leaves the sides: {side}");
        assert!(mid < sig * 1e-3, "centred sound is all centre: {mid}");
    }

    #[test]
    fn identical_sides_have_no_ambience_at_all() {
        let mut seed = 6;
        let out = run(|_| {
            let s = noise(&mut seed) * 0.01;
            (s, s)
        });
        let worst = out[4800..]
            .iter()
            .map(|(_, _, s)| s.left_ambient.abs().max(s.right_ambient.abs()))
            .fold(0.0f32, f32::max);
        assert_eq!(worst, 0.0, "no trickle into the ambience");
    }

    #[test]
    fn panned_sound_stays_direct_and_off_the_middle() {
        let mut seed = 2;
        let out = run(|_| (noise(&mut seed), 0.0));
        let sig = power(out[4800..].iter().map(|(l, _, _)| *l));
        let amb = power(out[4800..].iter().map(|(_, _, s)| s.left_ambient));
        let mid = power(out[4800..].iter().map(|(_, _, s)| s.front[1]));
        assert!(amb < sig * 1e-3, "hard-left sound isn't ambience: {amb}");
        assert!(
            mid < sig * 1e-3,
            "hard-left sound isn't in the middle: {mid}"
        );
    }

    #[test]
    fn half_left_sound_plays_from_left_and_centre_only() {
        let mut seed = 5;
        let a = std::f32::consts::PI / 8.0; // halfway between left and centre
        let out = run(|_| {
            let s = noise(&mut seed);
            (s * a.cos(), s * a.sin())
        });
        let p = |k: usize| power(out[4800..].iter().map(|(_, _, s)| s.front[k]));
        let (l, c, r) = (p(0), p(1), p(2));
        assert!(r < (l + c) * 1e-3, "nothing from the right: {l} {c} {r}");
        assert!(
            l > c * 0.3 && c > l * 0.3,
            "shared by left and centre: {l} {c}"
        );
    }

    #[test]
    fn the_front_always_keeps_all_of_the_sound() {
        // Two unrelated sides (like double-tracked guitars) look like
        // ambience; the front must still carry every bit of them.
        let (mut a, mut b) = (7, 8);
        let out = run(|i| {
            let swell = if (i / 12_000) % 2 == 0 { 1.0 } else { 0.2 };
            (noise(&mut a) * swell, noise(&mut b) * swell)
        });
        for (l, r, s) in &out {
            assert!((s.left_direct + s.left_rest - l).abs() < 1e-5);
            assert!((s.right_direct + s.right_rest - r).abs() < 1e-5);
        }
    }

    #[test]
    fn uncorrelated_sides_are_mostly_ambience() {
        let (mut a, mut b) = (3, 4);
        let out = run(|_| (noise(&mut a), noise(&mut b)));
        let sig = power(out[4800..].iter().map(|(l, _, _)| *l));
        let amb = power(out[4800..].iter().map(|(_, _, s)| s.left_ambient));
        assert!(
            amb > sig * 0.6,
            "uncorrelated sides are ambience: {amb} vs {sig}"
        );
    }
}
