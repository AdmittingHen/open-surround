// SPDX-License-Identifier: AGPL-3.0-only
//! Speed after the sound stops: 5 s of noise, then 30 s of silence, with
//! µs/block printed per second. `cargo run --release -p presets --example idle [-- --ftz]`
use std::time::Instant;

use presets::Settings;
use presets::build::{build_engine, eq_settings};
use renderers::OutputMode;

fn main() {
    let ftz = std::env::args().any(|a| a == "--ftz");
    if ftz {
        fpmode::flush_denormals_on_this_thread();
    }
    let rate = 48_000;
    for mode in [OutputMode::Headphones, OutputMode::StereoSpeakers] {
        let mut s = Settings::default();
        s.global.output_mode = mode;
        let (mut e, _) = build_engine(&s, rate);
        e.set_eq(eq_settings(&s, Some(eq::PresetKind::Music)));
        let b = e.block_frames();
        let ch = e.output_channels();
        let mut input = vec![0.0f32; b * 12];
        let mut out = vec![0.0f32; b * ch];
        let mut seed = 1u32;
        let per_sec = rate as usize / b;
        let block_us = b as f64 / rate as f64 * 1e6;
        print!("{mode:?} (block = {block_us:.0} µs), µs/block each second:");
        for sec in 0..35 {
            let t = Instant::now();
            for _ in 0..per_sec {
                for (i, v) in input.iter_mut().enumerate() {
                    *v = if sec < 5 && i % 12 < 2 {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.3
                    } else {
                        0.0
                    };
                }
                e.process(&input, &mut out);
            }
            print!(" {:.0}", t.elapsed().as_secs_f64() * 1e6 / per_sec as f64);
        }
        println!();
    }
}
