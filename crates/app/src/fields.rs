// SPDX-License-Identifier: AGPL-3.0-only
//! Slider definitions: label, range, step, unit and accessors for every
//! global and per-layout parameter (plan 7.1 / 7.2).

use renderers::{GlobalParams, LayoutField, LayoutParams, OutputMode};

/// A slider's presentation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spec {
    pub label: &'static str,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub unit: &'static str,
    /// Display multiplier (e.g. 100 for percentages).
    pub scale: f32,
    pub help: &'static str,
}

const fn spec(
    label: &'static str,
    min: f32,
    max: f32,
    step: f32,
    unit: &'static str,
    scale: f32,
    help: &'static str,
) -> Spec {
    Spec {
        label,
        min,
        max,
        step,
        unit,
        scale,
        help,
    }
}

impl Spec {
    pub fn format(&self, v: f32) -> String {
        let shown = v * self.scale;
        if self.step * self.scale >= 1.0 {
            format!("{shown:.0} {}", self.unit)
        } else {
            format!("{shown:.1} {}", self.unit)
        }
        .trim_end()
        .to_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalField {
    SurroundIntensity,
    RoomSize,
    RoomMix,
    Distance,
    HeightStrength,
    Crossfeed,
    SpeakerAngle,
    XtcStrength,
    BassCrossover,
    OutputGain,
}

impl GlobalField {
    /// Sliders shown for an output mode.
    pub fn for_mode(mode: OutputMode) -> &'static [GlobalField] {
        use GlobalField::*;
        match mode {
            OutputMode::Headphones => &[
                SurroundIntensity,
                RoomSize,
                RoomMix,
                Distance,
                HeightStrength,
                Crossfeed,
                OutputGain,
            ],
            OutputMode::StereoSpeakers => &[
                SurroundIntensity,
                SpeakerAngle,
                XtcStrength,
                RoomSize,
                RoomMix,
                Distance,
                HeightStrength,
                OutputGain,
            ],
            OutputMode::SurroundSpeakers => &[HeightStrength, BassCrossover, OutputGain],
        }
    }

    pub fn spec(self) -> Spec {
        use GlobalField::*;
        match self {
            SurroundIntensity => spec(
                "Surround intensity",
                0.0,
                1.0,
                0.01,
                "%",
                100.0,
                "0 % = plain stereo downmix, 100 % = full virtual surround",
            ),
            RoomSize => spec(
                "Room size",
                0.0,
                1.0,
                0.01,
                "%",
                100.0,
                "Size and decay of the virtual room",
            ),
            RoomMix => spec(
                "Room mix",
                0.0,
                1.0,
                0.01,
                "%",
                100.0,
                "How much room sound is added",
            ),
            Distance => spec(
                "Virtual distance",
                1.0,
                5.0,
                0.1,
                "m",
                1.0,
                "How far away the virtual speakers seem",
            ),
            HeightStrength => spec(
                "Height strength",
                0.0,
                1.0,
                0.01,
                "%",
                100.0,
                "Level of real and synthesized height channels",
            ),
            Crossfeed => spec(
                "Crossfeed",
                0.0,
                1.0,
                0.01,
                "%",
                100.0,
                "Blend a little of each ear into the other",
            ),
            SpeakerAngle => spec(
                "Speaker angle",
                5.0,
                60.0,
                1.0,
                "°",
                1.0,
                "Each speaker's angle from centre",
            ),
            XtcStrength => spec(
                "Crosstalk cancellation",
                0.0,
                1.0,
                0.01,
                "%",
                100.0,
                "How strongly each speaker is kept from the far ear",
            ),
            BassCrossover => spec(
                "Bass crossover",
                40.0,
                200.0,
                1.0,
                "Hz",
                1.0,
                "Below this, bass goes to the subwoofer",
            ),
            OutputGain => spec(
                "Output gain",
                -30.0,
                12.0,
                0.5,
                "dB",
                1.0,
                "Overall level (the limiter stops clipping)",
            ),
        }
    }

    pub fn get(self, g: &GlobalParams) -> f32 {
        use GlobalField::*;
        match self {
            SurroundIntensity => g.surround_intensity,
            RoomSize => g.room_size,
            RoomMix => g.room_mix,
            Distance => g.virtual_distance_m,
            HeightStrength => g.height_strength,
            Crossfeed => g.crossfeed,
            SpeakerAngle => g.speaker_angle_deg,
            XtcStrength => g.xtc_strength,
            BassCrossover => g.bass_crossover_hz,
            OutputGain => g.output_gain_db,
        }
    }

    pub fn set(self, g: &mut GlobalParams, v: f32) {
        use GlobalField::*;
        let slot = match self {
            SurroundIntensity => &mut g.surround_intensity,
            RoomSize => &mut g.room_size,
            RoomMix => &mut g.room_mix,
            Distance => &mut g.virtual_distance_m,
            HeightStrength => &mut g.height_strength,
            Crossfeed => &mut g.crossfeed,
            SpeakerAngle => &mut g.speaker_angle_deg,
            XtcStrength => &mut g.xtc_strength,
            BassCrossover => &mut g.bass_crossover_hz,
            OutputGain => &mut g.output_gain_db,
        };
        *slot = v;
    }
}

pub fn layout_spec(f: LayoutField) -> Spec {
    use LayoutField::*;
    match f {
        CenterExtraction => spec(
            "Center extraction",
            0.0,
            1.0,
            0.01,
            "%",
            100.0,
            "Pull shared (centre) sound into a virtual centre speaker",
        ),
        AmbienceToRear => spec(
            "Ambience to rear",
            0.0,
            1.0,
            0.01,
            "%",
            100.0,
            "Send stereo ambience to the virtual surrounds",
        ),
        StereoWidth => spec(
            "Stereo width",
            0.0,
            2.0,
            0.01,
            "%",
            100.0,
            "Narrow or widen the front image",
        ),
        RearDelay => spec(
            "Rear delay",
            0.0,
            40.0,
            0.5,
            "ms",
            1.0,
            "Delay of synthesized rear sound",
        ),
        HeightSynthesis => spec(
            "Height synthesis",
            0.0,
            1.0,
            0.01,
            "%",
            100.0,
            "Create height from ambience (the \"Atmos-like\" layer)",
        ),
        FrontAngle => spec(
            "Front angle",
            10.0,
            60.0,
            1.0,
            "°",
            1.0,
            "Angle of the front left/right speakers",
        ),
        CenterLevel => spec(
            "Dialog (center) level",
            -12.0,
            12.0,
            0.5,
            "dB",
            1.0,
            "Centre channel level",
        ),
        LfeGain => spec(
            "LFE gain",
            -30.0,
            10.0,
            0.5,
            "dB",
            1.0,
            "Subwoofer channel level",
        ),
        LfeCrossover => spec(
            "LFE crossover",
            40.0,
            200.0,
            1.0,
            "Hz",
            1.0,
            "Low-pass for the LFE channel",
        ),
        SurroundAngle => spec(
            "Surround angle",
            60.0,
            150.0,
            1.0,
            "°",
            1.0,
            "Angle of the surround speakers",
        ),
        SideVsRear => spec(
            "Side ↔ rear placement",
            0.0,
            1.0,
            0.01,
            "%",
            100.0,
            "Move the surrounds from the side toward the rear",
        ),
        SideAngle => spec(
            "Side angle",
            60.0,
            120.0,
            1.0,
            "°",
            1.0,
            "Angle of the side speakers",
        ),
        RearAngle => spec(
            "Rear angle",
            120.0,
            170.0,
            1.0,
            "°",
            1.0,
            "Angle of the rear speakers",
        ),
        RearSpread => spec(
            "Rear spread",
            0.0,
            1.0,
            0.01,
            "%",
            100.0,
            "How far apart the rear speakers are",
        ),
        BackCenterWidth => spec(
            "Back-center width",
            0.0,
            90.0,
            1.0,
            "°",
            1.0,
            "Width of the 6.1 back-centre speaker pair",
        ),
        HeightElevation => spec(
            "Height elevation",
            15.0,
            75.0,
            1.0,
            "°",
            1.0,
            "How high the height speakers are",
        ),
        HeightLevel => spec(
            "Height level",
            -30.0,
            12.0,
            0.5,
            "dB",
            1.0,
            "Height channel level",
        ),
        HeightSpread => spec(
            "Height spread",
            0.0,
            1.0,
            0.01,
            "%",
            100.0,
            "Front/rear spacing of the height speakers",
        ),
    }
}

pub fn layout_get(p: &LayoutParams, f: LayoutField) -> f32 {
    *layout_slot(&mut p.clone(), f)
}

pub fn layout_set(p: &mut LayoutParams, f: LayoutField, v: f32) {
    *layout_slot(p, f) = v;
}

fn layout_slot(p: &mut LayoutParams, f: LayoutField) -> &mut f32 {
    use LayoutField::*;
    match f {
        CenterExtraction => &mut p.center_extraction,
        AmbienceToRear => &mut p.ambience_to_rear,
        StereoWidth => &mut p.stereo_width,
        RearDelay => &mut p.rear_delay_ms,
        HeightSynthesis => &mut p.height_synthesis,
        FrontAngle => &mut p.front_angle_deg,
        CenterLevel => &mut p.center_level_db,
        LfeGain => &mut p.lfe_gain_db,
        LfeCrossover => &mut p.lfe_crossover_hz,
        SurroundAngle => &mut p.surround_angle_deg,
        SideVsRear => &mut p.side_vs_rear,
        SideAngle => &mut p.side_angle_deg,
        RearAngle => &mut p.rear_angle_deg,
        RearSpread => &mut p.rear_spread,
        BackCenterWidth => &mut p.back_center_width_deg,
        HeightElevation => &mut p.height_elevation_deg,
        HeightLevel => &mut p.height_level_db,
        HeightSpread => &mut p.height_spread,
    }
}

/// Log-frequency slider mapping: position 0..=1000 ↔ 20 Hz..20 kHz.
pub fn freq_to_pos(f: f32) -> f32 {
    ((f.clamp(20.0, 20_000.0) / 20.0).log10() / 3.0 * 1000.0).round()
}

pub fn pos_to_freq(p: f32) -> f32 {
    let f = 20.0 * 10f32.powf(p.clamp(0.0, 1000.0) / 1000.0 * 3.0);
    // Round to musically sensible precision.
    if f < 100.0 {
        f.round()
    } else if f < 1000.0 {
        (f / 5.0).round() * 5.0
    } else {
        (f / 50.0).round() * 50.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_defaults_are_inside_slider_ranges() {
        let g = GlobalParams::default();
        for mode in [
            OutputMode::Headphones,
            OutputMode::StereoSpeakers,
            OutputMode::SurroundSpeakers,
        ] {
            for f in GlobalField::for_mode(mode) {
                let s = f.spec();
                let v = f.get(&g);
                assert!(v >= s.min && v <= s.max, "{:?} = {v}", f);
                let mut g2 = g;
                f.set(&mut g2, s.max);
                assert_eq!(f.get(&g2), s.max);
            }
        }
    }

    #[test]
    fn layout_slider_ranges_match_clamping() {
        let all = layout_detect::Layout::ALL;
        for l in all {
            for f in LayoutParams::fields_for(l) {
                let s = layout_spec(*f);
                let mut p = LayoutParams::default_for(l);
                let v = layout_get(&p, *f);
                assert!(v >= s.min && v <= s.max, "{f:?} default {v}");
                layout_set(&mut p, *f, s.max);
                assert_eq!(
                    layout_get(&p.clamped(), *f),
                    s.max,
                    "{f:?} max survives clamping"
                );
                layout_set(&mut p, *f, s.min);
                assert_eq!(
                    layout_get(&p.clamped(), *f),
                    s.min,
                    "{f:?} min survives clamping"
                );
            }
        }
    }

    #[test]
    fn frequency_mapping_round_trips() {
        for f in [20.0, 100.0, 1000.0, 10_000.0, 20_000.0] {
            let back = pos_to_freq(freq_to_pos(f));
            assert!((back - f).abs() / f < 0.02, "{f} → {back}");
        }
    }
}
