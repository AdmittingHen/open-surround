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
    // Stereo upmix knobs, for comparing what each adds.
    if let Some(lp) = s.layouts.get_mut("2.0") {
        if case.contains("noamb") {
            lp.ambience_to_rear = 0.0;
        }
        if case.contains("fullcen") {
            lp.center_extraction = 1.0;
        }
        if case.contains("nocen") {
            lp.center_extraction = 0.0;
        }
        if case.contains("noheight") {
            lp.height_synthesis = 0.0;
        }
    }
    let (mut e, _) = build_engine(&s, rate);
    e.set_eq(eq_settings(&s, dynamic));
    let b = e.block_frames();
    let ch = e.output_channels();
    // RESP_INPUT=<file>: play a stereo f32 (48 kHz) raw file instead.
    let file: Option<Vec<f32>> = std::env::var("RESP_INPUT").ok().map(|p| {
        std::fs::read(p)
            .unwrap()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect()
    });
    let secs = 20;
    let blocks = file
        .as_ref()
        .map_or(secs * rate as usize / b, |v| v.len() / 2 / b);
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
    // "tone<Hz>" plays a steady tone instead of noise.
    let tone: Option<f32> = case
        .split('_')
        .find_map(|w| w.strip_prefix("tone"))
        .and_then(|v| v.parse().ok());
    let mut n = 0usize;
    // "pan<-1..1>": one source panned (-1 left, 0 centre, 1 right).
    let panned: Option<f32> = case
        .split('_')
        .find_map(|w| w.strip_prefix("pan"))
        .and_then(|v| v.parse().ok());
    let mut fin = std::fs::File::create(format!("{dir}/{case}_in.raw")).unwrap();
    let mut fout = std::fs::File::create(format!("{dir}/{case}_out.raw")).unwrap();
    let mut input = vec![0.0f32; b * 12];
    let mut out = vec![0.0f32; b * ch];
    for _ in 0..blocks {
        for f in 0..b {
            let (l, r) = if let Some(v) = &file {
                n += 1;
                (v[2 * (n - 1)], v[2 * (n - 1) + 1])
            } else if let Some(f) = tone {
                // A steady tone, right channel a quarter turn later.
                // Phase kept in f64 and wrapped: f32 time loses precision.
                let t = std::f64::consts::TAU * f64::from(f) * (n % rate as usize) as f64
                    / f64::from(rate);
                n += 1;
                (amp * t.sin() as f32, amp * t.cos() as f32)
            } else if let Some(pan) = panned {
                // One source panned (constant power) plus a faint
                // independent bed (-30 dB) so it isn't taken for mono.
                let src = pinkify(0, rnd());
                let a = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
                (
                    src * a.cos() + 0.03 * pinkify(1, rnd()),
                    src * a.sin() + 0.03 * rnd(),
                )
            } else {
                let l = pinkify(0, rnd());
                (l, if centre { l } else { pinkify(1, rnd()) })
            };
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
