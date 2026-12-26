// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

const SR: f32 = 48_000.0;
const BLOCK: usize = 480; // 10 ms

/// Generate `secs` of 12-channel audio. Each active channel gets its own
/// frequency (so channels are not identical) unless `same` maps it to another
/// channel's signal.
fn signal(active: &[Channel], secs: f32, same: &[(Channel, Channel)]) -> Vec<f32> {
    let frames = (secs * SR) as usize;
    let mut out = vec![0.0f32; frames * DEVICE_CHANNELS];
    let (frames_arr, _) = out.as_chunks_mut::<DEVICE_CHANNELS>();
    for (n, frame) in frames_arr.iter_mut().enumerate() {
        let t = n as f32 / SR;
        for &ch in active {
            let src = same
                .iter()
                .find(|(dst, _)| *dst == ch)
                .map_or(ch, |(_, s)| *s);
            let f = 110.0 * (1.0 + src as u8 as f32 * 0.37);
            frame[ch as usize] = 0.25 * (std::f32::consts::TAU * f * t).sin();
        }
    }
    out
}

fn run(det: &mut LayoutDetector, audio: &[f32]) -> Detection {
    let mut last = None;
    for block in audio.chunks(BLOCK * DEVICE_CHANNELS) {
        last = Some(det.process_block(block));
    }
    last.expect("non-empty audio")
}

fn detector() -> LayoutDetector {
    LayoutDetector::new(DetectorConfig::default(), SR)
}

#[test]
fn stereo_is_detected() {
    let mut d = detector();
    let r = run(&mut d, &signal(&[FrontLeft, FrontRight], 1.0, &[]));
    assert_eq!(r.layout, Some(Layout::Stereo));
    assert!(!r.mono && !r.nonstandard);
}

#[test]
fn dual_mono_triggers_after_two_seconds() {
    let mut d = detector();
    let dual = signal(&[FrontLeft, FrontRight], 1.5, &[(FrontRight, FrontLeft)]);
    assert!(!run(&mut d, &dual).mono, "must not trigger before 2 s");
    let more = signal(&[FrontLeft, FrontRight], 1.0, &[(FrontRight, FrontLeft)]);
    assert!(run(&mut d, &more).mono, "must trigger after 2 s");
}

#[test]
fn mono_clears_after_one_second_of_stereo() {
    let mut d = detector();
    run(
        &mut d,
        &signal(&[FrontLeft, FrontRight], 2.5, &[(FrontRight, FrontLeft)]),
    );
    let r = run(&mut d, &signal(&[FrontLeft, FrontRight], 0.5, &[]));
    assert!(r.mono, "still mono after 0.5 s of stereo");
    let r = run(&mut d, &signal(&[FrontLeft, FrontRight], 0.6, &[]));
    assert!(!r.mono, "cleared after 1 s of stereo");
}

#[test]
fn single_channel_and_center_only_are_mono() {
    for ch in [FrontLeft, FrontCenter] {
        let mut d = detector();
        let r = run(&mut d, &signal(&[ch], 2.5, &[]));
        assert!(r.mono, "{ch:?} only should be mono");
    }
}

#[test]
fn silence_never_triggers_or_clears() {
    let mut d = detector();
    let r = run(&mut d, &vec![0.0; (5.0 * SR) as usize * DEVICE_CHANNELS]);
    assert!(!r.mono);
    assert_eq!(r.layout, None);

    run(
        &mut d,
        &signal(&[FrontLeft, FrontRight], 2.5, &[(FrontRight, FrontLeft)]),
    );
    let r = run(&mut d, &vec![0.0; (5.0 * SR) as usize * DEVICE_CHANNELS]);
    assert!(r.mono, "silence must not clear the error");
}

#[test]
fn surround_51_with_side_or_back_pair() {
    for (l, r) in [(SideLeft, SideRight), (BackLeft, BackRight)] {
        let mut d = detector();
        let res = run(
            &mut d,
            &signal(&[FrontLeft, FrontRight, FrontCenter, Lfe, l, r], 1.0, &[]),
        );
        assert_eq!(res.layout, Some(Layout::Surround51));
        assert!(!res.nonstandard && !res.mono);
    }
}

#[test]
fn surround_71_and_61() {
    let bed = [
        FrontLeft,
        FrontRight,
        FrontCenter,
        Lfe,
        BackLeft,
        BackRight,
        SideLeft,
        SideRight,
    ];
    let mut d = detector();
    assert_eq!(
        run(&mut d, &signal(&bed, 3.0, &[])).layout,
        Some(Layout::Surround71)
    );

    let mut d = detector();
    let r = run(&mut d, &signal(&bed, 3.0, &[(BackRight, BackLeft)]));
    assert_eq!(
        r.layout,
        Some(Layout::Surround61),
        "identical BL/BR = split back-center"
    );
}

#[test]
fn height_layouts() {
    let mut d = detector();
    let all: Vec<Channel> = Channel::ALL.to_vec();
    assert_eq!(
        run(&mut d, &signal(&all, 1.0, &[])).layout,
        Some(Layout::Atmos714)
    );

    let mut d = detector();
    let r = run(
        &mut d,
        &signal(
            &[
                FrontLeft,
                FrontRight,
                FrontCenter,
                Lfe,
                SideLeft,
                SideRight,
                TopFrontLeft,
                TopFrontRight,
            ],
            1.0,
            &[],
        ),
    );
    assert_eq!(r.layout, Some(Layout::Atmos512));
}

#[test]
fn silent_lfe_does_not_make_layout_nonstandard() {
    let mut d = detector();
    let r = run(
        &mut d,
        &signal(
            &[
                FrontLeft,
                FrontRight,
                FrontCenter,
                SideLeft,
                SideRight,
                TopFrontLeft,
                TopFrontRight,
            ],
            1.0,
            &[],
        ),
    );
    assert_eq!(r.layout, Some(Layout::Atmos512));
    assert!(!r.nonstandard);
}

#[test]
fn rears_only_snaps_to_quad_and_is_nonstandard() {
    let mut d = detector();
    let r = run(&mut d, &signal(&[BackLeft, BackRight], 1.0, &[]));
    assert_eq!(r.layout, Some(Layout::Quad40));
    assert!(r.nonstandard);
}

#[test]
fn hold_keeps_layout_through_quiet_surrounds() {
    let bed = [FrontLeft, FrontRight, FrontCenter, Lfe, SideLeft, SideRight];
    let mut d = detector();
    run(&mut d, &signal(&bed, 1.0, &[]));
    let fronts = [FrontLeft, FrontRight, FrontCenter];
    let r = run(&mut d, &signal(&fronts, 3.5, &[]));
    assert_eq!(
        r.layout,
        Some(Layout::Surround51),
        "the layout holds longer"
    );
    assert!(
        !r.active.contains(SideLeft),
        "the channel shows as quiet after 3 s"
    );
    // A pause doesn't count towards dropping it.
    run(&mut d, &signal(&[], 30.0, &[]));
    assert_eq!(
        run(&mut d, &signal(&fronts, 0.3, &[])).layout,
        Some(Layout::Surround51),
        "3.8 s of sound without the sides: still held"
    );
    assert_eq!(
        run(&mut d, &signal(&fronts, 1.0, &[])).layout,
        Some(Layout::Surround30),
        "dropped after 4 s of sound without the sides"
    );
}

#[test]
fn every_layout_snaps_to_itself() {
    for layout in Layout::ALL {
        if layout == Layout::Surround61 {
            continue;
        }
        for &set in layout.channel_sets() {
            let (got, _, exact) = snap_to_layout(set).unwrap();
            assert_eq!(got, layout, "{}", layout.name());
            assert!(exact);
        }
    }
}

#[test]
fn every_pattern_snaps_to_some_layout() {
    for mask in 1u16..(1 << DEVICE_CHANNELS) {
        assert!(snap_to_layout(ChannelSet(mask)).is_some(), "mask {mask:#x}");
    }
}

#[test]
fn os_upmixed_stereo_is_still_stereo() {
    // PulseAudio-style remix: FC = (L+R)/2, rears = copies, sides = copies.
    let frames = SR as usize;
    let st = signal(&[FrontLeft, FrontRight], 1.0, &[]);
    let mut up = st.clone();
    for f in 0..frames {
        let (l, r) = (st[f * 12], st[f * 12 + 1]);
        up[f * 12 + FrontCenter as usize] = 0.5 * (l + r);
        up[f * 12 + BackLeft as usize] = l;
        up[f * 12 + BackRight as usize] = r;
        up[f * 12 + SideLeft as usize] = 0.7 * l;
        up[f * 12 + SideRight as usize] = 0.7 * r;
    }
    let r = run(&mut detector(), &up);
    assert_eq!(r.layout, Some(Layout::Stereo));
    assert!(!r.nonstandard);

    // Turning the safety net off shows the fake surround.
    let cfg = DetectorConfig {
        ignore_derived: false,
        ..DetectorConfig::default()
    };
    let r = run(&mut LayoutDetector::new(cfg, SR), &up);
    assert_ne!(r.layout, Some(Layout::Stereo));
}

#[test]
fn real_surround_is_not_mistaken_for_upmix() {
    let all = [FrontLeft, FrontRight, FrontCenter, Lfe, SideLeft, SideRight];
    let r = run(&mut detector(), &signal(&all, 1.0, &[]));
    assert_eq!(r.layout, Some(Layout::Surround51));
}
