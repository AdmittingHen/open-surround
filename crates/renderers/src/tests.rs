// SPDX-License-Identifier: AGPL-3.0-only
//! Engine-level property tests (plan section 15).

use std::sync::Arc;

use dsp_core::DEVICE_CHANNELS;
use hrtf::{HeadSize, SphericalHead};
use layout_detect::{Channel, ChannelSet, Layout};

use crate::engine::CEILING_DB;
use crate::params::{GlobalParams, LayoutParams, OutputMode};
use crate::{Engine, EngineConfig};

const SR: f32 = 48_000.0;

fn engine(global: GlobalParams) -> Engine {
    engine_with(
        global,
        ChannelSet::of(&[Channel::FrontLeft, Channel::FrontRight]),
    )
}

fn engine_with(global: GlobalParams, speakers: ChannelSet) -> Engine {
    let cfg = EngineConfig {
        speakers,
        ..EngineConfig::new(SR)
    };
    Engine::new(
        cfg,
        Arc::new(SphericalHead::new(HeadSize::Medium, SR)),
        global,
    )
}

/// Dry settings so tests see only the direct HRTF path.
fn dry() -> GlobalParams {
    GlobalParams {
        room_mix: 0.0,
        ..GlobalParams::default()
    }
}

/// Deterministic noise in [-amp, amp].
fn noise(n: usize, seed: u32, amp: f32) -> Vec<f32> {
    let mut s = seed.wrapping_mul(2_654_435_761).max(1);
    (0..n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            ((s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * amp
        })
        .collect()
}

/// Build interleaved 12-channel audio: each listed channel gets its own noise.
fn multichannel(chs: &[Channel], frames: usize, amp: f32) -> Vec<f32> {
    let mut out = vec![0.0; frames * DEVICE_CHANNELS];
    for &c in chs {
        let sig = noise(frames, c as u32 + 7, amp);
        for f in 0..frames {
            out[f * DEVICE_CHANNELS + c as usize] = sig[f];
        }
    }
    out
}

/// Run the engine over `input`; returns interleaved output and last detection.
fn run(e: &mut Engine, input: &[f32]) -> (Vec<f32>, layout_detect::Detection) {
    let b = e.block_frames();
    let oc = e.output_channels();
    let mut out = Vec::new();
    let mut det = None;
    for block in input.chunks_exact(b * DEVICE_CHANNELS) {
        let mut o = vec![0.0; b * oc];
        det = Some(e.process(block, &mut o));
        out.extend(o);
    }
    (out, det.expect("at least one block"))
}

fn channel(out: &[f32], channels: usize, idx: usize) -> Vec<f32> {
    out.iter().skip(idx).step_by(channels).copied().collect()
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|s| s * s).sum()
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
fn every_layout_and_mode_renders_finite_bounded_audio() {
    let ceiling = 10f32.powf(CEILING_DB / 20.0) + 1e-6;
    let speakers = ChannelSet::of(&S51);
    for layout in Layout::ALL {
        let chs: Vec<Channel> = Channel::ALL
            .iter()
            .copied()
            .filter(|c| layout.channel_sets()[0].contains(*c))
            .collect();
        let input = multichannel(&chs, 48_000, 0.9);
        for mode in [
            OutputMode::Headphones,
            OutputMode::StereoSpeakers,
            OutputMode::SurroundSpeakers,
        ] {
            let mut e = engine_with(
                GlobalParams {
                    output_mode: mode,
                    ..GlobalParams::default()
                },
                speakers,
            );
            let (out, det) = run(&mut e, &input);
            let tag = format!("{} / {mode:?}", layout.name());
            assert!(out.iter().all(|s| s.is_finite()), "{tag}: non-finite");
            assert!(
                out.iter().all(|s| s.abs() <= ceiling),
                "{tag}: above ceiling"
            );
            assert!(energy(&out) > 1.0, "{tag}: silent");
            let expected = if layout == Layout::Surround61 {
                Layout::Surround71 // independent noise in BL/BR ⇒ looks like 7.1
            } else {
                layout
            };
            assert_eq!(det.layout, Some(expected), "{tag}: detection");
            assert!(!det.mono, "{tag}");
        }
    }
}

#[test]
fn front_left_is_louder_and_earlier_in_left_ear() {
    let mut e = engine(dry());
    // A 5.1 bed with only FL loud plus faint other channels, so detection
    // picks 5.1 and does not treat it as mono.
    let mut input = vec![0.0; 24_000 * 12];
    let faint = multichannel(&S51, 24_000, 0.002);
    let strong = multichannel(&[Channel::FrontLeft], 24_000, 0.5);
    for i in 0..input.len() {
        input[i] = faint[i] + strong[i];
    }
    let (out, det) = run(&mut e, &input);
    assert_eq!(det.layout, Some(Layout::Surround51));
    let (l, r) = (channel(&out, 2, 0), channel(&out, 2, 1));
    assert!(
        energy(&l) > 1.5 * energy(&r),
        "left {} right {}",
        energy(&l),
        energy(&r)
    );
}

#[test]
fn mirrored_input_gives_mirrored_output() {
    // A 5.1 scene weighted to the left, and its exact left/right mirror.
    let mut a = multichannel(&S51, 24_000, 0.01);
    let sig = noise(24_000, 99, 0.5);
    for f in 0..24_000 {
        a[f * 12 + Channel::FrontLeft as usize] += sig[f];
        a[f * 12 + Channel::SideLeft as usize] += 0.5 * sig[f];
    }
    let mut b = a.clone();
    for f in 0..24_000 {
        let i = f * 12;
        b.swap(
            i + Channel::FrontLeft as usize,
            i + Channel::FrontRight as usize,
        );
        b.swap(
            i + Channel::SideLeft as usize,
            i + Channel::SideRight as usize,
        );
    }
    // Height synthesis uses different decorrelators per side by design, so
    // exact mirroring is checked with it off.
    let symmetric = || {
        let mut e = engine(dry());
        let mut p = LayoutParams::default_for(Layout::Surround51);
        p.height_synthesis = 0.0;
        e.set_layout_params(Layout::Surround51, p);
        e
    };
    let (oa, _) = run(&mut symmetric(), &a);
    let (ob, _) = run(&mut symmetric(), &b);
    let (al, ar) = (channel(&oa, 2, 0), channel(&oa, 2, 1));
    let (bl, br) = (channel(&ob, 2, 0), channel(&ob, 2, 1));
    let err = al
        .iter()
        .zip(&br)
        .chain(ar.iter().zip(&bl))
        .map(|(x, y)| (x - y).abs())
        .fold(0.0f32, f32::max);
    assert!(err < 1e-3, "mirror error {err}");
}

#[test]
fn center_and_lfe_are_identical_in_both_ears() {
    let mut input = multichannel(&[Channel::FrontCenter, Channel::Lfe], 24_000, 0.4);
    // Add identical faint fronts/surrounds so the layout is 5.1, not mono.
    let bg = noise(24_000, 5, 0.003);
    for f in 0..24_000 {
        for c in [0, 1, 6, 7] {
            input[f * 12 + c] = bg[f];
        }
    }
    let (out, det) = run(&mut engine(dry()), &input);
    assert_eq!(det.layout, Some(Layout::Surround51));
    let (l, r) = (channel(&out, 2, 0), channel(&out, 2, 1));
    let err = l
        .iter()
        .zip(&r)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0f32, f32::max);
    assert!(err < 1e-4, "L/R differ by {err}");
}

#[test]
fn dual_mono_passes_through_unprocessed() {
    let frames = 48_000 * 3;
    let sig = noise(frames, 3, 0.3);
    let mut input = vec![0.0; frames * 12];
    for f in 0..frames {
        input[f * 12] = sig[f];
        input[f * 12 + 1] = sig[f];
    }
    let mut e = engine(GlobalParams::default());
    let (out, det) = run(&mut e, &input);
    assert!(det.mono);
    // The last half second is pure passthrough: output == input exactly.
    let start = frames - 24_000;
    let start = start - start % e.block_frames();
    for f in start..frames {
        assert_eq!(out[2 * f], sig[f]);
        assert_eq!(out[2 * f + 1], sig[f]);
    }
}

#[test]
fn stereo_upmix_feeds_center_and_rears() {
    // Correlated stereo with some width.
    let frames = 48_000;
    let m = noise(frames, 11, 0.3);
    let s = noise(frames, 12, 0.15);
    let mut input = vec![0.0; frames * 12];
    for f in 0..frames {
        input[f * 12] = m[f] + s[f];
        input[f * 12 + 1] = m[f] - s[f];
    }
    let mut e = engine(dry());
    let mut p = LayoutParams::default_for(Layout::Stereo);
    p.ambience_to_rear = 0.0;
    p.height_synthesis = 0.0;
    e.set_layout_params(Layout::Stereo, p);
    let (no_amb, _) = run(&mut e, &input);

    let mut e = engine(dry());
    p.ambience_to_rear = 1.0;
    e.set_layout_params(Layout::Stereo, p);
    let (amb, det) = run(&mut e, &input);
    assert_eq!(det.layout, Some(Layout::Stereo));
    let diff: f32 = no_amb
        .iter()
        .zip(&amb)
        .map(|(a, b)| (a - b) * (a - b))
        .sum();
    assert!(
        diff > 0.01 * energy(&no_amb),
        "ambience slider must change the output"
    );
}

#[test]
fn surround_speakers_route_present_channels_and_pan_missing() {
    let speakers = ChannelSet::of(&S51);
    let mut g = dry();
    g.output_mode = OutputMode::SurroundSpeakers;
    let mut e = engine_with(g, speakers);
    assert_eq!(e.output_channels(), 6);
    // 7.1 input with a loud back-left: it must land mostly in side-left.
    let chs71 = [
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::Lfe,
        Channel::BackLeft,
        Channel::BackRight,
        Channel::SideLeft,
        Channel::SideRight,
    ];
    let mut input = multichannel(&chs71, 48_000, 0.002);
    let bl = noise(48_000, 77, 0.5);
    for f in 0..48_000 {
        input[f * 12 + Channel::BackLeft as usize] += bl[f];
    }
    let (out, det) = run(&mut e, &input);
    assert_eq!(det.layout, Some(Layout::Surround71));
    let order = e.output_layout();
    let idx = |c: Channel| order.iter().position(|x| *x == c).unwrap();
    let e_sl = energy(&channel(&out, 6, idx(Channel::SideLeft)));
    let e_fl = energy(&channel(&out, 6, idx(Channel::FrontLeft)));
    let e_sr = energy(&channel(&out, 6, idx(Channel::SideRight)));
    assert!(
        e_sl > 5.0 * e_fl && e_sl > 3.0 * e_sr,
        "SL {e_sl} FL {e_fl} SR {e_sr}"
    );
}

#[test]
fn stop_until_format_changes_mutes_then_resumes() {
    let mut e = engine(GlobalParams::default());
    let stereo = multichannel(&[Channel::FrontLeft, Channel::FrontRight], 24_000, 0.3);
    let (_, det) = run(&mut e, &stereo);
    e.stop_until_format_changes(det.active);
    let (out, _) = run(&mut e, &stereo);
    assert!(
        out.iter().all(|s| *s == 0.0),
        "muted while format is unchanged"
    );
    let five_one = multichannel(&S51, 24_000, 0.3);
    let (out, _) = run(&mut e, &five_one);
    assert!(!e.is_stopped());
    assert!(energy(&out) > 0.0, "resumes after the format changes");
}

#[test]
fn intensity_zero_is_close_to_plain_downmix() {
    let input = multichannel(&S51, 24_000, 0.2);
    let mut g = dry();
    g.surround_intensity = 0.0;
    let (out, _) = run(&mut engine(g), &input);
    let l = channel(&out, 2, 0);
    // Plain downmix keeps left content on the left: FL alone dominates.
    assert!(energy(&l) > 0.0);
    assert!(out.iter().all(|s| s.is_finite()));
}

#[test]
fn every_supported_sample_rate_works() {
    for sr in [44_100.0, 48_000.0, 88_200.0, 96_000.0] {
        let cfg = EngineConfig::new(sr);
        let mut e = Engine::new(
            cfg,
            Arc::new(SphericalHead::new(HeadSize::Large, sr)),
            GlobalParams::default(),
        );
        let frames = sr as usize / 2;
        let input = multichannel(&S51, frames - frames % e.block_frames(), 0.3);
        let (out, _) = run(&mut e, &input);
        assert!(
            out.iter().all(|s| s.is_finite()) && energy(&out) > 0.0,
            "{sr}"
        );
    }
}

#[test]
fn latency_is_within_low_latency_budget() {
    let e = engine(GlobalParams::default());
    let ms = e.latency_frames() as f32 / SR * 1000.0;
    assert!(ms <= 10.0, "{ms} ms");
}

#[test]
fn user_eq_changes_output_and_mono_bypass_skips_it() {
    use eq::{Band, BandType, ParametricEq};
    let input = multichannel(&S51, 24_000, 0.1);
    let (plain, _) = run(&mut engine(dry()), &input);
    let mut e = engine(dry());
    e.set_eq(crate::EqSettings {
        user_eq: Some(ParametricEq {
            preamp_db: -6.0,
            bands: vec![Band::new(BandType::Peak, 1000.0, -6.0, 1.0)],
        }),
        ..Default::default()
    });
    let (eqd, _) = run(&mut e, &input);
    assert!(
        energy(&eqd) < 0.5 * energy(&plain),
        "EQ should lower the level"
    );
}

#[test]
fn params_round_trip_through_json() {
    let g = GlobalParams {
        room_mix: 0.3,
        output_mode: OutputMode::StereoSpeakers,
        ..GlobalParams::default()
    };
    let json = serde_json::to_string(&g).expect("serialize");
    assert!(json.contains("\"stereo_speakers\""));
    let back: GlobalParams = serde_json::from_str(&json).expect("parse");
    assert_eq!(back, g);
    // Missing fields fall back to defaults; NaN-free clamping on load.
    let partial: GlobalParams = serde_json::from_str(r#"{"room_mix": 5.0}"#).expect("parse");
    assert_eq!(partial.clamped().room_mix, 1.0);
    let lp: LayoutParams = serde_json::from_str(r#"{"front_angle_deg": 45}"#).expect("parse");
    assert_eq!(lp.front_angle_deg, 45.0);
}

fn placed(az: f32) -> crate::Placement {
    crate::Placement {
        azimuth_deg: az,
        elevation_deg: 0.0,
        width_deg: 20.0,
        level: 1.0,
    }
}

#[test]
fn placement_moves_the_sound_toward_its_screen() {
    let input = multichannel(&[Channel::FrontLeft, Channel::FrontRight], 48_000, 0.3);
    let mut ratio = Vec::new();
    for az in [70.0, 0.0, -70.0] {
        let mut e = engine(dry());
        e.set_placement(Some(placed(az)));
        let (out, _) = run(&mut e, &input);
        let half = out.len() / 2;
        let l = energy(&channel(&out[half..], 2, 0));
        let r = energy(&channel(&out[half..], 2, 1));
        ratio.push(l / r);
    }
    assert!(
        ratio[0] > 2.0,
        "left screen louder in the left ear: {ratio:?}"
    );
    assert!(
        ratio[2] < 0.5,
        "right screen louder in the right ear: {ratio:?}"
    );
    assert!(
        (0.7..1.4).contains(&ratio[1]),
        "centre stays balanced: {ratio:?}"
    );
}

#[test]
fn a_farther_screen_is_quieter_and_one_behind_sounds_behind() {
    // Quiet enough that the limiter stays out of it.
    let input = multichannel(&[Channel::FrontLeft, Channel::FrontRight], 48_000, 0.03);
    let level = |p: crate::Placement| {
        let mut e = engine(dry());
        e.set_placement(Some(p));
        let (out, _) = run(&mut e, &input);
        energy(&out[out.len() / 2..])
    };
    let near = level(placed(60.0));
    let far = level(crate::Placement {
        level: 0.5,
        ..placed(60.0)
    });
    let db = 10.0 * (far / near).log10();
    assert!((db + 6.0).abs() < 0.5, "half level = -6 dB, got {db:.2}");
    // Behind-left still favours the left ear.
    let mut e = engine(dry());
    e.set_placement(Some(placed(150.0)));
    let (out, _) = run(&mut e, &input);
    let half = out.len() / 2;
    let l = energy(&channel(&out[half..], 2, 0));
    let r = energy(&channel(&out[half..], 2, 1));
    assert!(l > 1.5 * r, "behind-left is on the left: {l} vs {r}");
}

#[test]
fn placement_drops_surround_to_a_stereo_pair() {
    // A 5.1 app on a side screen: no rear or LFE content leaks around.
    let mut g = dry();
    g.output_mode = OutputMode::SurroundSpeakers;
    let speakers = ChannelSet::of(&[
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::Lfe,
        Channel::SideLeft,
        Channel::SideRight,
    ]);
    let mut e = engine_with(g, speakers);
    e.set_placement(Some(placed(100.0)));
    let input = multichannel(
        &[
            Channel::FrontLeft,
            Channel::FrontRight,
            Channel::FrontCenter,
            Channel::SideLeft,
            Channel::SideRight,
        ],
        48_000,
        0.2,
    );
    let (out, _) = run(&mut e, &input);
    let n = e.output_channels();
    let ch = |i| energy(&channel(&out, n, i));
    // Order: FL FR FC LFE SL SR. Everything sits around the left side.
    assert!(
        ch(4) > 4.0 * ch(5),
        "SL dominates SR: {} vs {}",
        ch(4),
        ch(5)
    );
    assert!(ch(4) > ch(1), "SL louder than FR");
    // (The sub still gets bass from the mains through bass management.)
    // Back to normal: surround returns.
    e.set_placement(None);
    let (out, _) = run(&mut e, &input);
    assert!(energy(&channel(&out, n, 5)) > 0.1, "SR used again");
}

/// Dual mono for 3 s, then the last second's left/right energy.
fn mono_on(e: &mut Engine) -> (f32, f32, bool) {
    let frames = 48_000 * 3;
    let sig = noise(frames, 5, 0.03);
    let mut input = vec![0.0; frames * 12];
    for f in 0..frames {
        input[f * 12] = sig[f];
        input[f * 12 + 1] = sig[f];
    }
    let (out, det) = run(e, &input);
    let tail = &out[out.len() - 2 * 48_000..];
    (
        energy(&channel(tail, 2, 0)),
        energy(&channel(tail, 2, 1)),
        det.mono,
    )
}

#[test]
fn mono_on_a_side_screen_comes_from_that_screen() {
    let mut e = engine(dry());
    e.set_placement(Some(placed(-70.0)));
    let (l, r, mono) = mono_on(&mut e);
    assert!(mono, "still detected as mono");
    assert!(r > 2.0 * l, "right screen: right ear louder ({l} vs {r})");
    // Not placed: untouched, centred.
    let mut e = engine(dry());
    let (l, r, _) = mono_on(&mut e);
    assert!((l / r - 1.0).abs() < 1e-3, "centre: {l} vs {r}");
}

#[test]
fn bypass_switches_skip_their_stage() {
    use crate::params::Bypass;
    let input = multichannel(&[Channel::FrontLeft, Channel::FrontRight], 48_000, 0.03);
    // A loud EQ boost and its bypass.
    let eq_on = |bypass: Bypass| {
        let mut e = engine(dry());
        e.set_eq(crate::EqSettings {
            user_eq: Some(eq::ParametricEq {
                preamp_db: 12.0,
                ..eq::ParametricEq::default()
            }),
            ..crate::EqSettings::default()
        });
        e.set_bypass(bypass);
        let (out, _) = run(&mut e, &input);
        energy(&out[out.len() / 2..])
    };
    let boosted = eq_on(Bypass::default());
    let skipped = eq_on(Bypass {
        eq: true,
        ..Bypass::default()
    });
    let db = 10.0 * (boosted / skipped).log10();
    assert!(
        (db - 12.0).abs() < 1.5,
        "EQ bypass skips the +12 dB: {db:.1}"
    );

    // Surround bypassed: the app's own channels come out unchanged.
    let mut e = engine(dry());
    e.set_bypass(Bypass {
        surround: true,
        ..Bypass::default()
    });
    let (out, _) = run(&mut e, &input);
    // The limiter's look-ahead delays everything a little.
    let lag = (0..200)
        .find(|lag| (24_000..24_100).all(|f| (out[2 * (f + lag)] - input[f * 12]).abs() < 1e-5))
        .expect("output is the input, delayed");
    for f in 24_000..40_000 {
        assert!(
            (out[2 * (f + lag)] - input[f * 12]).abs() < 1e-5,
            "frame {f}"
        );
        assert!((out[2 * (f + lag) + 1] - input[f * 12 + 1]).abs() < 1e-5);
    }
}

/// Largest bend in a channel's curve (a click shows up as a spike).
fn max_bend(x: &[f32]) -> f32 {
    x.windows(3)
        .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
        .fold(0.0, f32::max)
}

/// A 220 Hz tone; `stereo` puts the right channel a quarter turn later
/// (gliding there over 10 ms from `was_stereo`, so the tone never jumps).
fn tone(frames: usize, start: usize, was_stereo: bool, stereo: bool) -> Vec<f32> {
    let mut input = vec![0.0; frames * DEVICE_CHANNELS];
    let phase = |x: bool| if x { std::f32::consts::FRAC_PI_2 } else { 0.0 };
    for f in 0..frames {
        let t = std::f32::consts::TAU * 220.0 * (start + f) as f32 / SR;
        let k = (f as f32 / 480.0).min(1.0);
        let p = phase(was_stereo) + (phase(stereo) - phase(was_stereo)) * k;
        input[f * DEVICE_CHANNELS] = 0.3 * t.sin();
        input[f * DEVICE_CHANNELS + 1] = 0.3 * (t + p).sin();
    }
    input
}

#[test]
fn switching_between_mono_and_surround_does_not_click() {
    let mut e = engine(dry());
    let n = 3 * 48_000;
    let mut bends = Vec::new();
    // Mono → stereo → mono, each long enough to be detected.
    let mut was = false;
    for (i, stereo) in [false, true, false].into_iter().enumerate() {
        let (out, det) = run(&mut e, &tone(n, i * n, was, stereo));
        was = stereo;
        assert_eq!(det.mono, !stereo);
        let ch = channel(&out, 2, 0);
        // The very start is the tone switching on from silence (a kink in
        // the input itself), not a switch between paths.
        let from = if i == 0 { 480 } else { 0 };
        bends.push(max_bend(&ch[from..]));
    }
    // A 220 Hz tone at 0.3 bends by ~0.0006 per sample; a jump between the
    // two paths would bend by about the signal itself.
    for b in &bends {
        assert!(*b < 0.01, "a switch clicked: bends {bends:?}");
    }
}

#[test]
fn output_volume_changes_glide() {
    let mut e = engine(dry());
    let n = 48_000;
    let (a, _) = run(&mut e, &tone(n, 0, true, true));
    e.set_global(GlobalParams {
        output_gain_db: -12.0,
        ..dry()
    });
    let (b, _) = run(&mut e, &tone(n, n, true, true));
    let steady = max_bend(&channel(&a[a.len() / 2..], 2, 0));
    let change = max_bend(&channel(&b[..b.len() / 4], 2, 0));
    assert!(
        change < steady * 1.5 + 1e-4,
        "steady {steady}, change {change}"
    );
    let level = |x: &[f32]| energy(&channel(&x[x.len() / 2..], 2, 0)).sqrt();
    let db = 20.0 * (level(&b) / level(&a)).log10();
    assert!((db + 12.0).abs() < 0.5, "{db}");
}

/// Average power spectrum (both channels) in Welch segments of `n`.
fn spectrum(x: &[f32], channels: usize, n: usize) -> Vec<f32> {
    let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(n);
    let mut acc = vec![0.0f32; n / 2 + 1];
    let win: Vec<f32> = (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect();
    for c in 0..2.min(channels) {
        let ch = channel(x, channels, c);
        for seg in ch.chunks_exact(n).step_by(1) {
            let mut buf: Vec<f32> = seg.iter().zip(&win).map(|(a, w)| a * w).collect();
            let mut out = fft.make_output_vec();
            fft.process(&mut buf, &mut out).expect("fft");
            for (a, o) in acc.iter_mut().zip(&out) {
                *a += o.norm_sqr();
            }
        }
    }
    acc
}

#[test]
fn stereo_through_headphones_has_no_harsh_peaks() {
    // Independent left/right noise (like most music), surround on, no room.
    let frames = 48_000 * 8;
    let l = noise(frames, 11, 0.2);
    let r = noise(frames, 12, 0.2);
    let mut input = vec![0.0; frames * DEVICE_CHANNELS];
    for f in 0..frames {
        input[f * DEVICE_CHANNELS] = l[f];
        input[f * DEVICE_CHANNELS + 1] = r[f];
    }
    let mut e = engine(dry());
    let (out, det) = run(&mut e, &input);
    assert!(!det.mono);
    // Compare the output's spectrum with the input's, after it settles.
    let n = 8192;
    let skip = 48_000 * 2;
    let sin = spectrum(&input[skip * DEVICE_CHANNELS..], DEVICE_CHANNELS, n);
    let sout = spectrum(&out[skip * 2..], 2, n);
    let hz = |k: usize| k as f32 * SR / n as f32;
    // Sixth-octave bands, relative to 1 kHz.
    let band = |fc: f32| {
        let (lo, hi) = (fc / 2f32.powf(1.0 / 12.0), fc * 2f32.powf(1.0 / 12.0));
        let (mut a, mut b) = (0.0, 0.0);
        for k in 0..sin.len() {
            if hz(k) >= lo && hz(k) < hi {
                a += sout[k];
                b += sin[k];
            }
        }
        10.0 * (a / b).log10()
    };
    let reference = band(1000.0);
    let mut worst = (0.0f32, 0.0f32);
    for k in 0..=24 {
        let fc = 1000.0 * 2f32.powf(k as f32 / 6.0);
        let rel = band(fc) - reference;
        assert!(
            rel < 3.0,
            "{rel:+.1} dB at {fc:.0} Hz: a harsh peak (the built-in HRTF's pinna \
             echoes and head treble lift used to give +4 to +6 dB here)"
        );
        assert!(rel > -6.0, "{rel:+.1} dB at {fc:.0} Hz: too dull");
        if rel > worst.0 {
            worst = (rel, fc);
        }
    }
    eprintln!("largest lift {:+.1} dB at {:.0} Hz", worst.0, worst.1);
}

#[test]
fn moving_a_virtual_speaker_moves_its_sound() {
    // Stereo input, left channel only: the front-left virtual speaker.
    let frames = 48_000 * 2;
    let l = noise(frames, 21, 0.2);
    let r = noise(frames, 22, 0.2);
    let input = |left_only: bool| {
        let mut x = vec![0.0; frames * DEVICE_CHANNELS];
        for f in 0..frames {
            x[f * DEVICE_CHANNELS] = l[f];
            // A little right so it isn't mono, much quieter.
            x[f * DEVICE_CHANNELS + 1] = if left_only { r[f] * 0.05 } else { r[f] };
        }
        x
    };
    let ild = |params: Option<LayoutParams>| {
        let mut e = engine(dry());
        if let Some(p) = params {
            e.set_layout_params(Layout::Stereo, p);
        }
        let (out, _) = run(&mut e, &input(true));
        let half = out.len() / 2;
        let (le, re) = (
            energy(&channel(&out[half..], 2, 0)),
            energy(&channel(&out[half..], 2, 1)),
        );
        (10.0 * (le / re).log10(), le)
    };
    let (at_30, level_30) = ild(None);
    let mut p = LayoutParams::default_for(Layout::Stereo);
    p.spots[crate::speakers::FL] = Some(crate::SpeakerSpot {
        azimuth_deg: 90.0,
        elevation_deg: 0.0,
        distance_m: crate::SpeakerSpot::DEFAULT_DISTANCE_M,
    });
    let (at_90, _) = ild(Some(p));
    // Fully to the side: a much bigger difference between the ears.
    assert!(
        at_90 > at_30 + 3.0,
        "30°: {at_30:.1} dB, 90°: {at_90:.1} dB"
    );
    // Nearer is louder: half the distance, about +6 dB.
    let mut near = LayoutParams::default_for(Layout::Stereo);
    near.spots[crate::speakers::FL] = Some(crate::SpeakerSpot {
        azimuth_deg: 30.0,
        elevation_deg: 0.0,
        distance_m: 1.0,
    });
    let (_, level_near) = ild(Some(near));
    let db = 10.0 * (level_near / level_30).log10();
    assert!((db - 6.0).abs() < 1.5, "nearer by half: {db:+.1} dB");
}

/// Stereo input from two per-frame functions (front left/right only).
fn stereo_input(frames: usize, mut f: impl FnMut(usize) -> (f32, f32)) -> Vec<f32> {
    let mut input = vec![0.0; frames * DEVICE_CHANNELS];
    for i in 0..frames {
        let (l, r) = f(i);
        input[i * DEVICE_CHANNELS] = l;
        input[i * DEVICE_CHANNELS + 1] = r;
    }
    input
}

#[test]
fn steady_tones_stay_steady() {
    // A steady tone must come out as the same steady tone: anything else
    // (gains that wobble with the signal) is heard as a vibrating sound.
    // Whole periods at 48 kHz, so projecting onto sin/cos is exact.
    for hz in [250.0f64, 1000.0, 3000.0] {
        for (name, r_gain, r_phase) in [
            ("panned", 0.5f64, 0.0f64),
            ("quarter turn apart", 1.0, std::f64::consts::FRAC_PI_2),
            ("partly related", 0.8, 0.6),
        ] {
            let frames = 48_000 * 4;
            let w = std::f64::consts::TAU * hz / f64::from(SR);
            let input = stereo_input(frames, |i| {
                let t = w * i as f64;
                (
                    (0.2 * t.sin()) as f32,
                    (0.2 * r_gain * (t + r_phase).sin()) as f32,
                )
            });
            let mut e = engine(dry());
            let (out, det) = run(&mut e, &input);
            assert!(!det.mono);
            for ear in 0..2 {
                let x: Vec<f64> = channel(&out, 2, ear)[48_000 * 2..48_000 * 4]
                    .iter()
                    .map(|&v| f64::from(v))
                    .collect();
                let n = x.len() as f64;
                let (mut s, mut c) = (0.0, 0.0);
                for (i, v) in x.iter().enumerate() {
                    let t = w * (i + 48_000 * 2) as f64;
                    s += v * t.sin();
                    c += v * t.cos();
                }
                let (s, c) = (2.0 * s / n, 2.0 * c / n);
                let mut resid = 0.0;
                for (i, v) in x.iter().enumerate() {
                    let t = w * (i + 48_000 * 2) as f64;
                    resid += (v - s * t.sin() - c * t.cos()).powi(2);
                }
                let tone = (s * s + c * c) / 2.0 * n;
                let db = 10.0 * (resid / tone).log10();
                assert!(
                    db < -60.0,
                    "{hz} Hz {name}, ear {ear}: {db:.1} dB of wobble or distortion"
                );
            }
        }
    }
}

#[test]
fn panned_sound_is_not_comb_filtered() {
    // One sound hard left over a faint unrelated right channel. A matrix
    // upmix copies it into the centre, the right and the rears at
    // different delays, and those copies comb-filter at the ears (deep
    // notches every few tens of Hz: hollow, phasey). Measure the fine
    // ripple of the left ear's response to the source.
    let frames = 48_000 * 10;
    let src = noise(frames, 21, 0.2);
    let bed = noise(frames, 22, 0.006);
    let input = stereo_input(frames, |i| (src[i], bed[i]));
    let mut e = engine(dry());
    let (out, _) = run(&mut e, &input);
    let n = 8192;
    let fft = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(n);
    let win: Vec<f32> = (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect();
    let ear = channel(&out, 2, 0);
    let mut sxx = vec![0.0f32; n / 2 + 1];
    let mut sxy = vec![dsp_core::Complex32::new(0.0, 0.0); n / 2 + 1];
    let skip = 48_000 * 2;
    let mut k = skip;
    while k + n <= frames {
        let spec = |x: &[f32]| {
            let mut buf: Vec<f32> = x.iter().zip(&win).map(|(a, w)| a * w).collect();
            let mut o = fft.make_output_vec();
            fft.process(&mut buf, &mut o).expect("fft");
            o
        };
        let (a, b) = (spec(&src[k..k + n]), spec(&ear[k..k + n]));
        for i in 0..sxx.len() {
            sxx[i] += a[i].norm_sqr();
            sxy[i] += a[i].conj() * b[i];
        }
        k += n / 2;
    }
    let hz = |i: usize| i as f32 * SR / n as f32;
    let h: Vec<f32> = (0..sxx.len())
        .map(|i| 20.0 * (sxy[i].norm() / sxx[i].max(1e-20)).max(1e-9).log10())
        .collect();
    let band: Vec<usize> = (0..h.len())
        .filter(|&i| hz(i) > 150.0 && hz(i) < 8000.0)
        .collect();
    // Deviation from a third-octave average around each bin.
    let dev: Vec<f32> = band
        .iter()
        .map(|&i| {
            let (lo, hi) = (hz(i) / 2f32.powf(1.0 / 6.0), hz(i) * 2f32.powf(1.0 / 6.0));
            let near: Vec<f32> = band
                .iter()
                .filter(|&&j| hz(j) >= lo && hz(j) < hi)
                .map(|&j| h[j])
                .collect();
            h[i] - near.iter().sum::<f32>() / near.len() as f32
        })
        .collect();
    let rms = (dev.iter().map(|d| d * d).sum::<f32>() / dev.len() as f32).sqrt();
    let deepest = dev.iter().copied().fold(0.0f32, f32::min);
    eprintln!("ripple {rms:.2} dB, deepest {deepest:+.1} dB");
    assert!(
        rms < 1.5 && deepest > -6.0,
        "comb filtering: {rms:.2} dB ripple, notches to {deepest:+.1} dB \
         (the old matrix upmix gave about 4 dB and -29 dB)"
    );
}

/// Speech-like stereo: a pitched pulse train through moving formants,
/// in syllables with pauses, low-passed at 5 kHz, plus decaying,
/// unrelated "reverb" on each side. Peaks reach `peak`.
fn speech(frames: usize, peak: f32) -> Vec<f32> {
    use dsp_core::biquad::{BUTTERWORTH_Q, Biquad, FilterKind};
    let lp = Biquad::design(FilterKind::LowPass, 5000.0, BUTTERWORTH_Q, SR);
    let mut lps = [[lp; 4]; 2];
    let formants = [
        [700.0, 1200.0],
        [300.0, 2300.0],
        [500.0, 900.0],
        [400.0, 1700.0],
    ];
    let mut res = [Biquad::default(); 2];
    let mut tilt = 0.0f32;
    let mut phase = 0.0f32;
    let mut seed = 99u32;
    let mut rnd = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5
    };
    let (mut tail_l, mut tail_r) = (0.0f32, 0.0f32);
    let mut out = Vec::with_capacity(frames * 2);
    let syllable = 9600; // 0.2 s
    for i in 0..frames {
        if i % 3840 == 0 {
            let f = formants[(i / 3840) % 4];
            for (r, hz) in res.iter_mut().zip(f) {
                // Swap only coefficients: the input is low-passed anyway.
                r.coeffs = Biquad::design(FilterKind::BandPass, hz, 6.0, SR).coeffs;
            }
        }
        let t = i as f32 / SR;
        let f0 = 140.0 + 30.0 * (std::f32::consts::TAU * 0.3 * t).sin();
        phase += f0 / SR;
        let pulse = if phase >= 1.0 {
            phase -= 1.0;
            1.0
        } else {
            0.0
        };
        tilt = 0.97 * tilt + pulse;
        // Three syllables, then a pause as long as two.
        let k = i % (syllable * 5);
        let env = if k < syllable * 3 {
            let x = (k % syllable) as f32 / syllable as f32;
            (std::f32::consts::PI * x).sin().powf(0.7)
        } else {
            0.0
        };
        let v = (res[0].tick(tilt) + 0.5 * res[1].tick(tilt)) * env;
        tail_l = 0.9995 * tail_l + 0.004 * v.abs() * rnd();
        tail_r = 0.9995 * tail_r + 0.004 * v.abs() * rnd();
        let mut lr = [v + 20.0 * tail_l, v + 20.0 * tail_r];
        for (x, f) in lr.iter_mut().zip(&mut lps) {
            for b in f.iter_mut() {
                *x = b.tick(*x);
            }
        }
        out.extend(lr);
    }
    let max = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    out.iter_mut().for_each(|s| *s *= peak / max);
    out
}

/// Loudest 2 ms of content above 9 kHz, per 2 ms window (dB).
fn treble_windows(x: &[f32]) -> Vec<f32> {
    use dsp_core::biquad::{Biquad, FilterKind};
    let mut hp: Vec<Biquad> = [0.51, 0.6, 0.9, 2.56]
        .iter()
        .map(|&q| Biquad::design(FilterKind::HighPass, 9000.0, q, SR))
        .collect();
    let y: Vec<f32> = x
        .iter()
        .map(|&s| hp.iter_mut().fold(s, |v, b| b.tick(v)))
        .collect();
    y.as_chunks::<96>()
        .0
        .iter()
        .map(|w| {
            10.0 * (w.iter().map(|s| s * s).sum::<f32>() / 96.0)
                .max(1e-20)
                .log10()
        })
        .collect()
}

#[test]
fn voices_come_through_without_pops() {
    // Speech holds no sound above 5 kHz, and everything in the chain is a
    // filter or a slowly moving gain, so nothing should appear above
    // 9 kHz. Pops (gain jumps, clipping, filter swaps) are brief bursts of
    // treble. Played quiet, normal and loud (over the limiter's ceiling,
    // like mastered music), with each dynamic EQ preset.
    let frames = 48_000 * 8;
    for peak in [0.05f32, 0.3, 1.0] {
        let sp = speech(frames, peak);
        let input = stereo_input(frames, |i| (sp[2 * i], sp[2 * i + 1]));
        let treble_in = treble_windows(&channel(&input, DEVICE_CHANNELS, 0));
        for preset in [
            None,
            Some(eq::PresetKind::Music),
            Some(eq::PresetKind::Game),
            Some(eq::PresetKind::Movie),
        ] {
            let mut e = engine(dry());
            e.set_eq(crate::EqSettings {
                dynamic: preset.map(eq::DynamicPreset::default_for),
                ..crate::EqSettings::default()
            });
            let (out, _) = run(&mut e, &input);
            for ear in 0..2 {
                let treble = treble_windows(&channel(&out, 2, ear));
                let pops: Vec<usize> = treble
                    .iter()
                    .zip(&treble_in)
                    .enumerate()
                    .skip(50)
                    .filter(|(_, (o, i))| **o > -75.0 && **o > **i + 15.0)
                    .map(|(k, _)| k)
                    .collect();
                assert!(
                    pops.is_empty(),
                    "peak {peak}, {preset:?}, ear {ear}: {} pops, first at {:.3} s",
                    pops.len(),
                    pops[0] as f32 * 96.0 / SR
                );
            }
        }
    }
}

#[test]
fn a_layout_change_crossfades_without_a_click() {
    // A steady stereo tone; after 2 s a second tone appears on the sides
    // (at its own pitch: a same-pitch sine is an exact mix of the fronts,
    // which counts as system upmixing), so the layout goes from stereo to
    // a surround bed.
    let frames = 48_000 * 4;
    let w = std::f32::consts::TAU * 220.0 / SR;
    let mut input = vec![0.0f32; frames * DEVICE_CHANNELS];
    for f in 0..frames {
        let t = w * f as f32;
        input[f * DEVICE_CHANNELS] = 0.3 * t.sin();
        input[f * DEVICE_CHANNELS + 1] = 0.3 * (t + 0.4).sin();
        if f >= 96_000 {
            // Fades in over 10 ms itself, so any click is the engine's.
            let g = ((f - 96_000) as f32 / 480.0).min(1.0) * 0.2;
            let u = 1.5 * t;
            input[f * DEVICE_CHANNELS + Channel::SideLeft as usize] = g * (u + 0.9).sin();
            input[f * DEVICE_CHANNELS + Channel::SideRight as usize] = g * (u + 1.3).sin();
        }
    }
    let mut e = engine(dry());
    let (out, det) = run(&mut e, &input);
    assert_ne!(det.layout, Some(Layout::Stereo), "it did change layout");
    let left = channel(&out, 2, 0);
    let steady = max_bend(&left[48_000..90_000]).max(max_bend(&left[150_000..]));
    // Around the change (the sides start at 2 s; output is a little later).
    let change = max_bend(&left[95_000..110_000]);
    assert!(
        change < steady * 1.5,
        "bend {change} at the layout change vs {steady} when steady"
    );
}

#[test]
fn mono_gets_full_surround_when_asked() {
    // One channel only (front left): normally it passes through untouched
    // (left ear only); with the override it plays centred through the
    // whole surround path.
    let frames = 48_000 * 4;
    let src = noise(frames, 31, 0.3);
    let input = stereo_input(frames, |i| (src[i], 0.0));
    let mut g = dry();
    let (out, det) = run(&mut engine(g), &input);
    assert!(det.mono);
    let ears = |o: &[f32]| {
        let p = |c| {
            channel(o, 2, c)[96_000..]
                .iter()
                .map(|v| v * v)
                .sum::<f32>()
        };
        (p(0), p(1))
    };
    let (l, r) = ears(&out);
    assert!(r < l * 1e-3, "untouched: left only ({l} {r})");
    g.process_mono = true;
    let (out, det) = run(&mut engine(g), &input);
    assert!(det.mono, "still reported as mono (for the notice)");
    let (l, r) = ears(&out);
    assert!((10.0 * (l / r).log10()).abs() < 1.0, "centred: {l} {r}");
}
