// SPDX-License-Identifier: AGPL-3.0-only
//! Plan section 13: the audio path must never allocate. `assert_no_alloc`
//! aborts the test if `Engine::process` touches the allocator.

use std::sync::Arc;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use hrtf::{HeadSize, SphericalHead};
use layout_detect::{Channel, ChannelSet};
use renderers::{Engine, EngineConfig, GlobalParams, OutputMode};

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

#[test]
fn process_never_allocates() {
    let speakers = ChannelSet::of(&[
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::Lfe,
        Channel::SideLeft,
        Channel::SideRight,
    ]);
    for mode in [
        OutputMode::Headphones,
        OutputMode::StereoSpeakers,
        OutputMode::SurroundSpeakers,
    ] {
        let cfg = EngineConfig {
            speakers,
            ..EngineConfig::new(48_000.0)
        };
        let mut e = Engine::new(
            cfg,
            Arc::new(SphericalHead::new(HeadSize::Medium, 48_000.0)),
            GlobalParams {
                output_mode: mode,
                surround_intensity: 0.5,
                crossfeed: 0.3,
                ..GlobalParams::default()
            },
        );
        let b = e.block_frames();
        let mut out = vec![0.0f32; b * e.output_channels()];
        // Walk through several layouts (stereo → 5.1 → 7.1.4 → mono) so
        // layout switches and the mono bypass are covered.
        let patterns: [&[usize]; 4] = [
            &[0, 1],
            &[0, 1, 2, 3, 6, 7],
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
            &[0, 1],
        ];
        let mut seed = 1u32;
        for (p, chans) in patterns.iter().enumerate() {
            let mut input = vec![0.0f32; b * 12];
            for _ in 0..(48_000 * 3 / b) {
                for f in 0..b {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    let v = (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                    for (k, &c) in chans.iter().enumerate() {
                        // Last pattern is dual mono (identical L/R).
                        input[f * 12 + c] = if p == 3 {
                            v
                        } else {
                            v * (1.0 + k as f32 * 0.13).sin() + 0.01 * k as f32 * v
                        };
                    }
                }
                assert_no_alloc(|| {
                    e.process(&input, &mut out);
                });
            }
        }
    }
}

#[test]
fn placement_changes_and_placed_processing_never_allocate() {
    use renderers::Placement;
    let speakers = ChannelSet::of(&[
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::Lfe,
        Channel::SideLeft,
        Channel::SideRight,
    ]);
    for mode in [OutputMode::Headphones, OutputMode::SurroundSpeakers] {
        let cfg = EngineConfig {
            speakers,
            ..EngineConfig::new(48_000.0)
        };
        let mut e = Engine::new(
            cfg,
            Arc::new(SphericalHead::new(HeadSize::Medium, 48_000.0)),
            GlobalParams {
                output_mode: mode,
                ..GlobalParams::default()
            },
        );
        let b = e.block_frames();
        let input = vec![0.1f32; b * 12];
        let mut out = vec![0.0f32; b * e.output_channels()];
        let p = Placement {
            azimuth_deg: 60.0,
            elevation_deg: 20.0,
            width_deg: 25.0,
            level: 0.7,
        };
        // Filters are built off the audio thread, then installed on it.
        let filters = e.filter_builder().build_placed(p);
        let mut old = None;
        assert_no_alloc(|| {
            old = e.install_placement(Some((p, filters)));
            for _ in 0..200 {
                e.process(&input, &mut out);
            }
        });
        drop(old);
        let mut back = None;
        assert_no_alloc(|| {
            back = e.install_placement(None);
            e.process(&input, &mut out);
        });
        drop(back);
    }
}
