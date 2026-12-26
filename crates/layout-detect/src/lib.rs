// SPDX-License-Identifier: AGPL-3.0-only
//! Layout detection for Open Surround (plan section 6).
//!
//! The virtual device always delivers 12 interleaved channels (7.1.4). OS
//! mixers place whatever an app plays into those channels, so the layout is
//! detected from *which channels carry signal*, not from the stream format.
//!
//! [`LayoutDetector::process_block`] is real-time safe: it does not allocate,
//! lock or block.

use dsp_core::{DEVICE_CHANNELS, dbfs_to_mean_square};

pub mod winmask;

/// Channel order of the Open Surround device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Channel {
    FrontLeft = 0,
    FrontRight = 1,
    FrontCenter = 2,
    Lfe = 3,
    BackLeft = 4,
    BackRight = 5,
    SideLeft = 6,
    SideRight = 7,
    TopFrontLeft = 8,
    TopFrontRight = 9,
    TopBackLeft = 10,
    TopBackRight = 11,
}

impl Channel {
    pub const ALL: [Channel; DEVICE_CHANNELS] = [
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::Lfe,
        Channel::BackLeft,
        Channel::BackRight,
        Channel::SideLeft,
        Channel::SideRight,
        Channel::TopFrontLeft,
        Channel::TopFrontRight,
        Channel::TopBackLeft,
        Channel::TopBackRight,
    ];

    #[inline]
    pub const fn bit(self) -> u16 {
        1 << (self as u8)
    }

    pub const fn short_name(self) -> &'static str {
        match self {
            Channel::FrontLeft => "FL",
            Channel::FrontRight => "FR",
            Channel::FrontCenter => "FC",
            Channel::Lfe => "LFE",
            Channel::BackLeft => "BL",
            Channel::BackRight => "BR",
            Channel::SideLeft => "SL",
            Channel::SideRight => "SR",
            Channel::TopFrontLeft => "TFL",
            Channel::TopFrontRight => "TFR",
            Channel::TopBackLeft => "TBL",
            Channel::TopBackRight => "TBR",
        }
    }
}

/// A set of channels stored as a bit mask (bit index = [`Channel`] value).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ChannelSet(pub u16);

impl ChannelSet {
    pub const EMPTY: ChannelSet = ChannelSet(0);

    pub const fn of(channels: &[Channel]) -> ChannelSet {
        let mut mask = 0u16;
        let mut i = 0;
        while i < channels.len() {
            mask |= channels[i].bit();
            i += 1;
        }
        ChannelSet(mask)
    }

    #[inline]
    pub const fn contains(self, ch: Channel) -> bool {
        self.0 & ch.bit() != 0
    }
    #[inline]
    pub const fn is_superset_of(self, other: ChannelSet) -> bool {
        self.0 & other.0 == other.0
    }
    #[inline]
    pub const fn len(self) -> u32 {
        self.0.count_ones()
    }
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
    #[inline]
    pub const fn without(self, ch: Channel) -> ChannelSet {
        ChannelSet(self.0 & !ch.bit())
    }
    #[inline]
    pub const fn with(self, ch: Channel) -> ChannelSet {
        ChannelSet(self.0 | ch.bit())
    }
}

use Channel::*;

const FRONT: ChannelSet = ChannelSet::of(&[FrontLeft, FrontRight]);
const SIDES: ChannelSet = ChannelSet::of(&[SideLeft, SideRight]);
const BACKS: ChannelSet = ChannelSet::of(&[BackLeft, BackRight]);
const TOP_FRONT: ChannelSet = ChannelSet::of(&[TopFrontLeft, TopFrontRight]);
const TOP_BACK: ChannelSet = ChannelSet::of(&[TopBackLeft, TopBackRight]);

const fn union(a: ChannelSet, b: ChannelSet) -> ChannelSet {
    ChannelSet(a.0 | b.0)
}

/// The 12 supported layouts (plan section 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Layout {
    Stereo,
    Stereo21,
    Surround30,
    Quad40,
    Surround50,
    Surround51,
    Surround61,
    Surround71,
    Atmos512,
    Atmos514,
    Atmos712,
    Atmos714,
}

impl Layout {
    /// All layouts ordered from fewest to most channels (the order used for
    /// "smallest superset" snapping).
    pub const ALL: [Layout; 12] = [
        Layout::Stereo,
        Layout::Stereo21,
        Layout::Surround30,
        Layout::Quad40,
        Layout::Surround50,
        Layout::Surround51,
        Layout::Surround61,
        Layout::Surround71,
        Layout::Atmos512,
        Layout::Atmos514,
        Layout::Atmos712,
        Layout::Atmos714,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Layout::Stereo => "2.0",
            Layout::Stereo21 => "2.1",
            Layout::Surround30 => "3.0",
            Layout::Quad40 => "4.0",
            Layout::Surround50 => "5.0",
            Layout::Surround51 => "5.1",
            Layout::Surround61 => "6.1",
            Layout::Surround71 => "7.1",
            Layout::Atmos512 => "5.1.2",
            Layout::Atmos514 => "5.1.4",
            Layout::Atmos712 => "7.1.2",
            Layout::Atmos714 => "7.1.4",
        }
    }

    /// Accepted channel sets for this layout. Five-channel-bed layouts accept
    /// the surround pair on either the side or the back positions, because
    /// OSes differ in where they map 5.x surrounds. 6.1 shares 7.1's channels
    /// (the device has no back-center channel, so the OS splits it into an
    /// identical BL/BR pair); see [`LayoutDetector`] for how it is told apart.
    pub fn channel_sets(self) -> &'static [ChannelSet] {
        const C: ChannelSet = ChannelSet::of(&[FrontCenter]);
        const L: ChannelSet = ChannelSet::of(&[Lfe]);
        const S20: ChannelSet = FRONT;
        const S21: ChannelSet = union(FRONT, L);
        const S30: ChannelSet = union(FRONT, C);
        const Q_BACK: ChannelSet = union(FRONT, BACKS);
        const Q_SIDE: ChannelSet = union(FRONT, SIDES);
        const S50_SIDE: ChannelSet = union(S30, SIDES);
        const S50_BACK: ChannelSet = union(S30, BACKS);
        const S51_SIDE: ChannelSet = union(S50_SIDE, L);
        const S51_BACK: ChannelSet = union(S50_BACK, L);
        const S71: ChannelSet = union(S51_SIDE, BACKS);
        const A512_SIDE: ChannelSet = union(S51_SIDE, TOP_FRONT);
        const A512_BACK: ChannelSet = union(S51_BACK, TOP_FRONT);
        const A514_SIDE: ChannelSet = union(A512_SIDE, TOP_BACK);
        const A514_BACK: ChannelSet = union(A512_BACK, TOP_BACK);
        const A712: ChannelSet = union(S71, TOP_FRONT);
        const A714: ChannelSet = union(A712, TOP_BACK);
        match self {
            Layout::Stereo => &[S20],
            Layout::Stereo21 => &[S21],
            Layout::Surround30 => &[S30],
            Layout::Quad40 => &[Q_BACK, Q_SIDE],
            Layout::Surround50 => &[S50_SIDE, S50_BACK],
            Layout::Surround51 => &[S51_SIDE, S51_BACK],
            Layout::Surround61 | Layout::Surround71 => &[S71],
            Layout::Atmos512 => &[A512_SIDE, A512_BACK],
            Layout::Atmos514 => &[A514_SIDE, A514_BACK],
            Layout::Atmos712 => &[A712],
            Layout::Atmos714 => &[A714],
        }
    }

    pub fn channel_count(self) -> u32 {
        self.channel_sets()[0].len()
    }

    pub const fn has_height(self) -> bool {
        matches!(
            self,
            Layout::Atmos512 | Layout::Atmos514 | Layout::Atmos712 | Layout::Atmos714
        )
    }
}

/// Smallest supported layout whose channels cover `active`, and whether the
/// match is exact. LFE is treated as optional when judging exactness, since
/// many 5.1/7.1 mixes leave it silent for long stretches. Returns `None` for an
/// empty set.
pub fn snap_to_layout(active: ChannelSet) -> Option<(Layout, ChannelSet, bool)> {
    if active.is_empty() {
        return None;
    }
    for layout in Layout::ALL {
        // 6.1 is never chosen by channel set alone.
        if layout == Layout::Surround61 {
            continue;
        }
        for &set in layout.channel_sets() {
            if set.is_superset_of(active) {
                let exact = set.without(Lfe) == active.without(Lfe);
                return Some((layout, set, exact));
            }
        }
    }
    // Unreachable: 7.1.4 covers every channel.
    None
}

/// Tunable thresholds (plan section 6 — "proposed, tunable").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectorConfig {
    /// A channel is active when its block RMS exceeds this level.
    pub active_threshold_dbfs: f32,
    /// How long a channel counts as active after it last carried signal.
    pub hold_secs: f32,
    /// How long a channel keeps the detected layout after it last carried
    /// signal: a layout is taken up at once but only dropped after this
    /// long without the channel, so a game that uses a side channel now
    /// and then isn't switched back and forth between layouts (each
    /// switch changes how the sound is treated). Only time with sound
    /// counts; silence and pauses don't wear it down.
    pub layout_hold_secs: f32,
    /// Mono-like content must last this long before the error shows.
    pub mono_trigger_secs: f32,
    /// Real stereo/multichannel must last this long before the error clears.
    pub mono_clear_secs: f32,
    /// L/R are "identical" when energy(L−R) is at least this far below energy(L+R).
    pub dual_mono_db: f32,
    /// BL/BR are treated as a split back-center (6.1) when energy(BL−BR) is at
    /// least this far below energy(BL+BR).
    pub back_center_db: f32,
    /// Treat channels that are an exact mix of FL/FR (OS upmixing of a stereo
    /// stream, e.g. PulseAudio remixing) as inactive.
    pub ignore_derived: bool,
    /// A channel is "derived" when its residual after fitting it from FL/FR
    /// is at least this far below its energy.
    pub derived_db: f32,
}

impl Default for DetectorConfig {
    fn default() -> Self {
        Self {
            active_threshold_dbfs: -60.0,
            hold_secs: 3.0,
            layout_hold_secs: 15.0,
            mono_trigger_secs: 2.0,
            mono_clear_secs: 1.0,
            dual_mono_db: 80.0,
            back_center_db: 60.0,
            ignore_derived: true,
            derived_db: 50.0,
        }
    }
}

/// Result of analysing one block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    /// Detected layout; `None` until any signal has been seen.
    pub layout: Option<Layout>,
    /// Channels counted as active (within the hold window).
    pub active: ChannelSet,
    /// The active pattern does not exactly match a supported layout — the UI
    /// shows the "possibly reduced quality" notification.
    pub nonstandard: bool,
    /// Mono / dual-mono / single-channel content — the UI shows the mono error
    /// and the engine passes audio through unprocessed.
    pub mono: bool,
}

/// Streaming layout + mono detector. Feed it interleaved 12-channel blocks.
#[derive(Debug, Clone)]
pub struct LayoutDetector {
    cfg: DetectorConfig,
    sample_rate: f32,
    active_ms: f32,
    dual_mono_ratio: f32,
    back_center_ratio: f32,
    derived_ratio: f32,
    since_active: [f32; DEVICE_CHANNELS],
    back_center_time: f32,
    mono: bool,
    mono_time: f32,
    non_mono_time: f32,
    last: Detection,
}

impl LayoutDetector {
    pub fn new(cfg: DetectorConfig, sample_rate: f32) -> Self {
        assert!(sample_rate > 0.0, "sample rate must be positive");
        Self {
            cfg,
            sample_rate,
            active_ms: dbfs_to_mean_square(cfg.active_threshold_dbfs),
            dual_mono_ratio: dbfs_to_mean_square(-cfg.dual_mono_db),
            back_center_ratio: dbfs_to_mean_square(-cfg.back_center_db),
            derived_ratio: dbfs_to_mean_square(-cfg.derived_db),
            since_active: [f32::INFINITY; DEVICE_CHANNELS],
            back_center_time: 0.0,
            mono: false,
            mono_time: 0.0,
            non_mono_time: 0.0,
            last: Detection {
                layout: None,
                active: ChannelSet::EMPTY,
                nonstandard: false,
                mono: false,
            },
        }
    }

    pub fn config(&self) -> DetectorConfig {
        self.cfg
    }

    /// Reset all state (e.g. after the user presses "Stop until format changes").
    pub fn reset(&mut self) {
        *self = Self::new(self.cfg, self.sample_rate);
    }

    /// Analyse one block of interleaved 12-channel audio.
    ///
    /// # Panics
    /// If `interleaved.len()` is not a multiple of 12.
    pub fn process_block(&mut self, interleaved: &[f32]) -> Detection {
        assert_eq!(
            interleaved.len() % DEVICE_CHANNELS,
            0,
            "block must contain whole 12-channel frames"
        );
        let frames = interleaved.len() / DEVICE_CHANNELS;
        if frames == 0 {
            return self.last;
        }
        let dt = frames as f32 / self.sample_rate;

        // Per-channel energy plus L±R and BL±BR energies, in one pass.
        let mut sum_sq = [0f64; DEVICE_CHANNELS];
        // Cross terms with FL and FR, to spot channels that are only a mix
        // of the front pair (system upmixing, see `ignore_derived`).
        let mut x_l = [0f64; DEVICE_CHANNELS];
        let mut x_r = [0f64; DEVICE_CHANNELS];
        let (mut lr_sum, mut lr_diff, mut b_sum, mut b_diff) = (0f64, 0f64, 0f64, 0f64);
        let (frames_arr, _) = interleaved.as_chunks::<DEVICE_CHANNELS>();
        for frame in frames_arr {
            let (l, r) = (f64::from(frame[0]), f64::from(frame[1]));
            for c in 0..DEVICE_CHANNELS {
                let x = f64::from(frame[c]);
                sum_sq[c] += x * x;
                x_l[c] += x * l;
                x_r[c] += x * r;
            }
            lr_sum += (l + r) * (l + r);
            lr_diff += (l - r) * (l - r);
            let (bl, br) = (f64::from(frame[4]), f64::from(frame[5]));
            b_sum += (bl + br) * (bl + br);
            b_diff += (bl - br) * (bl - br);
        }

        // Least-squares fit X ≈ a·FL + b·FR; a near-perfect fit means the
        // channel was synthesized by the OS mixer from a stereo stream.
        let (ll, rr, lr) = (sum_sq[0], sum_sq[1], x_l[1]);
        let det = ll * rr - lr * lr;
        let derived = |c: usize| -> bool {
            if !self.cfg.ignore_derived || c < 2 || det <= 1e-12 * ll * rr || sum_sq[c] <= 0.0 {
                return false;
            }
            let a = (x_l[c] * rr - x_r[c] * lr) / det;
            let b = (x_r[c] * ll - x_l[c] * lr) / det;
            let residual = sum_sq[c] - (a * x_l[c] + b * x_r[c]);
            residual <= sum_sq[c] * f64::from(self.derived_ratio)
        };

        let mut active_now = ChannelSet::EMPTY;
        for (i, ch) in Channel::ALL.iter().enumerate() {
            let ms = (sum_sq[i] / frames as f64) as f32;
            if ms > self.active_ms && !derived(i) {
                active_now = active_now.with(*ch);
            }
        }
        // Time only passes while something plays: pauses keep the layout.
        for (i, ch) in Channel::ALL.iter().enumerate() {
            if active_now.contains(*ch) {
                self.since_active[i] = 0.0;
            } else if !active_now.is_empty() {
                self.since_active[i] += dt;
            }
        }

        let mut active = ChannelSet::EMPTY;
        let mut layout_active = ChannelSet::EMPTY;
        for (i, ch) in Channel::ALL.iter().enumerate() {
            if self.since_active[i] <= self.cfg.hold_secs {
                active = active.with(*ch);
            }
            if self.since_active[i] <= self.cfg.layout_hold_secs.max(self.cfg.hold_secs) {
                layout_active = layout_active.with(*ch);
            }
        }

        // --- mono / dual-mono / single-channel ---
        if !active_now.is_empty() {
            let single = active_now.len() == 1;
            let dual_mono =
                active_now == FRONT && lr_diff <= lr_sum * f64::from(self.dual_mono_ratio);
            if single || dual_mono {
                self.mono_time += dt;
                self.non_mono_time = 0.0;
            } else {
                self.non_mono_time += dt;
                self.mono_time = 0.0;
            }
            if !self.mono && self.mono_time >= self.cfg.mono_trigger_secs {
                self.mono = true;
            } else if self.mono && self.non_mono_time >= self.cfg.mono_clear_secs {
                self.mono = false;
            }
        }
        // Silence changes nothing: it neither triggers nor clears the error.

        // --- 6.1: identical BL/BR pair carrying signal ---
        let backs_now = active_now.contains(BackLeft) && active_now.contains(BackRight);
        if backs_now {
            if b_diff <= b_sum * f64::from(self.back_center_ratio) {
                self.back_center_time += dt;
            } else {
                self.back_center_time = 0.0;
            }
        }

        let (layout, nonstandard) = match snap_to_layout(layout_active) {
            None => (self.last.layout, self.last.nonstandard),
            Some((layout, _, exact)) => {
                let layout = if layout == Layout::Surround71
                    && self.back_center_time >= self.cfg.mono_trigger_secs
                {
                    Layout::Surround61
                } else {
                    layout
                };
                (Some(layout), !exact)
            }
        };

        self.last = Detection {
            layout,
            active,
            nonstandard,
            mono: self.mono,
        };
        self.last
    }
}

#[cfg(test)]
mod tests;
