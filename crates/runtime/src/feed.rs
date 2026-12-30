// SPDX-License-Identifier: AGPL-3.0-only
//! One app's audio, from its capture ring to steady blocks for the mixer.
//!
//! Captures arrive in bursts (10 ms on Windows, often 21 ms or more under
//! PipeWire) and on a clock that is never exactly the output's. Two things
//! used to crackle here, with or without any processing:
//!
//! - the cushion of queued audio was capped below the burst size, so an
//!   app could run dry between bursts and fade out and back in; and
//! - clock drift was handled by dropping queued audio.
//!
//! Now the cushion follows the bursts the app actually delivers, and drift
//! is absorbed by playing a touch faster or slower (at most 0.5 %, under
//! 9 cents, far below what anyone can hear) through a band-limited
//! interpolator. While the clocks agree it is an exact copy.

use dsp_core::DEVICE_CHANNELS;

const CH: usize = DEVICE_CHANNELS;
/// Interpolator: windowed sinc, taps at offsets −(TAPS/2 − 1) ..= TAPS/2.
pub(crate) const TAPS: usize = 16;
pub(crate) const HIST: usize = TAPS / 2 - 1;
pub(crate) const AHEAD: usize = TAPS / 2;
pub(crate) const PHASES: usize = 512;
/// Largest speed change used to follow clock drift (0.5 %, under 9 cents).
const MAX_RATIO_DEV: f64 = 0.005;
/// Speed change per second of extra (or missing) queued audio, and how
/// fast a steady clock difference is learned (so the queue returns to its
/// target instead of settling above it).
const RATIO_PER_SEC: f64 = 0.1;
const LEARN_PER_SEC: f64 = 0.01;
/// Blocks queued before playing, at least, and the most extra margin
/// it grows to after running dry (on top of the burst size).
pub(crate) const PRIME_BLOCKS: usize = 2;
const MAX_MARGIN_BLOCKS: usize = 8;
/// Extra queued audio allowed before a pile-up is cut (seconds), at first
/// and at most; it doubles each time cuts come close together, and an
/// app's largest burst is allowed on top.
const ALLOW_SECS: f64 = 0.1;
const MAX_ALLOW_SECS: f64 = 0.4;
/// Audio back within this long after running dry counts as a gap (late
/// audio); later than that, the app had paused or the sound had ended.
const GAP_SECS: f64 = 0.25;
/// Frames faded at a start, a stop or a seam.
const SEAM: usize = 64;

/// What happened this block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Read {
    /// Some audio of the app is in the block.
    pub played: bool,
    /// It ran dry (the block fades out what just played).
    pub xrun: bool,
    /// A pile-up of queued audio was dropped (rare: start-up, a stall).
    pub dropped: bool,
    /// Nothing queued and nothing playing.
    pub idle: bool,
}

/// Polyphase windowed-sinc table, `PHASES + 1` rows of `TAPS`.
pub(crate) fn table() -> Vec<f32> {
    let beta = 8.0f64;
    let i0 = |x: f64| {
        // Modified Bessel function of the first kind, order 0.
        let (mut sum, mut term) = (1.0f64, 1.0f64);
        for k in 1..30 {
            term *= (x / 2.0 / k as f64).powi(2);
            sum += term;
        }
        sum
    };
    let cutoff = 0.96;
    let mut t = vec![0.0f32; (PHASES + 1) * TAPS];
    for p in 0..=PHASES {
        let frac = p as f64 / PHASES as f64;
        let mut row = [0.0f64; TAPS];
        for (j, v) in row.iter_mut().enumerate() {
            let x = j as f64 - HIST as f64 - frac;
            let sinc = if x.abs() < 1e-12 {
                1.0
            } else {
                (std::f64::consts::PI * cutoff * x).sin() / (std::f64::consts::PI * x) / cutoff
            };
            let w = (x / (TAPS as f64 / 2.0)).clamp(-1.0, 1.0);
            *v = sinc * i0(beta * (1.0 - w * w).sqrt()) / i0(beta);
        }
        let sum: f64 = row.iter().sum();
        for (j, v) in row.iter().enumerate() {
            t[p * TAPS + j] = (v / sum) as f32;
        }
    }
    // Whole-sample positions are exact copies.
    for p in [0, PHASES] {
        for j in 0..TAPS {
            t[p * TAPS + j] = 0.0;
        }
    }
    t[HIST] = 1.0;
    t[PHASES * TAPS + HIST + 1] = 1.0;
    t
}

pub(crate) struct Feed {
    ring: rtrb::Consumer<f32>,
    block: usize,
    rate: f64,
    table: Vec<f32>,
    /// Frames being read from, interleaved; `pos` is the next output's
    /// position in it (frames before it are history for the taps).
    buf: Vec<f32>,
    len: usize,
    pos: f64,
    ratio: f64,
    /// The learned clock difference (speed offset).
    learned: f64,
    /// Queued audio (frames), averaged over about a second.
    fill: f64,
    /// Frames in the ring after the last read, and the biggest burst
    /// that arrived between two reads, this window and the last.
    after_read: usize,
    /// The three largest arrivals this window (largest first); the second
    /// is the burst size, so a chunk that recurs counts but a one-off
    /// stall isn't taken for one.
    top: [usize; 3],
    burst: usize,
    burst_last: usize,
    burst_count: usize,
    /// The largest arrival this window and the last (for the pile-up
    /// limit: an uneven app's big chunk is not a pile-up).
    peak: usize,
    peak_last: usize,
    /// Extra audio allowed before cutting (seconds), and blocks since the
    /// last cut.
    allow: f64,
    since_cut: usize,
    /// Extra margin (blocks) beyond the burst, grown each time it ran dry.
    margin: usize,
    calm: usize,
    /// Blocks since it last ran dry, while waiting to see whether audio
    /// comes back soon (a gap) or not (the app paused or the sound ended).
    dry_for: Option<usize>,
    /// Size of the first chunk seen (at most 20 ms): the burst guess until
    /// one is learned.
    first_chunk: usize,
    primed: bool,
    started: bool,
    waited: usize,
    fade_in: usize,
    /// Last block played (to fade out from when it runs dry).
    last: Vec<f32>,
    /// What would have followed when queued audio was trimmed: the next
    /// block crossfades from it into the newer audio, so the jump is
    /// smooth.
    seam: Vec<f32>,
    seam_len: usize,
}

impl Feed {
    pub(crate) fn new(ring: rtrb::Consumer<f32>, block: usize, rate: u32) -> Self {
        let cap = (4 * block + TAPS + 8) * CH;
        let mut me = Self {
            ring,
            block,
            rate: f64::from(rate.max(1)),
            table: table(),
            buf: vec![0.0; cap],
            len: 0,
            pos: 0.0,
            ratio: 1.0,
            learned: 0.0,
            fill: 0.0,
            after_read: 0,
            top: [0; 3],
            burst: 0,
            burst_last: 0,
            burst_count: 0,
            peak: 0,
            peak_last: 0,
            allow: ALLOW_SECS,
            since_cut: usize::MAX / 2,
            margin: PRIME_BLOCKS,
            calm: 0,
            dry_for: None,
            first_chunk: 0,
            primed: false,
            started: false,
            waited: 0,
            fade_in: SEAM,
            last: vec![0.0; block * CH],
            seam: vec![0.0; SEAM * CH],
            seam_len: 0,
        };
        me.restart();
        me
    }

    /// The speed it plays at now (1.0 = as captured).
    pub(crate) fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Frames it aims to keep queued on average: the margin plus the
    /// burst size. (Half a burst is enough when bursts are even, but an
    /// uneven app's big chunk comes after a gap as long as itself, and the
    /// queue must last through that gap.)
    fn target(&self) -> usize {
        self.margin * self.block + self.burst.max(self.burst_last)
    }

    /// Frames to have queued before starting. Before any burst size has
    /// been learned, the first chunk that arrived stands in for it: an app
    /// that delivers 10 ms at a time must not start playing on its first
    /// chunk alone, or it runs dry a few blocks later.
    fn prime_at(&self) -> usize {
        let burst = self.burst.max(self.burst_last);
        let burst = if burst == 0 {
            self.top[0].max(self.first_chunk)
        } else {
            burst
        };
        self.margin * self.block + burst
    }

    fn restart(&mut self) {
        self.buf[..HIST * CH].fill(0.0);
        self.len = HIST;
        self.pos = HIST as f64;
        self.fade_in = SEAM;
    }

    fn frames(&self) -> usize {
        self.ring.slots() / CH
    }

    /// Move `n` frames from the ring to the end of `buf`.
    fn pull(&mut self, n: usize) {
        if let Ok(chunk) = self.ring.read_chunk(n * CH) {
            let (x, y) = chunk.as_slices();
            let at = self.len * CH;
            self.buf[at..at + x.len()].copy_from_slice(x);
            self.buf[at + x.len()..at + x.len() + y.len()].copy_from_slice(y);
            chunk.commit_all();
            self.len += n;
        }
    }

    /// One block into `out` (`block` frames of 12 channels).
    pub(crate) fn read(&mut self, out: &mut [f32]) -> Read {
        let b = self.block;
        let mut r = Read::default();
        let avail = self.frames();
        if self.first_chunk == 0 && avail > 0 {
            self.first_chunk = avail.min((0.02 * self.rate) as usize);
        }

        // How bursty the capture is: the most that arrived between reads
        // (not counting a backlog that was there before it started, and
        // at most 100 ms: more than that is a stall, not a burst size).
        let arrived = if self.started {
            avail
                .saturating_sub(self.after_read)
                .min((0.1 * self.rate) as usize)
        } else {
            0
        };
        self.started = true;
        if arrived > self.top[2] {
            self.top[2] = arrived;
            self.top.sort_unstable_by(|a, b| b.cmp(a));
        }
        self.burst = self.top[1];
        self.peak = self.peak.max(arrived);
        self.burst_count += 1;
        let window = (5.0 * self.rate) as usize / b.max(1);
        if self.burst_count >= window {
            self.burst_last = self.burst;
            self.peak_last = self.peak;
            self.top = [0; 3];
            self.burst = 0;
            self.peak = 0;
            self.burst_count = 0;
        }
        self.since_cut = self.since_cut.saturating_add(1);
        // A minute without a cut: back to the usual allowance.
        if self.since_cut as f64 * b as f64 > 60.0 * self.rate {
            self.allow = ALLOW_SECS;
        }

        // A real pile-up (a stall, or audio queued while starting): drop
        // the part beyond the limit rather than lag behind for seconds
        // (what's left is drained by playing slightly faster). The limit
        // is a time, not a count of blocks (blocks are short at high
        // sample rates), plus the largest chunk the app delivers.
        let keep = self.prime_at() + (8 * b).max((0.02 * self.rate) as usize);
        let allowance = (8 * b).max((self.allow * self.rate) as usize);
        let limit = self.prime_at() + allowance + self.peak.max(self.peak_last).max(2 * SEAM);
        let mut avail = avail;
        if avail > limit {
            // Cuts close together: this app needs more room.
            if (self.since_cut as f64 * b as f64) < 10.0 * self.rate {
                self.allow = (self.allow * 2.0).min(MAX_ALLOW_SECS);
            }
            self.since_cut = 0;
            // One clean, crossfaded jump (always longer than the
            // crossfade), keeping a few blocks to drain by playing faster.
            let drop = avail - keep;
            if let Ok(c) = self.ring.read_chunk(drop * CH) {
                let (x, y) = c.as_slices();
                let dropped = |f: usize, ch: usize| {
                    let i = f * CH + ch;
                    if i < x.len() { x[i] } else { y[i - x.len()] }
                };
                if self.primed {
                    // The continuation we skip over: buffered frames from
                    // the read position, then the start of what's dropped.
                    let from = self.pos.ceil() as usize;
                    for f in 0..SEAM {
                        let k = from + f;
                        for ch in 0..CH {
                            self.seam[f * CH + ch] = if k < self.len {
                                self.buf[k * CH + ch]
                            } else if k - self.len < drop {
                                dropped(k - self.len, ch)
                            } else {
                                0.0
                            };
                        }
                    }
                    self.seam_len = SEAM.min(b);
                    // Carry on from the end of the dropped audio (its last
                    // frames are the taps' history).
                    for f in 0..HIST {
                        let src = (drop + f).saturating_sub(HIST);
                        for ch in 0..CH {
                            self.buf[f * CH + ch] = if drop + f >= HIST {
                                dropped(src, ch)
                            } else {
                                0.0
                            };
                        }
                    }
                    self.len = HIST;
                    self.pos = HIST as f64;
                }
                c.commit_all();
            }
            avail = self.frames();
            r.dropped = true;
        }

        // After running dry: audio back within GAP_SECS means it really
        // was late (count it, and keep more margin from now on); nothing
        // for longer means the app paused or the sound ended, which is
        // not a fault and needs no extra latency.
        if let Some(n) = self.dry_for {
            if arrived > 0 && (n as f64 * b as f64) < GAP_SECS * self.rate {
                let most = MAX_MARGIN_BLOCKS.max((0.06 * self.rate / b as f64).ceil() as usize);
                self.margin = (self.margin + 1).min(most);
                self.calm = 0;
                r.xrun = true;
                self.dry_for = None;
            } else if (n as f64 * b as f64) >= GAP_SECS * self.rate {
                self.dry_for = None;
            } else {
                self.dry_for = Some(n + 1);
            }
        }

        if !self.primed {
            if avail >= self.prime_at().max(b) {
                self.primed = true;
                self.waited = 0;
                self.fill = avail as f64;
                self.ratio = 1.0;
            } else if avail > 0 {
                self.waited += 1;
                // A short sound, or the end of one: play what is there
                // once nothing more has come for a while.
                if self.waited > self.prime_at() / b.max(1) + 2 {
                    let n = avail.min(b);
                    if let Ok(chunk) = self.ring.read_chunk(n * CH) {
                        let (x, y) = chunk.as_slices();
                        out[..x.len()].copy_from_slice(x);
                        out[x.len()..x.len() + y.len()].copy_from_slice(y);
                        chunk.commit_all();
                    }
                    out[n * CH..].fill(0.0);
                    fade(out, 0, SEAM.min(n), true);
                    let len = SEAM.min(n);
                    fade(out, n - len, len, false);
                    self.waited = 0;
                    self.restart();
                    self.after_read = self.frames();
                    r.played = true;
                    return r;
                }
                out.fill(0.0);
                self.after_read = self.frames();
                return r;
            } else {
                out.fill(0.0);
                self.after_read = 0;
                r.idle = true;
                return r;
            }
        }

        // Frames needed to make this block at the current speed.
        let last = self.pos + (b - 1) as f64 * self.ratio;
        let need_len = last.floor() as usize + AHEAD + 1;
        let missing = need_len.saturating_sub(self.len);
        if missing > avail {
            // Ran dry: fade out what just played (backwards, so it joins
            // without a jump). Whether it was late or simply stopped shows
            // in the next few reads (see `dry_for`).
            self.primed = false;
            self.dry_for = Some(0);
            for f in 0..b {
                let w = 1.0 - (f + 1) as f32 / b as f32;
                let src = (b - 1 - f) * CH;
                for c in 0..CH {
                    out[f * CH + c] = self.last[src + c] * w;
                }
            }
            self.restart();
            self.after_read = self.frames();
            r.played = true;
            return r;
        }
        self.pull(missing);

        // Interpolate (exact copy while the speed is exactly 1).
        let active = self.active_channels();
        for f in 0..b {
            let t = self.pos + f as f64 * self.ratio;
            let k = t.floor() as usize;
            let frac = t - k as f64;
            let p = frac * PHASES as f64;
            let pi = (p.floor() as usize).min(PHASES - 1);
            let pf = (p - pi as f64) as f32;
            let (h0, h1) = (
                &self.table[pi * TAPS..(pi + 1) * TAPS],
                &self.table[(pi + 1) * TAPS..(pi + 2) * TAPS],
            );
            let base = (k - HIST) * CH;
            for c in 0..CH {
                if active & (1 << c) == 0 {
                    out[f * CH + c] = 0.0;
                    continue;
                }
                let mut acc = 0.0f32;
                for j in 0..TAPS {
                    let h = h0[j] + (h1[j] - h0[j]) * pf;
                    acc += h * self.buf[base + j * CH + c];
                }
                out[f * CH + c] = acc;
            }
        }
        if self.fade_in > 0 {
            let n = self.fade_in.min(b);
            fade(out, 0, n, true);
            self.fade_in = 0;
        }
        if self.seam_len > 0 {
            let n = self.seam_len.min(b);
            for f in 0..n {
                let w = (f + 1) as f32 / (n + 1) as f32;
                for c in 0..CH {
                    let k = f * CH + c;
                    out[k] = out[k] * w + self.seam[k] * (1.0 - w);
                }
            }
            self.seam_len = 0;
        }

        // Advance and drop what's no longer needed for the taps.
        self.pos += b as f64 * self.ratio;
        let keep_from = (self.pos.floor() as usize).saturating_sub(HIST);
        if keep_from > 0 {
            self.buf.copy_within(keep_from * CH..self.len * CH, 0);
            self.len -= keep_from;
            self.pos -= keep_from as f64;
        }

        // Follow clock drift: aim the average queue at the target.
        let queued = self.frames() as f64 + (self.len as f64 - self.pos);
        let k = (b as f64 / self.rate).min(1.0);
        self.fill += k * (queued - self.fill);
        let err = (self.fill - self.target() as f64) / self.rate;
        self.learned =
            (self.learned + err * LEARN_PER_SEC * k).clamp(-MAX_RATIO_DEV, MAX_RATIO_DEV);
        self.ratio =
            1.0 + (self.learned + err * RATIO_PER_SEC).clamp(-MAX_RATIO_DEV, MAX_RATIO_DEV);

        // After a long calm stretch, give back extra margin.
        self.calm += 1;
        if self.calm as f64 * b as f64 > 30.0 * self.rate && self.margin > PRIME_BLOCKS {
            self.margin -= 1;
            self.calm = 0;
        }
        self.last.copy_from_slice(out);
        self.after_read = self.frames();
        r.played = true;
        r
    }

    /// Channels with any sound in the frames being read from.
    fn active_channels(&self) -> u32 {
        let mut m = 0u32;
        for frame in self.buf[..self.len * CH].as_chunks::<CH>().0 {
            for (c, v) in frame.iter().enumerate() {
                if *v != 0.0 {
                    m |= 1 << c;
                }
            }
        }
        m
    }
}

/// Fade `len` frames from `start`: in (0 → 1) or out (1 → 0).
fn fade(out: &mut [f32], start: usize, len: usize, fade_in: bool) {
    for f in 0..len {
        let w = (f + 1) as f32 / (len + 1) as f32;
        let w = if fade_in { w } else { 1.0 - w };
        for c in 0..CH {
            out[(start + f) * CH + c] *= w;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const B: usize = 128;
    const SR: u32 = 48_000;

    /// Feeds a tone in `chunk`-frame bursts at `speed` × the output clock
    /// for `secs`, reading a block per output tick. Returns the left channel
    /// played and what happened.
    fn simulate(chunk: usize, speed: f64, secs: f64) -> (Vec<f32>, usize, usize, Feed) {
        let (mut p, c) = rtrb::RingBuffer::<f32>::new(SR as usize * CH);
        let mut feed = Feed::new(c, B, SR);
        let blocks = (secs * f64::from(SR) / B as f64) as usize;
        let mut produced = 0usize;
        let mut owed = 0.0f64;
        let mut out = vec![0.0f32; B * CH];
        let mut left = Vec::new();
        let (mut xruns, mut drops) = (0, 0);
        for _ in 0..blocks {
            owed += B as f64 * speed;
            while owed >= chunk as f64 {
                for _ in 0..chunk {
                    let v = (produced as f64 * 0.05).sin() as f32 * 0.5;
                    for ch in 0..CH {
                        let _ = p.push(if ch < 2 { v } else { 0.0 });
                    }
                    produced += 1;
                }
                owed -= chunk as f64;
            }
            let r = feed.read(&mut out);
            xruns += usize::from(r.xrun);
            drops += usize::from(r.dropped);
            left.extend(out.iter().step_by(CH).copied());
        }
        (left, xruns, drops, feed)
    }

    /// Largest jump in the second difference (a click shows as a spike).
    fn worst_bend(x: &[f32]) -> f32 {
        x.windows(3)
            .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn bursty_captures_play_without_running_dry() {
        // 21 ms bursts (PipeWire's usual 1024 frames) and 10 ms (Windows).
        for chunk in [1024, 480, 128] {
            let (left, xruns, drops, _) = simulate(chunk, 1.0, 20.0);
            // The first start-up can run dry once while it learns the
            // burst size; never again after that.
            assert_eq!(xruns, 0, "{chunk}-frame bursts: ran dry {xruns} times");
            assert_eq!(drops, 0, "{chunk}-frame bursts: dropped audio");
            let settled = &left[left.len() / 2..];
            // A 0.5-amplitude sine at 0.05 rad/sample bends at most 0.00125.
            assert!(
                worst_bend(settled) < 0.002,
                "{chunk}: click {}",
                worst_bend(settled)
            );
        }
    }

    #[test]
    fn clock_drift_is_followed_without_dropping_or_running_dry() {
        // ±0.05 %: two devices on separate clocks drift by about this much.
        for speed in [1.0005, 0.9995] {
            let (left, xruns, drops, feed) = simulate(480, speed, 60.0);
            assert_eq!(xruns, 0, "speed {speed}: ran dry {xruns} times");
            assert_eq!(drops, 0, "speed {speed}: dropped audio");
            assert!(
                (feed.ratio() - speed).abs() < 2e-4,
                "speed {speed}: plays at {}",
                feed.ratio()
            );
            let settled = &left[left.len() / 2..];
            assert!(
                worst_bend(settled) < 0.002,
                "speed {speed}: click {}",
                worst_bend(settled)
            );
        }
    }

    #[test]
    fn trimming_a_pile_up_does_not_click() {
        // Playing steadily, then a stall dumps 500 ms at once (a smaller
        // dump is just played a touch faster until it is used up).
        let (mut p, c) = rtrb::RingBuffer::<f32>::new(SR as usize * CH);
        let mut feed = Feed::new(c, B, SR);
        let mut out = vec![0.0f32; B * CH];
        let mut left = Vec::new();
        let mut n = 0usize;
        let mut push = |p: &mut rtrb::Producer<f32>, frames: usize| {
            for _ in 0..frames {
                let v = (n as f64 * 0.05).sin() as f32 * 0.5;
                for ch in 0..CH {
                    let _ = p.push(if ch < 2 { v } else { 0.0 });
                }
                n += 1;
            }
        };
        let mut dropped = 0;
        for i in 0..2000 {
            push(&mut p, if i == 1000 { B + 24_000 } else { B });
            let r = feed.read(&mut out);
            dropped += usize::from(r.dropped);
            left.extend(out.iter().step_by(CH).copied());
        }
        assert_eq!(dropped, 1, "trimmed once");
        let after = &left[left.len() / 4..];

        // A jump straight to the newer audio would bend by up to ~1.
        assert!(worst_bend(after) < 0.05, "click: {}", worst_bend(after));
    }

    #[test]
    fn uneven_apps_at_96k_with_drift_are_not_cut() {
        // 10 ms chunks, but every 2 s one 40 ms chunk after a 30 ms gap
        // (games render unevenly), at 96 kHz with 128-frame blocks, and
        // the app's clock 0.3 % fast.
        let sr = 96_000u32;
        let (mut p, c) = rtrb::RingBuffer::<f32>::new(sr as usize * CH);
        let mut feed = Feed::new(c, B, sr);
        let mut out = vec![0.0f32; B * CH];
        let (mut owed, mut n, mut drops, mut xruns) = (0.0f64, 0usize, 0, 0);
        let mut left = Vec::new();
        let chunk = 960;
        let blocks = 60 * sr as usize / B;
        let mut held = 0usize;
        for i in 0..blocks {
            owed += B as f64 * 1.003;
            while owed >= chunk as f64 {
                owed -= chunk as f64;
                // Every 2 s hold three chunks back, then send all four.
                let cycle = (n / chunk) % 200;
                if (1..=3).contains(&cycle) && held < 3 {
                    held += 1;
                    n += chunk;
                    continue;
                }
                let frames = chunk * (1 + held);
                held = 0;
                for f in 0..frames {
                    let v = ((n - (frames - chunk) + f) as f64 * 0.03).sin() as f32 * 0.5;
                    for ch in 0..CH {
                        let _ = p.push(if ch < 2 { v } else { 0.0 });
                    }
                }
                n += chunk;
            }
            let r = feed.read(&mut out);
            if i > blocks / 10 {
                drops += usize::from(r.dropped);
                xruns += usize::from(r.xrun);
            }
            left.extend(out.iter().step_by(CH).copied());
        }
        assert_eq!(drops, 0, "cut {drops} times");
        assert_eq!(xruns, 0, "ran dry {xruns} times");
        assert!(
            (feed.ratio() - 1.003).abs() < 5e-4,
            "follows the clock: {}",
            feed.ratio()
        );
    }

    #[test]
    fn steady_clocks_give_an_exact_copy() {
        let (left, _, _, feed) = simulate(B, 1.0, 5.0);
        assert!((feed.ratio() - 1.0).abs() < 1e-3);
        // Same signal, delayed: check it is still a clean sine of the same
        // amplitude (no interpolation loss).
        let tail = &left[left.len() - 4800..];
        let peak = tail.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.5).abs() < 0.01, "level kept: {peak}");
    }

    /// Plays 480-frame bursts for 2 s, nothing for `pause` seconds, then
    /// 2 s more. Returns (times it counted running dry, margin after).
    fn with_pause(pause: f64) -> (usize, usize) {
        let (mut p, c) = rtrb::RingBuffer::<f32>::new(SR as usize * CH);
        let mut feed = Feed::new(c, B, SR);
        let start = feed.margin;
        let blocks = ((4.0 + pause) * f64::from(SR) / B as f64) as usize;
        let (mut owed, mut produced, mut xruns) = (0.0f64, 0usize, 0);
        let mut out = vec![0.0f32; B * CH];
        for k in 0..blocks {
            let t = k as f64 * B as f64 / f64::from(SR);
            let sending = t < 2.0 || t >= 2.0 + pause;
            if sending {
                owed += B as f64;
            }
            while owed >= 480.0 {
                for _ in 0..480 {
                    let v = (produced as f64 * 0.05).sin() as f32 * 0.5;
                    for ch in 0..CH {
                        let _ = p.push(if ch < 2 { v } else { 0.0 });
                    }
                    produced += 1;
                }
                owed -= 480.0;
            }
            xruns += usize::from(feed.read(&mut out).xrun);
        }
        (xruns, feed.margin - start)
    }

    #[test]
    fn a_paused_app_is_not_a_dropout_and_adds_no_latency() {
        let (xruns, grown) = with_pause(2.0);
        assert_eq!(xruns, 0, "pause counted as a dropout");
        assert_eq!(grown, 0, "pause added margin");
    }

    #[test]
    fn a_short_gap_is_counted_once_and_adds_margin() {
        let (xruns, grown) = with_pause(0.04);
        assert_eq!(xruns, 1, "gap counted {xruns} times");
        assert_eq!(grown, 1);
    }
}
