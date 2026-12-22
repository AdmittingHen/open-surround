// SPDX-License-Identifier: AGPL-3.0-only
//! Writes noise through the engine and the result, for frequency-response
//! checks: `cargo run --release -p presets --example response -- <dir> <case>`
//! Cases: default, dry (no room, no dynamic EQ), each with stereo noise
//! (independent left/right) and centre noise (same both sides).
use std::io::Write;

use presets::Settings;
use presets::build::{build_engine, eq_settings};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = &args[1];
    let case = args.get(2).map_or("default", String::as_str);
    let rate = 48_000;
    let mut s = Settings::default();
    let mut dynamic = Some(eq::PresetKind::Music);
    let mut amp = 0.2f32;
    if case.contains("dry") {
        s.global.room_mix = 0.0;
        dynamic = None;
    }
    if case.contains("nodyn") {
        dynamic = None;
    }
    if case.contains("game") {
        dynamic = Some(eq::PresetKind::Game);
    }
    if case.contains("movie") {
        dynamic = Some(eq::PresetKind::Movie);
    }
    if case.contains("quiet") {
        amp = 0.05;
    }
    let (mut e, _) = build_engine(&s, rate);
    e.set_eq(eq_settings(&s, dynamic));
    let b = e.block_frames();
    let ch = e.output_channels();
    let secs = 20;
    let blocks = secs * rate as usize / b;
    let mut seed = 7u32;
    let mut rnd = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * amp
    };
    let centre = case.contains("centre");
    // Pink noise (Paul Kellet's filter), closer to music's spectrum.
    let pink = case.contains("pink");
    let mut pk = [[0.0f32; 7]; 2];
    let mut pinkify = |ch: usize, w: f32| -> f32 {
        if !pink {
            return w;
        }
        let b = &mut pk[ch];
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.96900 * b[2] + w * 0.153_852;
        b[3] = 0.86650 * b[3] + w * 0.3104856;
        b[4] = 0.55000 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.0168980;
        let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115926;
        out * 0.25
    };
    let mut fin = std::fs::File::create(format!("{dir}/{case}_in.raw")).unwrap();
    let mut fout = std::fs::File::create(format!("{dir}/{case}_out.raw")).unwrap();
    let mut input = vec![0.0f32; b * 12];
    let mut out = vec![0.0f32; b * ch];
    for _ in 0..blocks {
        for f in 0..b {
            let l = pinkify(0, rnd());
            let r = if centre { l } else { pinkify(1, rnd()) };
            input[f * 12] = l;
            input[f * 12 + 1] = r;
            fin.write_all(&l.to_le_bytes()).unwrap();
            fin.write_all(&r.to_le_bytes()).unwrap();
        }
        e.process(&input, &mut out);
        for f in 0..b {
            fout.write_all(&out[f * ch].to_le_bytes()).unwrap();
            fout.write_all(&out[f * ch + 1].to_le_bytes()).unwrap();
        }
    }
}
