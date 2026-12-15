// SPDX-License-Identifier: AGPL-3.0-only
//! Golden-file regression tests (plan section 15).
//!
//! Every layout × output mode is rendered from deterministic noise, and the
//! per-channel octave-band levels are compared against `tests/golden/*.txt`
//! within a tolerance. Band levels are stable across CPUs/OSes, unlike raw
//! samples. Regenerate after an intentional change with:
//!
//! ```sh
//! BLESS=1 cargo test -p render-cli --test golden
//! ```

use std::path::PathBuf;
use std::sync::Arc;

use hrtf::{HeadSize, SphericalHead};
use layout_detect::{Channel, ChannelSet, Layout};
use render_cli::{BANDS_HZ, band_levels_db, make_engine, render, test_noise, to_device};
use renderers::{GlobalParams, LatencyMode, OutputMode};

const SR: f32 = 48_000.0;
const TOLERANCE_DB: f32 = 0.75;
/// Bands quieter than this are ignored (numerical noise floor).
const FLOOR_DB: f32 = -60.0;

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn case_input(layout: Layout) -> (Vec<Vec<f32>>, Vec<Channel>) {
    let set = layout.channel_sets()[0];
    let chs: Vec<Channel> = Channel::ALL
        .iter()
        .copied()
        .filter(|c| set.contains(*c))
        .collect();
    let mut planar: Vec<Vec<f32>> = chs
        .iter()
        .map(|c| test_noise(SR as usize, 100 + *c as u32, 0.25))
        .collect();
    if layout == Layout::Surround61 {
        // Split back-centre: identical BL/BR.
        let bl = chs
            .iter()
            .position(|c| *c == Channel::BackLeft)
            .expect("BL");
        let br = chs
            .iter()
            .position(|c| *c == Channel::BackRight)
            .expect("BR");
        planar[br] = planar[bl].clone();
    }
    (planar, chs)
}

fn describe(layout: Layout, mode: OutputMode) -> String {
    let mode = match mode {
        OutputMode::Headphones => "headphones",
        OutputMode::StereoSpeakers => "speakers",
        OutputMode::SurroundSpeakers => "surround51",
    };
    format!("{}-{mode}", layout.name().replace('.', "_"))
}

fn analyse(layout: Layout, mode: OutputMode) -> String {
    let (planar, map) = case_input(layout);
    let device = to_device(&planar, &map);
    let global = GlobalParams {
        output_mode: mode,
        ..GlobalParams::default()
    };
    let speakers = ChannelSet::of(&[
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::Lfe,
        Channel::SideLeft,
        Channel::SideRight,
    ]);
    let hrtf = Arc::new(SphericalHead::new(HeadSize::Medium, SR));
    let mut engine = make_engine(SR, hrtf, global, speakers, LatencyMode::LowLatency);
    let out = render(&mut engine, &device);
    let n = out.channels.len();
    // Skip the first 0.5 s: layout detection settles and the room fills.
    let skip = SR as usize / 2;
    let mut text = format!(
        "# {} — band levels (dB) at {:?} Hz\n",
        describe(layout, mode),
        BANDS_HZ
    );
    for (i, ch) in out.channels.iter().enumerate() {
        let sig: Vec<f32> = out
            .samples
            .iter()
            .skip(i)
            .step_by(n)
            .skip(skip)
            .copied()
            .collect();
        let bands = band_levels_db(&sig, SR);
        let line: Vec<String> = bands.iter().map(|b| format!("{b:.2}")).collect();
        text.push_str(&format!("{} {}\n", ch.short_name(), line.join(" ")));
    }
    text
}

fn parse(text: &str) -> Vec<(String, Vec<f32>)> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let mut parts = l.split_whitespace();
            let name = parts.next().expect("channel name").to_owned();
            let vals = parts.map(|v| v.parse().expect("number")).collect();
            (name, vals)
        })
        .collect()
}

#[test]
fn golden_band_levels() {
    let bless = std::env::var_os("BLESS").is_some();
    let dir = golden_dir();
    std::fs::create_dir_all(&dir).expect("golden dir");
    let mut failures = Vec::new();
    for layout in Layout::ALL {
        for mode in [
            OutputMode::Headphones,
            OutputMode::StereoSpeakers,
            OutputMode::SurroundSpeakers,
        ] {
            let name = describe(layout, mode);
            let path = dir.join(format!("{name}.txt"));
            let got = analyse(layout, mode);
            if bless {
                std::fs::write(&path, &got).expect("write golden");
                continue;
            }
            let Ok(want) = std::fs::read_to_string(&path) else {
                failures.push(format!("{name}: missing golden file (run with BLESS=1)"));
                continue;
            };
            let (g, w) = (parse(&got), parse(&want));
            if g.len() != w.len() {
                failures.push(format!(
                    "{name}: {} channels, expected {}",
                    g.len(),
                    w.len()
                ));
                continue;
            }
            for ((gc, gv), (wc, wv)) in g.iter().zip(&w) {
                if gc != wc {
                    failures.push(format!("{name}: channel {gc}, expected {wc}"));
                    continue;
                }
                for (k, (a, b)) in gv.iter().zip(wv).enumerate() {
                    if a.max(*b) > FLOOR_DB && (a - b).abs() > TOLERANCE_DB {
                        failures.push(format!(
                            "{name}: {gc} @ {} Hz = {a:.2} dB, expected {b:.2} dB",
                            BANDS_HZ[k]
                        ));
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "golden mismatches:\n{}",
        failures.join("\n")
    );
}

#[test]
fn cli_renders_a_wav_file() {
    let dir = std::env::temp_dir().join(format!("os-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmp");
    let input = dir.join("in_51.wav");
    let output = dir.join("out.wav");
    let spec = hound::WavSpec {
        channels: 6,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&input, spec).expect("create wav");
    let chans: Vec<Vec<f32>> = (0..6).map(|c| test_noise(48_000, c, 0.3)).collect();
    for f in 0..48_000 {
        for ch in &chans {
            w.write_sample((ch[f] * 32767.0) as i16).expect("write");
        }
    }
    w.finalize().expect("finalize");

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_opensurround-render"))
        .args([
            input.to_str().unwrap(),
            output.to_str().unwrap(),
            "--set",
            "room_mix=0.2",
        ])
        .output()
        .expect("run cli");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "cli failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("5.1"), "layout not reported:\n{stdout}");
    let r = hound::WavReader::open(&output).expect("output wav");
    assert_eq!(r.spec().channels, 2);
    assert!(r.len() >= 2 * 48_000);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_rejects_bad_options() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_opensurround-render"))
        .args(["a.wav", "b.wav", "--mode", "nope"])
        .output()
        .expect("run cli");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown mode"));
}
