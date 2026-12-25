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
            "Place sounds across left, centre and right speakers",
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

/// What moving a slider each way does to the sound: (left/lower,
/// right/higher). Keyed by the slider's label; every slider has one.
pub fn directions(label: &str) -> Option<(&'static str, &'static str)> {
    Some(match label {
        // Global
        "Surround intensity" => (
            "Closer to plain stereo: sound stays between your ears, less sense of space around you.",
            "Full virtual surround: sound wraps around and behind you; effects and ambience come from all directions.",
        ),
        "Room size" => (
            "A small, tight room: short, dry reflections; close and intimate.",
            "A large hall: longer, more spacious reverb that lingers after each sound.",
        ),
        "Room mix" => (
            "Drier and more direct: clearer detail, but more \"inside your head\".",
            "More room sound: speakers feel further out in a real space, with a softer, more distant edge.",
        ),
        "Virtual distance" => (
            "Speakers feel close: direct, punchy and loud.",
            "Speakers feel further away: quieter direct sound with more room around it.",
        ),
        "Height strength" => (
            "Less sound from above: a flatter sound field at ear level.",
            "More sound from above: rain, aircraft and overhead effects stand out more.",
        ),
        "Crossfeed" => (
            "Each ear hears only its own side: widest, but hard-panned sounds can feel unnatural on headphones.",
            "Each ear hears a little of the other side, like speakers do: more relaxed and natural, slightly narrower.",
        ),
        "Speaker angle" => (
            "For speakers close together (e.g. a laptop or monitor speakers): the effect is tuned for a narrow setup.",
            "For speakers set wide apart: matches a wider desk or room setup.",
        ),
        "Crosstalk cancellation" => (
            "Gentler: natural speaker sound, a smaller 3D effect, works anywhere in the room.",
            "Stronger 3D effect from two speakers (sounds can appear beside you), but you need to sit in the sweet spot.",
        ),
        "Bass crossover" => (
            "Your main speakers play more of the bass; the subwoofer only gets the deepest notes.",
            "The subwoofer takes over more of the bass, easing the load on small main speakers.",
        ),
        "Output gain" => (
            "Quieter overall.",
            "Louder overall; the limiter catches peaks so it won't clip, but very high settings squash loud moments.",
        ),
        // Per layout
        "Center extraction" => (
            "0 %: voices and centred sounds stay spread across left and right, as in the original stereo: the most natural (the default).",
            "Sounds are re-placed across left, centre and right: more focused dialogue, but voices can change tone as they move between the centre and the sides (in between mixes both, which can sound hollow).",
        ),
        "Ambience to rear" => (
            "Everything stays in front of you.",
            "Echoes, crowd and room sound are also played from the virtual surrounds behind you: more immersive (nothing is taken out of the front).",
        ),
        "Stereo width" => (
            "Narrower front image, toward mono.",
            "Wider front image; very high settings can sound hollow.",
        ),
        "Rear delay" => (
            "Rear sound arrives right away: tighter, but it can pull sound toward the back.",
            "Rear sound arrives a little later: keeps the main sound anchored in front and makes the space feel bigger.",
        ),
        "Height synthesis" => (
            "No made-up height: only real height channels play from above.",
            "Ambience is lifted above you: the \"Atmos-like\" overhead layer gets stronger.",
        ),
        "Front angle" => (
            "Front speakers closer together: a narrower, more focused front.",
            "Front speakers further apart: a wider front stage.",
        ),
        "Dialog (center) level" => (
            "Quieter dialogue and centre sounds.",
            "Louder dialogue: easier to follow speech over music and effects.",
        ),
        "LFE gain" => (
            "Less low-frequency rumble from the effects channel (explosions, engines).",
            "More rumble and impact from the effects channel.",
        ),
        "LFE crossover" => (
            "Only the deepest rumble comes through the effects channel: tighter bass.",
            "More of the upper bass comes through the effects channel: fuller, boomier.",
        ),
        "Surround angle" => (
            "Surrounds sit more to your sides.",
            "Surrounds sit further behind you.",
        ),
        "Side ↔ rear placement" => (
            "Surround channels come from your sides.",
            "Surround channels come from behind you.",
        ),
        "Side angle" => (
            "Side speakers move slightly forward.",
            "Side speakers move slightly back.",
        ),
        "Rear angle" => (
            "Rear speakers sit more to the back-sides.",
            "Rear speakers sit more directly behind you.",
        ),
        "Rear spread" => (
            "Rear speakers close together behind you: a focused rear.",
            "Rear speakers spread apart: a wider sound behind you.",
        ),
        "Back-center width" => (
            "The back-centre channel is a tight point directly behind you.",
            "The back-centre channel is spread wider across the back.",
        ),
        "Height elevation" => (
            "Height speakers sit lower: overhead sound is closer to ear level.",
            "Height speakers sit higher: sound from directly overhead.",
        ),
        "Height level" => (
            "Quieter height channels.",
            "Louder height channels: more sound from above.",
        ),
        "Height spread" => (
            "Height speakers sit further to the front and back: overhead sound moves over you front to back.",
            "Height speakers sit closer to overhead at your sides.",
        ),
        // EQ, dynamic EQ, mixer, screens
        "Preamp" => (
            "Lowers the level before the EQ: leaves room for boosts so they don't clip.",
            "Raises the level before the EQ: louder, but big boosts may hit the limiter.",
        ),
        "Frequency" | "Freq" => (
            "Moves this band toward the bass (low notes, rumble, warmth).",
            "Moves this band toward the treble (clarity, sibilance, air).",
        ),
        "Gain" => (
            "Cuts this band: less of these frequencies.",
            "Boosts this band: more of these frequencies.",
        ),
        "Q" => (
            "A broad, gentle change across many frequencies.",
            "A narrow, precise change to just a few frequencies.",
        ),
        "Threshold" => (
            "The band reacts to quieter sounds: works more of the time.",
            "The band only reacts to loud sounds: works less often.",
        ),
        "Ratio" => (
            "A light, subtle reaction.",
            "A strong reaction: the band changes a lot once over the threshold.",
        ),
        "Attack" => (
            "Reacts instantly: catches sudden sounds, can sound abrupt.",
            "Reacts slowly: smoother, lets short peaks through.",
        ),
        "Release" => (
            "Lets go quickly: lively, can \"pump\".",
            "Lets go slowly: smoother and steadier.",
        ),
        "Max" => (
            "Limits how far the band can change: subtle.",
            "Lets the band change a lot: a stronger effect.",
        ),
        "Change speed" => (
            "Slower: only sound that lasts (a held note, speech, a long rumble) moves the EQ; short, sharp sounds like hits and clicks barely change it. Smoother, fewer artifacts.",
            "Faster: the EQ follows every hit and transient straight away. More responsive, but it can pump or sound jumpy.",
        ),
        "Intensity" => (
            "Weaker dynamic EQ: closer to the untouched sound.",
            "Stronger dynamic EQ: the preset's character is more pronounced.",
        ),
        "Volume" => (
            "This app is quieter in the mix (0 % is silent).",
            "This app is louder in the mix (100 % is its full level).",
        ),
        "Distance loss" => (
            "Distance matters less: far screens stay nearly as loud as the front one (0 % = no change).",
            "Distance matters more: far screens get much quieter and near ones louder (100 % = natural).",
        ),
        "Farthest screen at" => (
            "Side screens sound closer to straight ahead: a subtle shift.",
            "Side screens sound further round to your sides: a stronger sense of where each app is.",
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod direction_tests {
    use super::*;

    #[test]
    fn every_global_and_layout_slider_explains_both_directions() {
        use renderers::OutputMode;
        for mode in [
            OutputMode::Headphones,
            OutputMode::StereoSpeakers,
            OutputMode::SurroundSpeakers,
        ] {
            for f in GlobalField::for_mode(mode) {
                assert!(directions(f.spec().label).is_some(), "{}", f.spec().label);
            }
        }
        for l in layout_detect::Layout::ALL {
            for f in LayoutParams::fields_for(l) {
                assert!(
                    directions(layout_spec(*f).label).is_some(),
                    "{}",
                    layout_spec(*f).label
                );
            }
        }
    }
}
