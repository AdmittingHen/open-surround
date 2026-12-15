// SPDX-License-Identifier: AGPL-3.0-only
//! Live test of the cpal stream pair through ALSA → PulseAudio on Linux CI
//! (the same code drives WASAPI loopback and CoreAudio on Windows/macOS).
//! Runs only with `OPENSURROUND_LIVE_CPAL=1` and a running PulseAudio with
//! the ALSA pulse plugin.
#![cfg(target_os = "linux")]

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hrtf::{HeadSize, SphericalHead};
use layout_detect::{Channel, Layout};
use platform_cpal::{CaptureSource, CpalBackend, CpalConfig, input_devices};
use renderers::{Engine, EngineConfig, GlobalParams};
use runtime::{Host, HostConfig};

fn pactl(args: &[&str]) -> String {
    let out = Command::new("pactl").args(args).output().expect("pactl");
    assert!(out.status.success(), "pactl {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn live_cpal_round_trip() {
    if std::env::var("OPENSURROUND_LIVE_CPAL").as_deref() != Ok("1") {
        eprintln!("skipped: set OPENSURROUND_LIVE_CPAL=1 with PulseAudio running");
        return;
    }
    // Source of "app" audio and the real output, both null sinks.
    let src = pactl(&[
        "load-module",
        "module-null-sink",
        "sink_name=cpal_src",
        "rate=48000",
        "channels=2",
    ]);
    let dst = pactl(&[
        "load-module",
        "module-null-sink",
        "sink_name=cpal_dst",
        "rate=48000",
        "channels=2",
    ]);
    pactl(&["set-default-source", "cpal_src.monitor"]);
    pactl(&["set-default-sink", "cpal_dst"]);

    let pulse = input_devices()
        .into_iter()
        .find(|d| d.name.contains("PulseAudio"))
        .expect("ALSA pulse device");
    let rate = 48_000;
    let engine = Engine::new(
        EngineConfig::new(rate as f32),
        Arc::new(SphericalHead::new(HeadSize::Medium, rate as f32)),
        GlobalParams::default(),
    );
    let backend = CpalBackend::open(CpalConfig {
        capture: CaptureSource::Input(pulse.name.clone()),
        output: Some(pulse.name.clone()),
        sample_rate: rate,
        block: engine.block_frames(),
        out_channels: 2,
    })
    .expect("open streams");
    let ctl = Host::spawn(Box::new(backend), engine, HostConfig::default());

    // Play stereo noise into the source sink.
    let mut player = Command::new("sh")
        .args(["-c", "head -c 8000000 /dev/urandom | paplay --device=cpal_src --raw --format=s16le --rate=48000 --channels=2"])
        .stdout(Stdio::null())
        .spawn()
        .expect("paplay");
    let start = Instant::now();
    let mut seen = false;
    while start.elapsed() < Duration::from_secs(10) {
        if ctl.status().snapshot().layout == Some(Layout::Stereo) {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        seen,
        "stereo detected via cpal: {:?}",
        ctl.status().snapshot()
    );

    // Let the device buffers settle before measuring.
    std::thread::sleep(Duration::from_secs(5));

    // Processed audio reaches the output sink. (The ALSA → PulseAudio
    // plugin on a headless runner stalls now and then, so allow retries;
    // latency is not judged here — it says nothing about WASAPI/CoreAudio.)
    let mut energy = 0.0f64;
    for _ in 0..4 {
        let rec = Command::new("sh")
            .args(["-c", "timeout 2 parec --device=cpal_dst.monitor --raw --format=s16le --channels=2 --rate=48000"])
            .output()
            .expect("parec");
        energy = rec
            .stdout
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f64::from(i16::from_le_bytes(*b)).powi(2))
            .sum();
        if energy > 1e6 {
            break;
        }
    }
    assert!(energy > 1e6, "output has signal ({energy})");

    let snap = ctl.status().snapshot();
    eprintln!(
        "cpal live: latency {:.1} ms, blocks {}, xruns {}, drift {}",
        snap.latency_ms, snap.blocks, snap.xruns, snap.drift_adjustments
    );
    let _ = player.kill();
    let _ = player.wait();
    drop(ctl);
    let _ = Command::new("pactl").args(["unload-module", &src]).status();
    let _ = Command::new("pactl").args(["unload-module", &dst]).status();
    let _ = Channel::FrontLeft;
}
