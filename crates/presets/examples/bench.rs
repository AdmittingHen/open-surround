// SPDX-License-Identifier: AGPL-3.0-only
//! Engine speed: time to process 20 s of audio per output mode and input
//! layout. `cargo run --release -p presets --example bench`
use std::time::Instant;

use layout_detect::Channel;
use presets::Settings;
use presets::build::{build_engine, eq_settings};
use renderers::OutputMode;

fn main() {
    let rate = 48_000;
    for mode in [
        OutputMode::Headphones,
        OutputMode::StereoSpeakers,
        OutputMode::SurroundSpeakers,
    ] {
        for (name, active) in [("stereo", 2usize), ("7.1.4", 12)] {
            let mut s = Settings::default();
            s.global.output_mode = mode;
            let (mut e, _) = build_engine(&s, rate);
            e.set_eq(eq_settings(&s, Some(eq::PresetKind::Game)));
            let b = e.block_frames();
            let ch = e.output_channels();
            let mut input = vec![0.0f32; b * 12];
            let mut out = vec![0.0f32; b * ch];
            let mut seed = 1u32;
            let blocks = 20 * rate as usize / b;
            // Warm up (layout detection settles).
            let t = Instant::now();
            for _ in 0..blocks {
                for f in 0..b {
                    for c in 0..12 {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        input[f * 12 + c] = if c < active || (active == 2 && c > 99) {
                            ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.3
                        } else {
                            0.0
                        };
                    }
                }
                e.process(&input, &mut out);
            }
            let secs = t.elapsed().as_secs_f64();
            println!(
                "{mode:?} {name:>6}: {:6.1} µs/block of {b} ({:.1}% of one core)",
                secs * 1e6 / blocks as f64,
                secs / 20.0 * 100.0
            );
            let _ = Channel::ALL;
        }
    }
}
