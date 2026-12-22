// SPDX-License-Identifier: AGPL-3.0-only
//! "Real surround speakers" output (plan 7.3): route virtual speakers to the
//! user's actual speakers, pan channels the system lacks, bass-manage into the
//! subwoofer, and apply per-speaker level and delay.

use dsp_core::biquad::{BUTTERWORTH_Q, Biquad, FilterKind};
use dsp_core::db_to_gain;
use dsp_core::delay::DelayLine;
use layout_detect::{Channel, ChannelSet};

use crate::params::{GlobalParams, SpeakerSpot};
use crate::speakers::{FL, FR, Position, SLOT_CHANNELS, SLOTS, nominal_position};

const MAX_DELAY_MS: f32 = 50.0;

#[derive(Debug, Clone)]
pub struct SpeakerOut {
    sample_rate: f32,
    /// Output channels in device order.
    channels: Vec<Channel>,
    lfe_index: Option<usize>,
    /// `matrix[slot][out]` gains.
    matrix: Vec<Vec<f32>>,
    lfe_matrix: Vec<f32>,
    level: Vec<f32>,
    delay: Vec<DelayLine>,
    hp: Vec<[Biquad; 2]>,
    lp: Vec<[Biquad; 2]>,
    crossover_hz: f32,
    virtualize: bool,
    /// Placed app: where the front pair is panned instead of FL/FR.
    placement: Option<[Position; 2]>,
    // Speaker rings for panning (capacity reserved up front, so rebuilding
    // them never allocates).
    present: Vec<(usize, Position)>,
    horizontal: Vec<(usize, Position)>,
    tops: Vec<(usize, Position)>,
    /// Where the real speakers stand (device channel order).
    spots: [Option<SpeakerSpot>; 12],
    /// Where each slot should sound from (standard spots unless moved).
    targets: [Position; SLOTS],
    /// Manual trims (from the settings), before distance compensation.
    trim_level: Vec<f32>,
    trim_delay_ms: Vec<f32>,
}

impl SpeakerOut {
    /// # Panics
    /// If `outputs` lacks a front left/right pair.
    pub fn new(sample_rate: f32, outputs: ChannelSet, g: &GlobalParams) -> Self {
        assert!(
            outputs.contains(Channel::FrontLeft) && outputs.contains(Channel::FrontRight),
            "speaker output needs at least front left and right"
        );
        let channels: Vec<Channel> = Channel::ALL
            .iter()
            .copied()
            .filter(|c| outputs.contains(*c))
            .collect();
        let n = channels.len();
        let lfe_index = channels.iter().position(|c| *c == Channel::Lfe);
        let max_delay = (MAX_DELAY_MS * 1e-3 * sample_rate).ceil() as usize;
        let mut me = Self {
            sample_rate,
            lfe_index,
            matrix: vec![vec![0.0; n]; SLOTS],
            lfe_matrix: vec![0.0; n],
            level: vec![1.0; n],
            delay: (0..n).map(|_| DelayLine::new(max_delay)).collect(),
            hp: vec![[Biquad::default(); 2]; n],
            lp: vec![[Biquad::default(); 2]; n],
            crossover_hz: -1.0,
            virtualize: !g.virtualize_missing,
            placement: None,
            present: Vec::with_capacity(12),
            horizontal: Vec::with_capacity(12),
            tops: Vec::with_capacity(12),
            spots: g.speaker_spots,
            targets: SLOT_CHANNELS.map(nominal_position),
            trim_level: vec![1.0; n],
            trim_delay_ms: vec![0.0; n],
            channels,
        };
        me.build_rings();
        me.build_matrix();
        me.configure(g);
        me
    }

    /// Where a real speaker is: placed by hand, or its standard spot.
    fn speaker_position(&self, ch: Channel) -> Position {
        self.spots[ch as usize].map_or_else(
            || nominal_position(ch),
            |s| Position {
                azimuth_deg: s.azimuth_deg,
                elevation_deg: s.elevation_deg,
            },
        )
    }

    /// Panning rings from the speakers' positions. Allocation-free.
    fn build_rings(&mut self) {
        self.present.clear();
        self.horizontal.clear();
        self.tops.clear();
        for (i, c) in self.channels.iter().enumerate() {
            if *c == Channel::Lfe {
                continue;
            }
            let p = self.speaker_position(*c);
            self.present.push((i, p));
            // Height speakers: raised well above ear level.
            if p.elevation_deg > 20.0 {
                self.tops.push((i, p));
            } else {
                self.horizontal.push((i, p));
            }
        }
    }

    /// Whether anything was placed by hand (otherwise each channel simply
    /// goes to its own speaker, as before).
    fn custom(&self) -> bool {
        self.spots.iter().any(Option::is_some)
            || self
                .targets
                .iter()
                .zip(SLOT_CHANNELS)
                .any(|(t, c)| *t != nominal_position(c))
    }

    /// Where each slot should sound from (`speakers::speaker_targets`).
    /// Allocation-free; rebuilds the panning only when they change.
    pub fn set_targets(&mut self, targets: [Position; SLOTS]) {
        if self.targets != targets {
            self.targets = targets;
            self.build_matrix();
        }
    }

    pub fn channels(&self) -> &[Channel] {
        &self.channels
    }

    pub fn configure(&mut self, g: &GlobalParams) {
        for (i, ch) in self.channels.iter().enumerate() {
            self.trim_level[i] = db_to_gain(g.speaker_level_db[*ch as usize]);
            self.trim_delay_ms[i] = g.speaker_delay_ms[*ch as usize];
        }
        if g.speaker_spots != self.spots {
            self.spots = g.speaker_spots;
            self.build_rings();
            self.build_matrix();
        }
        self.apply_distances();
        if (g.bass_crossover_hz - self.crossover_hz).abs() > 0.5 {
            self.crossover_hz = g.bass_crossover_hz;
            let hp = Biquad::design(
                FilterKind::HighPass,
                g.bass_crossover_hz,
                BUTTERWORTH_Q,
                self.sample_rate,
            );
            let lp = Biquad::design(
                FilterKind::LowPass,
                g.bass_crossover_hz,
                BUTTERWORTH_Q,
                self.sample_rate,
            );
            self.hp.iter_mut().for_each(|f| *f = [hp, hp]);
            self.lp.iter_mut().for_each(|f| *f = [lp, lp]);
        }
        if g.virtualize_missing != self.virtualize {
            self.virtualize = g.virtualize_missing;
            self.build_matrix();
        }
    }

    /// Pan the front pair (FL/FR slots) to these positions instead of the
    /// front speakers (`None` = normal). Allocation-free.
    pub fn set_placement(&mut self, placement: Option<[Position; 2]>) {
        if self.placement != placement {
            self.placement = placement;
            self.build_matrix();
        }
    }

    /// Level and delay: the manual trims, plus evening out the speakers'
    /// distances so every speaker's sound arrives at the same time and
    /// level as the farthest one's.
    fn apply_distances(&mut self) {
        let dist = |ch: Channel| {
            self.spots[ch as usize].map_or(SpeakerSpot::DEFAULT_DISTANCE_M, |s| s.distance_m)
        };
        let far = self
            .channels
            .iter()
            .map(|c| dist(*c))
            .fold(SpeakerSpot::MIN_DISTANCE_M, f32::max);
        for (i, ch) in self.channels.iter().enumerate() {
            let d = dist(*ch);
            let extra_ms = (far - d) / 343.0 * 1000.0;
            self.level[i] = self.trim_level[i] * (d / far).clamp(0.1, 1.0);
            let ms = (self.trim_delay_ms[i] + extra_ms).min(MAX_DELAY_MS);
            self.delay[i].set_delay((ms * 1e-3 * self.sample_rate).round() as usize);
        }
    }

    /// Pan one slot to `target` on the speakers (gains added into `row`).
    fn pan(
        horizontal: &[(usize, Position)],
        tops: &[(usize, Position)],
        row: &mut [f32],
        target: Position,
    ) {
        let (a, b, t) = pair_for(horizontal, target.azimuth_deg);
        let theta = t * std::f32::consts::FRAC_PI_2;
        let up = (target.elevation_deg / 45.0).clamp(0.0, 1.0);
        if tops.len() >= 2 {
            // Raised sounds lean on the height speakers.
            let floor = (1.0 - up).sqrt();
            row[a] += floor * theta.cos();
            row[b] += floor * theta.sin();
            if up > 0.0 {
                let (ta, tb, tt) = pair_for(tops, target.azimuth_deg);
                let th = tt * std::f32::consts::FRAC_PI_2;
                row[ta] += up.sqrt() * th.cos();
                row[tb] += up.sqrt() * th.sin();
            }
        } else {
            // No height speakers: raised sounds fold down at −3 dB.
            let gain = if up > 0.0 {
                std::f32::consts::FRAC_1_SQRT_2
            } else {
                1.0
            };
            row[a] += gain * theta.cos();
            row[b] += gain * theta.sin();
        }
    }

    fn build_matrix(&mut self) {
        let n = self.channels.len();
        let ring: &[(usize, Position)] = if self.horizontal.len() >= 2 {
            &self.horizontal
        } else {
            &self.present
        };
        for slot in 0..SLOTS {
            let row = &mut self.matrix[slot];
            row.iter_mut().for_each(|g| *g = 0.0);
            let ch = SLOT_CHANNELS[slot];
            if let Some(i) = self.channels.iter().position(|c| *c == ch) {
                row[i] = 1.0;
            } else if self.virtualize {
                let target = nominal_position(ch);
                // Heights fold down at −3 dB onto the horizontal ring.
                let gain = if target.elevation_deg > 0.0 {
                    std::f32::consts::FRAC_1_SQRT_2
                } else {
                    1.0
                };
                let (a, b, t) = pair_for(ring, target.azimuth_deg);
                let theta = t * std::f32::consts::FRAC_PI_2;
                row[a] += gain * theta.cos();
                row[b] += gain * theta.sin();
            }
        }
        // Speakers or sound positions placed by hand: pan every slot from
        // where it should sound to where the speakers really are.
        if self.custom() {
            let horizontal: &[(usize, Position)] = if self.horizontal.len() >= 2 {
                &self.horizontal
            } else {
                &self.present
            };
            for slot in 0..SLOTS {
                let row = &mut self.matrix[slot];
                row.iter_mut().for_each(|g| *g = 0.0);
                let has = self.channels.contains(&SLOT_CHANNELS[slot]);
                if has || self.virtualize {
                    Self::pan(horizontal, &self.tops, row, self.targets[slot]);
                }
            }
        }
        // Placed app: its stereo pair is panned to the placement positions.
        if let Some(ears) = self.placement {
            let tops = &self.tops;
            for (slot, target) in [(FL, ears[0]), (FR, ears[1])] {
                let row = &mut self.matrix[slot];
                row.iter_mut().for_each(|g| *g = 0.0);
                let (a, b, t) = pair_for(ring, target.azimuth_deg);
                let theta = t * std::f32::consts::FRAC_PI_2;
                // Raised screens lean on height speakers when present.
                let up = (target.elevation_deg / 45.0).clamp(0.0, 1.0);
                let floor = if tops.len() >= 2 {
                    (1.0 - up).sqrt()
                } else {
                    1.0
                };
                row[a] += floor * theta.cos();
                row[b] += floor * theta.sin();
                if tops.len() >= 2 && up > 0.0 {
                    let (ta, tb, tt) = pair_for(tops, target.azimuth_deg);
                    let th = tt * std::f32::consts::FRAC_PI_2;
                    row[ta] += up.sqrt() * th.cos();
                    row[tb] += up.sqrt() * th.sin();
                }
            }
        }
        // LFE: to the sub if present, otherwise split to the fronts at −3 dB.
        self.lfe_matrix.iter_mut().for_each(|g| *g = 0.0);
        let _ = n;
        match self.lfe_index {
            Some(i) => self.lfe_matrix[i] = 1.0,
            None => {
                for (i, c) in self.channels.iter().enumerate() {
                    if matches!(c, Channel::FrontLeft | Channel::FrontRight) {
                        self.lfe_matrix[i] = std::f32::consts::FRAC_1_SQRT_2;
                    }
                }
            }
        }
    }

    /// Mix `feeds` + `lfe` into interleaved `out` (one frame per `lfe` sample).
    pub fn process(&mut self, feeds: &[Vec<f32>; SLOTS], lfe: &[f32], out: &mut [f32]) {
        let n = self.channels.len();
        let frames = lfe.len();
        assert_eq!(out.len(), frames * n);
        for f in 0..frames {
            let frame = &mut out[f * n..(f + 1) * n];
            for (o, &g) in frame.iter_mut().zip(&self.lfe_matrix) {
                *o = lfe[f] * g;
            }
            for (slot, feed) in feeds.iter().enumerate() {
                let x = feed[f];
                if x != 0.0 {
                    for (o, &g) in frame.iter_mut().zip(&self.matrix[slot]) {
                        *o += x * g;
                    }
                }
            }
            // Bass management: mains' lows go to the sub.
            if let Some(sub) = self.lfe_index {
                let mut lows = 0.0;
                for i in 0..n {
                    if i == sub {
                        continue;
                    }
                    let x = frame[i];
                    let [lp0, lp1] = &mut self.lp[i];
                    lows += lp1.tick(lp0.tick(x));
                    let [hp0, hp1] = &mut self.hp[i];
                    frame[i] = hp1.tick(hp0.tick(x));
                }
                frame[sub] += lows;
            }
            for i in 0..n {
                frame[i] = self.delay[i].tick(frame[i] * self.level[i]);
            }
        }
    }

    pub fn reset(&mut self) {
        self.delay.iter_mut().for_each(DelayLine::reset);
        for f in self.hp.iter_mut().chain(self.lp.iter_mut()) {
            f.iter_mut().for_each(Biquad::reset);
        }
    }
}

/// Adjacent pair of speakers (by azimuth) around `az`, and the pan position
/// `t` (0 = first, 1 = second) between them.
/// The two ring speakers either side of `az` and how far between them it
/// lies (0 = first, 1 = second). Allocation-free.
fn pair_for(ring: &[(usize, Position)], az: f32) -> (usize, usize, f32) {
    let norm = |a: f32| a.rem_euclid(360.0);
    let target = norm(az);
    // Nearest speaker at or "below" the target going around the circle,
    // and the nearest strictly above it.
    let mut below: Option<(usize, f32)> = None; // (index, distance down)
    let mut above: Option<(usize, f32)> = None; // (index, distance up)
    for &(i, p) in ring {
        let a = norm(p.azimuth_deg);
        let down = norm(target - a);
        let up = norm(a - target);
        if below.is_none_or(|(_, d)| down < d) {
            below = Some((i, down));
        }
        if up > 0.0 && above.is_none_or(|(_, d)| up < d) {
            above = Some((i, up));
        }
    }
    match (below, above) {
        (Some((ia, da)), Some((ib, db))) => {
            let span = (da + db).max(1e-3);
            (ia, ib, da / span)
        }
        (Some((ia, _)), None) => (ia, ia, 0.0),
        _ => (0, 0, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speakers::{BL, FL, TFL};

    fn set(chs: &[Channel]) -> ChannelSet {
        ChannelSet::of(chs)
    }

    const S51: [Channel; 6] = [
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::Lfe,
        Channel::SideLeft,
        Channel::SideRight,
    ];

    #[test]
    fn present_channels_route_directly() {
        let out = SpeakerOut::new(48_000.0, set(&S51), &GlobalParams::default());
        let fl = out
            .channels
            .iter()
            .position(|c| *c == Channel::FrontLeft)
            .unwrap();
        assert_eq!(out.matrix[FL][fl], 1.0);
        assert_eq!(out.matrix[FL].iter().sum::<f32>(), 1.0);
    }

    #[test]
    fn missing_back_left_pans_to_side_left() {
        let out = SpeakerOut::new(48_000.0, set(&S51), &GlobalParams::default());
        let row = &out.matrix[BL];
        let sl = out
            .channels
            .iter()
            .position(|c| *c == Channel::SideLeft)
            .unwrap();
        let loudest = row
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap()
            .0;
        assert_eq!(loudest, sl);
        let power: f32 = row.iter().map(|g| g * g).sum();
        assert!((power - 1.0).abs() < 1e-4, "constant power: {power}");
    }

    #[test]
    fn missing_height_folds_down_quieter() {
        let out = SpeakerOut::new(48_000.0, set(&S51), &GlobalParams::default());
        let power: f32 = out.matrix[TFL].iter().map(|g| g * g).sum();
        assert!((power - 0.5).abs() < 1e-4);
    }

    #[test]
    fn virtualize_off_drops_missing() {
        let g = GlobalParams {
            virtualize_missing: false,
            ..GlobalParams::default()
        };
        let out = SpeakerOut::new(48_000.0, set(&S51), &g);
        assert!(out.matrix[BL].iter().all(|v| *v == 0.0));
    }

    #[test]
    fn no_sub_sends_lfe_to_fronts() {
        let out = SpeakerOut::new(
            48_000.0,
            set(&[Channel::FrontLeft, Channel::FrontRight]),
            &GlobalParams::default(),
        );
        assert!(
            out.lfe_matrix
                .iter()
                .all(|g| (*g - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6)
        );
    }

    fn index(out: &SpeakerOut, ch: Channel) -> usize {
        out.channels.iter().position(|c| *c == ch).expect("channel")
    }

    fn spot(az: f32, el: f32, d: f32) -> Option<SpeakerSpot> {
        Some(SpeakerSpot {
            azimuth_deg: az,
            elevation_deg: el,
            distance_m: d,
        })
    }

    #[test]
    fn a_real_speaker_out_of_place_shares_its_channel_with_a_neighbour() {
        // The front left speaker really stands at 60° (not 30°): front
        // left sound is panned between it and the centre to land at 30°.
        let mut g = GlobalParams::default();
        g.speaker_spots[Channel::FrontLeft as usize] = spot(60.0, 0.0, 2.0);
        let out = SpeakerOut::new(48_000.0, set(&S51), &g);
        let row = &out.matrix[FL];
        let (fl, fc) = (
            index(&out, Channel::FrontLeft),
            index(&out, Channel::FrontCenter),
        );
        assert!(row[fl] > 0.3 && row[fc] > 0.3, "{row:?}");
        // Halfway between 0° and 60°: equal power on both.
        assert!((row[fl] - row[fc]).abs() < 1e-3, "{row:?}");
        let power: f32 = row.iter().map(|g| g * g).sum();
        assert!((power - 1.0).abs() < 1e-4);
    }

    #[test]
    fn nearer_speakers_are_delayed_and_turned_down() {
        // Front left 1 m away, the rest at the default 2 m: its sound
        // waits ~2.9 ms and plays at half level, so both arrive together.
        let mut g = GlobalParams::default();
        g.speaker_spots[Channel::FrontLeft as usize] = spot(30.0, 0.0, 1.0);
        let out = SpeakerOut::new(48_000.0, set(&S51), &g);
        let (fl, fr) = (
            index(&out, Channel::FrontLeft),
            index(&out, Channel::FrontRight),
        );
        assert!((out.level[fl] - 0.5).abs() < 1e-4, "{}", out.level[fl]);
        assert!((out.level[fr] - 1.0).abs() < 1e-4);
        let want = (1.0 / 343.0 * 48_000.0f32).round() as usize;
        assert_eq!(out.delay[fl].delay(), want);
        assert_eq!(out.delay[fr].delay(), 0);
        // Still straight to its own speaker (it stands at its standard angle).
        assert!((out.matrix[FL][fl] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn a_sound_moved_by_hand_comes_from_its_new_place() {
        // Front left sound moved round to 100° (the side left speaker).
        let mut out = SpeakerOut::new(48_000.0, set(&S51), &GlobalParams::default());
        let mut targets = SLOT_CHANNELS.map(nominal_position);
        targets[FL] = Position {
            azimuth_deg: 100.0,
            elevation_deg: 0.0,
        };
        out.set_targets(targets);
        let (fl, sl) = (
            index(&out, Channel::FrontLeft),
            index(&out, Channel::SideLeft),
        );
        assert!(
            (out.matrix[FL][sl] - 1.0).abs() < 1e-4,
            "{:?}",
            out.matrix[FL]
        );
        assert!(out.matrix[FL][fl].abs() < 1e-4);
        // Others untouched.
        assert!(
            (out.matrix[crate::speakers::FR][index(&out, Channel::FrontRight)] - 1.0).abs() < 1e-4
        );
    }
}
