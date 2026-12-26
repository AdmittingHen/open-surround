// SPDX-License-Identifier: AGPL-3.0-only
//! User-facing parameters (plan sections 7.1–7.3). Defaults are
//! "proposed, tunable" starting points for listening tests (M8).

use layout_detect::Layout;
use serde::{Deserialize, Serialize};

/// How the result is played back (plan section 2, "Output modes").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputMode {
    /// Binaural HRTF rendering to two ears.
    #[default]
    Headphones,
    /// Binaural rendering + crosstalk cancellation for two speakers.
    StereoSpeakers,
    /// Map virtual speakers onto a real multichannel speaker system.
    SurroundSpeakers,
}

/// Block size / upmix trade-off (plan section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatencyMode {
    /// 128-frame partitions, time-domain upmix.
    #[default]
    LowLatency,
    /// 256-frame partitions (quality upmix arrives in a later milestone).
    Quality,
}

impl LatencyMode {
    pub const fn block_frames(self) -> usize {
        match self {
            LatencyMode::LowLatency => 128,
            LatencyMode::Quality => 256,
        }
    }
}

/// Global sliders (apply to every layout).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalParams {
    /// 0 = plain stereo downmix, 1 = full virtualization.
    pub surround_intensity: f32,
    /// 0..1, maps to reverb size / decay.
    pub room_size: f32,
    /// 0..1 wet level.
    pub room_mix: f32,
    /// Perceived speaker distance in metres (1..5).
    pub virtual_distance_m: f32,
    /// 0..1 scales both real and synthesized height channels.
    pub height_strength: f32,
    /// Bass-management crossover for real-speaker output (Hz).
    pub bass_crossover_hz: f32,
    /// 0..1 headphone crossfeed.
    pub crossfeed: f32,
    /// Mono gets the full surround treatment too (it plays from both front
    /// speakers, through room, EQ and dynamic EQ) instead of passing
    /// through untouched. Off by default: mono has no placement to work
    /// from, so the app shows a notice while mono plays this way.
    pub process_mono: bool,
    pub output_gain_db: f32,
    pub output_mode: OutputMode,
    /// Stereo-speaker mode: each speaker's angle from centre (degrees).
    pub speaker_angle_deg: f32,
    /// Stereo-speaker mode: crosstalk cancellation strength 0..1.
    pub xtc_strength: f32,
    /// Real-speaker mode: render channels the system lacks via panning.
    pub virtualize_missing: bool,
    /// Real-speaker mode: per-channel trim (dB), device channel order.
    pub speaker_level_db: [f32; 12],
    /// Real-speaker mode: per-channel delay (ms), device channel order.
    pub speaker_delay_ms: [f32; 12],
    /// Real-speaker mode: where each real speaker stands (device channel
    /// order; `None` = its standard spot). Panning uses these, and level
    /// and delay are evened out from their distances.
    pub speaker_spots: [Option<SpeakerSpot>; 12],
}

/// Where a speaker (real or virtual) is, around the listener. Azimuth
/// positive = left (SOFA convention), 0 = straight ahead.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeakerSpot {
    pub azimuth_deg: f32,
    pub elevation_deg: f32,
    pub distance_m: f32,
}

impl Default for SpeakerSpot {
    fn default() -> Self {
        Self {
            azimuth_deg: 0.0,
            elevation_deg: 0.0,
            distance_m: SpeakerSpot::DEFAULT_DISTANCE_M,
        }
    }
}

impl SpeakerSpot {
    /// The distance a speaker counts as when it hasn't been placed.
    pub const DEFAULT_DISTANCE_M: f32 = 2.0;
    pub const MIN_DISTANCE_M: f32 = 0.5;
    pub const MAX_DISTANCE_M: f32 = 6.0;

    pub fn clamped(self) -> Self {
        let fix =
            |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        Self {
            azimuth_deg: fix(
                (self.azimuth_deg + 180.0).rem_euclid(360.0) - 180.0,
                -180.0,
                180.0,
                0.0,
            ),
            elevation_deg: fix(self.elevation_deg, -30.0, 80.0, 0.0),
            distance_m: fix(
                self.distance_m,
                Self::MIN_DISTANCE_M,
                Self::MAX_DISTANCE_M,
                Self::DEFAULT_DISTANCE_M,
            ),
        }
    }

    /// Level for a virtual speaker at this distance (1 at the default
    /// distance; nearer is louder), kept within ±12 dB.
    pub fn level(self) -> f32 {
        (Self::DEFAULT_DISTANCE_M / self.distance_m.max(0.1)).clamp(0.25, 4.0)
    }
}

impl Default for GlobalParams {
    fn default() -> Self {
        Self {
            surround_intensity: 1.0,
            room_size: 0.35,
            room_mix: 0.12,
            virtual_distance_m: 1.5,
            height_strength: 1.0,
            bass_crossover_hz: 80.0,
            crossfeed: 0.0,
            process_mono: false,
            output_gain_db: 0.0,
            output_mode: OutputMode::Headphones,
            speaker_angle_deg: 30.0,
            xtc_strength: 0.7,
            virtualize_missing: true,
            speaker_level_db: [0.0; 12],
            speaker_delay_ms: [0.0; 12],
            speaker_spots: [None; 12],
        }
    }
}

impl GlobalParams {
    /// Clamp every value into its safe range (plan section 10: imports are
    /// clamped, never trusted).
    pub fn clamped(mut self) -> Self {
        let d = Self::default();
        macro_rules! fin { ($($f:ident),*) => { $( if !self.$f.is_finite() { self.$f = d.$f; } )* } }
        fin!(
            surround_intensity,
            room_size,
            room_mix,
            virtual_distance_m,
            height_strength,
            bass_crossover_hz,
            crossfeed,
            output_gain_db,
            speaker_angle_deg,
            xtc_strength
        );
        for (v, dv) in self.speaker_level_db.iter_mut().zip(d.speaker_level_db) {
            if !v.is_finite() {
                *v = dv;
            }
        }
        for (v, dv) in self.speaker_delay_ms.iter_mut().zip(d.speaker_delay_ms) {
            if !v.is_finite() {
                *v = dv;
            }
        }
        self.surround_intensity = self.surround_intensity.clamp(0.0, 1.0);
        self.room_size = self.room_size.clamp(0.0, 1.0);
        self.room_mix = self.room_mix.clamp(0.0, 1.0);
        self.virtual_distance_m = self.virtual_distance_m.clamp(1.0, 5.0);
        self.height_strength = self.height_strength.clamp(0.0, 1.0);
        self.bass_crossover_hz = self.bass_crossover_hz.clamp(40.0, 200.0);
        self.crossfeed = self.crossfeed.clamp(0.0, 1.0);
        self.output_gain_db = self.output_gain_db.clamp(-30.0, 12.0);
        self.speaker_angle_deg = self.speaker_angle_deg.clamp(5.0, 60.0);
        self.xtc_strength = self.xtc_strength.clamp(0.0, 1.0);
        for v in &mut self.speaker_level_db {
            *v = v.clamp(-30.0, 12.0);
        }
        for v in &mut self.speaker_delay_ms {
            *v = v.clamp(0.0, 50.0);
        }
        for s in self.speaker_spots.iter_mut().flatten() {
            *s = s.clamped();
        }
        self
    }
}

/// Per-layout sliders. One struct covers every family; each layout's panel
/// shows only the fields listed in [`LayoutParams::fields_for`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutParams {
    // Stereo / 2.1 / 3.0 upmix
    pub center_extraction: f32,
    pub ambience_to_rear: f32,
    pub stereo_width: f32,
    pub rear_delay_ms: f32,
    pub height_synthesis: f32,
    // Fronts
    pub front_angle_deg: f32,
    pub center_level_db: f32,
    // LFE
    pub lfe_gain_db: f32,
    pub lfe_crossover_hz: f32,
    // 4.0 / 5.x surrounds
    pub surround_angle_deg: f32,
    /// 0 = surrounds at `surround_angle_deg`, 1 = moved fully to the rear (150°).
    pub side_vs_rear: f32,
    // 6.1 / 7.1
    pub side_angle_deg: f32,
    pub rear_angle_deg: f32,
    pub rear_spread: f32,
    pub back_center_width_deg: f32,
    // Heights
    pub height_elevation_deg: f32,
    pub height_level_db: f32,
    pub height_spread: f32,
    /// Virtual speakers moved by hand (slot order, see
    /// `speakers::SLOT_CHANNELS`; `None` = where the sliders put it).
    pub spots: [Option<SpeakerSpot>; crate::speakers::SLOTS],
}

/// Identifies a slider for UI generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutField {
    CenterExtraction,
    AmbienceToRear,
    StereoWidth,
    RearDelay,
    HeightSynthesis,
    FrontAngle,
    CenterLevel,
    LfeGain,
    LfeCrossover,
    SurroundAngle,
    SideVsRear,
    SideAngle,
    RearAngle,
    RearSpread,
    BackCenterWidth,
    HeightElevation,
    HeightLevel,
    HeightSpread,
}

impl Default for LayoutParams {
    fn default() -> Self {
        Self {
            center_extraction: 0.0,
            ambience_to_rear: 0.4,
            stereo_width: 1.0,
            rear_delay_ms: 12.0,
            height_synthesis: 0.25,
            front_angle_deg: 30.0,
            center_level_db: 0.0,
            lfe_gain_db: 0.0,
            lfe_crossover_hz: 120.0,
            surround_angle_deg: 110.0,
            side_vs_rear: 0.0,
            side_angle_deg: 90.0,
            rear_angle_deg: 150.0,
            rear_spread: 1.0,
            back_center_width_deg: 30.0,
            height_elevation_deg: 45.0,
            height_level_db: 0.0,
            height_spread: 0.5,
            spots: [None; crate::speakers::SLOTS],
        }
    }
}

impl LayoutParams {
    /// Starting values for a layout.
    pub fn default_for(layout: Layout) -> Self {
        let mut p = Self::default();
        if layout.has_height() {
            p.height_synthesis = 0.0;
        }
        p
    }

    /// Sliders shown for a layout (plan section 7.1 table).
    pub fn fields_for(layout: Layout) -> &'static [LayoutField] {
        use LayoutField::*;
        match layout {
            Layout::Stereo => &[
                CenterExtraction,
                AmbienceToRear,
                StereoWidth,
                FrontAngle,
                RearDelay,
                HeightSynthesis,
            ],
            Layout::Stereo21 => &[
                CenterExtraction,
                AmbienceToRear,
                StereoWidth,
                FrontAngle,
                RearDelay,
                HeightSynthesis,
                LfeCrossover,
                LfeGain,
            ],
            Layout::Surround30 => &[
                CenterLevel,
                FrontAngle,
                AmbienceToRear,
                RearDelay,
                HeightSynthesis,
            ],
            Layout::Quad40 | Layout::Surround50 | Layout::Surround51 => &[
                CenterLevel,
                FrontAngle,
                SurroundAngle,
                SideVsRear,
                LfeGain,
                LfeCrossover,
                HeightSynthesis,
            ],
            Layout::Surround61 | Layout::Surround71 => &[
                CenterLevel,
                FrontAngle,
                SideAngle,
                RearAngle,
                RearSpread,
                BackCenterWidth,
                LfeGain,
                LfeCrossover,
                HeightSynthesis,
            ],
            Layout::Atmos512 | Layout::Atmos514 => &[
                CenterLevel,
                FrontAngle,
                SurroundAngle,
                SideVsRear,
                LfeGain,
                LfeCrossover,
                HeightElevation,
                HeightLevel,
                HeightSpread,
            ],
            Layout::Atmos712 | Layout::Atmos714 => &[
                CenterLevel,
                FrontAngle,
                SideAngle,
                RearAngle,
                RearSpread,
                LfeGain,
                LfeCrossover,
                HeightElevation,
                HeightLevel,
                HeightSpread,
            ],
        }
    }

    pub fn clamped(mut self) -> Self {
        let d = Self::default();
        macro_rules! fin { ($($f:ident),*) => { $( if !self.$f.is_finite() { self.$f = d.$f; } )* } }
        fin!(
            center_extraction,
            ambience_to_rear,
            stereo_width,
            rear_delay_ms,
            height_synthesis,
            front_angle_deg,
            center_level_db,
            lfe_gain_db,
            lfe_crossover_hz,
            surround_angle_deg,
            side_vs_rear,
            side_angle_deg,
            rear_angle_deg,
            rear_spread,
            back_center_width_deg,
            height_elevation_deg,
            height_level_db,
            height_spread
        );
        self.center_extraction = self.center_extraction.clamp(0.0, 1.0);
        self.ambience_to_rear = self.ambience_to_rear.clamp(0.0, 1.0);
        self.stereo_width = self.stereo_width.clamp(0.0, 2.0);
        self.rear_delay_ms = self.rear_delay_ms.clamp(0.0, 40.0);
        self.height_synthesis = self.height_synthesis.clamp(0.0, 1.0);
        self.front_angle_deg = self.front_angle_deg.clamp(10.0, 60.0);
        self.center_level_db = self.center_level_db.clamp(-12.0, 12.0);
        self.lfe_gain_db = self.lfe_gain_db.clamp(-30.0, 10.0);
        self.lfe_crossover_hz = self.lfe_crossover_hz.clamp(40.0, 200.0);
        self.surround_angle_deg = self.surround_angle_deg.clamp(60.0, 150.0);
        self.side_vs_rear = self.side_vs_rear.clamp(0.0, 1.0);
        self.side_angle_deg = self.side_angle_deg.clamp(60.0, 120.0);
        self.rear_angle_deg = self.rear_angle_deg.clamp(120.0, 170.0);
        self.rear_spread = self.rear_spread.clamp(0.0, 1.0);
        self.back_center_width_deg = self.back_center_width_deg.clamp(0.0, 90.0);
        self.height_elevation_deg = self.height_elevation_deg.clamp(15.0, 75.0);
        for s in self.spots.iter_mut().flatten() {
            *s = s.clamped();
        }
        self.height_level_db = self.height_level_db.clamp(-30.0, 12.0);
        self.height_spread = self.height_spread.clamp(0.0, 1.0);
        self
    }
}

/// Parts of the processing one app skips (per-app bypass switches).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Bypass {
    /// Surround / virtualisation and room: the app plays as its own
    /// channels (still placed at its screen unless `placement` is set).
    pub surround: bool,
    /// The parametric EQ.
    pub eq: bool,
    /// The dynamic EQ preset.
    pub dynamic: bool,
    /// Screen placement: the app keeps full surround on any screen.
    pub placement: bool,
}

/// Where an app's sound comes from when it is on a side or upper monitor:
/// its stereo pair, narrowed to `width_deg`, centred at this direction.
/// Azimuth positive = left (SOFA convention), elevation positive = up.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub azimuth_deg: f32,
    pub elevation_deg: f32,
    pub width_deg: f32,
    /// Level for the screen's distance (1 = as loud as the front screen).
    #[serde(default = "unity")]
    pub level: f32,
}

fn unity() -> f32 {
    1.0
}

impl Placement {
    /// Values kept in range (and NaN repaired).
    pub fn clamped(self) -> Self {
        let fix =
            |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        Self {
            azimuth_deg: fix(self.azimuth_deg, -180.0, 180.0, 0.0),
            elevation_deg: fix(self.elevation_deg, -45.0, 80.0, 0.0),
            width_deg: fix(self.width_deg, 2.0, 90.0, 30.0),
            level: fix(self.level, 0.25, 2.0, 1.0),
        }
    }

    /// Positions of the left and right channels.
    pub fn ears(&self) -> [crate::speakers::Position; 2] {
        let p = self.clamped();
        let half = p.width_deg / 2.0;
        [
            crate::speakers::Position {
                azimuth_deg: p.azimuth_deg + half,
                elevation_deg: p.elevation_deg,
            },
            crate::speakers::Position {
                azimuth_deg: p.azimuth_deg - half,
                elevation_deg: p.elevation_deg,
            },
        ]
    }
}

#[cfg(test)]
mod spot_tests {
    use super::*;

    #[test]
    fn settings_without_speaker_spots_still_load() {
        // Saved before speakers could be placed by hand.
        let g: GlobalParams = serde_json::from_str(r#"{"room_mix":0.2}"#).expect("global");
        assert!(g.speaker_spots.iter().all(Option::is_none));
        let p: LayoutParams = serde_json::from_str(r#"{"front_angle_deg":35.0}"#).expect("layout");
        assert!(p.spots.iter().all(Option::is_none));
        // And placed ones round-trip, clamped on the way.
        let mut p = LayoutParams::default();
        p.spots[0] = Some(SpeakerSpot {
            azimuth_deg: 400.0,
            elevation_deg: 200.0,
            distance_m: 0.01,
        });
        let p = p.clamped();
        let s = p.spots[0].expect("kept");
        assert_eq!((s.azimuth_deg, s.elevation_deg), (40.0, 80.0));
        assert_eq!(s.distance_m, SpeakerSpot::MIN_DISTANCE_M);
        let back: LayoutParams =
            serde_json::from_str(&serde_json::to_string(&p).expect("json")).expect("parse");
        assert_eq!(back, p);
    }
}
