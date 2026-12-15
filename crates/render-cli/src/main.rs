// SPDX-License-Identifier: AGPL-3.0-only
//! `opensurround-render` — render a WAV file through the Open Surround DSP.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use hrtf::HeadSize;
use layout_detect::{Channel, ChannelSet};
use render_cli::{
    HrtfChoice, default_channel_map, load_hrtf, make_engine, parse_channel, render, to_device,
};
use renderers::{GlobalParams, LatencyMode, OutputMode};

const USAGE: &str = "\
opensurround-render — offline renderer for the Open Surround DSP

USAGE:
    opensurround-render <input.wav> <output.wav> [OPTIONS]

OPTIONS:
    --mode <headphones|speakers|surround>   Output mode (default: headphones)
    --speakers <2.0|2.1|5.1|7.1|5.1.4|7.1.4>  Speaker set for --mode surround (default: 5.1)
    --hrtf <small|medium|large|FILE.sofa>   HRTF (default: medium built-in head)
    --latency <low|quality>                 Block size (default: low)
    --channels <FL,FR,...>                  Override the input channel order
    --set <name=value>                      Set a global slider; repeatable:
                                            intensity, room_size, room_mix, distance,
                                            height, crossfeed, gain_db, speaker_angle, xtc
    -h, --help                              Show this help
";

fn speaker_set(name: &str) -> Option<ChannelSet> {
    use Channel::*;
    let chs: &[Channel] = match name {
        "2.0" => &[FrontLeft, FrontRight],
        "2.1" => &[FrontLeft, FrontRight, Lfe],
        "5.1" => &[FrontLeft, FrontRight, FrontCenter, Lfe, SideLeft, SideRight],
        "7.1" => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            Lfe,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
        ],
        "5.1.4" => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            Lfe,
            SideLeft,
            SideRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
        ],
        "7.1.4" => &Channel::ALL,
        _ => return None,
    };
    Some(ChannelSet::of(chs))
}

fn set_param(g: &mut GlobalParams, kv: &str) -> Result<(), String> {
    let (k, v) = kv
        .split_once('=')
        .ok_or_else(|| format!("--set expects name=value, got {kv}"))?;
    let v: f32 = v.parse().map_err(|_| format!("not a number: {v}"))?;
    match k {
        "intensity" => g.surround_intensity = v,
        "room_size" => g.room_size = v,
        "room_mix" => g.room_mix = v,
        "distance" => g.virtual_distance_m = v,
        "height" => g.height_strength = v,
        "crossfeed" => g.crossfeed = v,
        "gain_db" => g.output_gain_db = v,
        "speaker_angle" => g.speaker_angle_deg = v,
        "xtc" => g.xtc_strength = v,
        _ => return Err(format!("unknown slider: {k}")),
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return Ok(());
    }
    let mut positional = Vec::new();
    let mut global = GlobalParams::default();
    let mut speakers = speaker_set("5.1").expect("known set");
    let mut hrtf = HrtfChoice::Builtin(HeadSize::Medium);
    let mut latency = LatencyMode::LowLatency;
    let mut channel_override: Option<Vec<Channel>> = None;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--mode" => {
                global.output_mode = match val()?.as_str() {
                    "headphones" => OutputMode::Headphones,
                    "speakers" => OutputMode::StereoSpeakers,
                    "surround" => OutputMode::SurroundSpeakers,
                    m => return Err(format!("unknown mode: {m}")),
                }
            }
            "--speakers" => {
                let v = val()?;
                speakers = speaker_set(&v).ok_or_else(|| format!("unknown speaker set: {v}"))?;
            }
            "--hrtf" => {
                let v = val()?;
                hrtf = match v.as_str() {
                    "small" => HrtfChoice::Builtin(HeadSize::Small),
                    "medium" => HrtfChoice::Builtin(HeadSize::Medium),
                    "large" => HrtfChoice::Builtin(HeadSize::Large),
                    path => HrtfChoice::Sofa(PathBuf::from(path)),
                }
            }
            "--latency" => {
                latency = match val()?.as_str() {
                    "low" => LatencyMode::LowLatency,
                    "quality" => LatencyMode::Quality,
                    l => return Err(format!("unknown latency mode: {l}")),
                }
            }
            "--channels" => {
                let v = val()?;
                let chs: Option<Vec<Channel>> = v.split(',').map(parse_channel).collect();
                channel_override = Some(chs.ok_or_else(|| format!("bad channel list: {v}"))?);
            }
            "--set" => set_param(&mut global, &val()?)?,
            _ if a.starts_with('-') => return Err(format!("unknown option: {a}")),
            _ => positional.push(a),
        }
    }
    let [input, output] = positional.as_slice() else {
        return Err("expected <input.wav> <output.wav>".into());
    };

    let mut reader = hound::WavReader::open(input).map_err(|e| format!("{input}: {e}"))?;
    let spec = reader.spec();
    let sr = spec.sample_rate as f32;
    if ![44_100, 48_000, 88_200, 96_000].contains(&spec.sample_rate) {
        return Err(format!(
            "unsupported sample rate {} (44.1/48/88.2/96 kHz)",
            spec.sample_rate
        ));
    }
    let n = spec.channels as usize;
    let map = match channel_override {
        Some(m) if m.len() == n => m,
        Some(m) => {
            return Err(format!(
                "--channels lists {} channels, file has {n}",
                m.len()
            ));
        }
        None => default_channel_map(n)
            .ok_or_else(|| format!("no default mapping for {n} channels; use --channels"))?,
    };
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<Result<_, _>>()
        }
    }
    .map_err(|e| format!("{input}: {e}"))?;
    let planar: Vec<Vec<f32>> = (0..n)
        .map(|c| interleaved.iter().skip(c).step_by(n).copied().collect())
        .collect();
    let device = to_device(&planar, &map);

    let hrtf_src = load_hrtf(&hrtf, sr)?;
    let mut engine = make_engine(sr, hrtf_src, global, speakers, latency);
    let started = Instant::now();
    let result = render(&mut engine, &device);
    let elapsed = started.elapsed().as_secs_f32();

    let out_spec = hound::WavSpec {
        channels: result.channels.len() as u16,
        sample_rate: spec.sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer =
        hound::WavWriter::create(output, out_spec).map_err(|e| format!("{output}: {e}"))?;
    for s in &result.samples {
        writer.write_sample(*s).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())?;

    let dur = planar.first().map_or(0, Vec::len) as f32 / sr;
    let peak = result.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    println!(
        "input:    {input} ({n} ch, {} Hz, {dur:.2} s)",
        spec.sample_rate
    );
    println!("hrtf:     {}", engine.hrtf_name());
    println!(
        "output:   {output} ({} ch: {})",
        result.channels.len(),
        result
            .channels
            .iter()
            .map(|c| c.short_name())
            .collect::<Vec<_>>()
            .join(" ")
    );
    println!(
        "latency:  {} frames ({:.1} ms)",
        result.latency_frames,
        result.latency_frames as f32 / sr * 1000.0
    );
    println!("peak:     {:.2} dBFS", 20.0 * peak.max(1e-9).log10());
    println!("speed:    {:.1}x real time", dur / elapsed.max(1e-6));
    println!("layout:");
    for ev in &result.events {
        let name = ev.layout.map_or("—", |l| l.name());
        let mut flags = Vec::new();
        if ev.mono {
            flags.push("MONO (passed through unprocessed)");
        }
        if ev.nonstandard {
            flags.push("non-standard pattern");
        }
        println!("  {:7.2} s  {name} {}", ev.time_s, flags.join(", "));
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
