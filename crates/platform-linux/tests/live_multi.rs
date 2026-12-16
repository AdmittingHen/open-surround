// SPDX-License-Identifier: AGPL-3.0-only
//! Per-app mixing end to end against a real PulseAudio / PipeWire-Pulse
//! server: two apps play to Open Surround, each is captured on its own,
//! mixed with its own volume and played to a real output.
//! Runs only with `OPENSURROUND_LIVE_PULSE=1`.
#![cfg(target_os = "linux")]

use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hrtf::{HeadSize, SphericalHead};
use layout_detect::Channel;
use platform_linux::appcapture::AppCapture;
use platform_linux::{PulseBackend, VirtualSink, app_streams};
use renderers::{Engine, EngineConfig, GlobalParams};
use runtime::{EngineBuilder, Mix, MultiConfig, MultiHost};

const RATE: u32 = 48_000;
const OUT: &str = "os_multi_out";

fn pactl(args: &[&str]) -> String {
    let out = Command::new("pactl").args(args).output().expect("pactl");
    assert!(out.status.success(), "pactl {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A fake app: paplay of noise under its own client name.
fn app(name: &str) -> Child {
    Command::new("sh")
        .args([
            "-c",
            &format!("head -c 20000000 /dev/urandom | paplay --device=opensurround --client-name={name} --volume=32768 --raw --format=s16le --rate=48000 --channels=2"),
        ])
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .expect("paplay")
}

fn builder() -> EngineBuilder {
    Box::new(|| {
        Engine::new(
            EngineConfig::new(RATE as f32),
            Arc::new(SphericalHead::new(HeadSize::Medium, RATE as f32)),
            GlobalParams::default(),
        )
    })
}

fn out_energy(secs: f32) -> f64 {
    let rec = Command::new("sh")
        .args([
            "-c",
            &format!("timeout {secs} parec --device={OUT}.monitor --raw --format=s16le --channels=2 --rate=48000"),
        ])
        .output()
        .expect("parec");
    rec.stdout
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| f64::from(i16::from_le_bytes(*b)).powi(2))
        .sum::<f64>()
        / (rec.stdout.len().max(2) / 2) as f64
}

#[test]
fn two_apps_are_captured_and_mixed_separately() {
    if std::env::var("OPENSURROUND_LIVE_PULSE").as_deref() != Ok("1") {
        eprintln!("skipped: set OPENSURROUND_LIVE_PULSE=1 with PulseAudio running");
        return;
    }
    let out_module = pactl(&[
        "load-module",
        "module-null-sink",
        &format!("sink_name={OUT}"),
        "rate=48000",
        "channels=2",
    ]);
    let sink = VirtualSink::ensure(RATE).expect("virtual sink");
    let backend = PulseBackend::playback_only(
        RATE,
        128,
        Some(OUT.into()),
        &[Channel::FrontLeft, Channel::FrontRight],
    )
    .expect("playback");
    let ctl = MultiHost::spawn(
        Box::new(backend),
        MultiConfig {
            sample_rate: RATE,
            block: 128,
            output_mode: renderers::OutputMode::Headphones,
            output_layout: vec![Channel::FrontLeft, Channel::FrontRight],
            enabled: true,
        },
    );

    let mut a = app("os-app-a");
    let mut b = app("os-app-b");
    // Both streams show up separately.
    let start = Instant::now();
    let streams = loop {
        let s = app_streams(sink.index).expect("streams");
        if s.len() >= 2 || start.elapsed() > Duration::from_secs(5) {
            break s;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(streams.len(), 2, "two app streams: {streams:?}");
    let mut captures = Vec::new();
    for s in &streams {
        let (cap, ring) = AppCapture::start(s.index, RATE, 128).expect("capture");
        ctl.add_app(s.index, ring, builder(), Mix::default());
        captures.push((s.index, s.app.display_name.clone(), cap));
    }
    std::thread::sleep(Duration::from_millis(1500));
    let both = out_energy(1.0);
    assert!(both > 1e5, "mixed output audible: {both}");
    let meters = ctl.apps().snapshot();
    assert_eq!(meters.len(), 2, "both apps metered: {meters:?}");
    assert!(
        meters.iter().all(|m| m.peak > 0.0),
        "both apps carry audio: {meters:?}"
    );

    // Silence one app with its own volume: the other keeps playing.
    let (first, ..) = &captures[0];
    ctl.set_mix(
        *first,
        Mix {
            volume: 0.0,
            passthrough: false,
        },
    );
    std::thread::sleep(Duration::from_millis(800));
    let one = out_energy(1.0);
    let meters = ctl.apps().snapshot();
    let silent = meters.iter().find(|m| m.key == *first).expect("meter");
    assert!(silent.peak < 1e-3, "muted app's meter falls: {meters:?}");
    assert!(
        one > 1e4 && one < both * 0.8,
        "one app left: {one} vs both {both}"
    );

    // Both muted: silence.
    for (k, ..) in &captures {
        ctl.set_mix(
            *k,
            Mix {
                volume: 0.0,
                passthrough: false,
            },
        );
    }
    std::thread::sleep(Duration::from_millis(800));
    let none = out_energy(1.0);
    assert!(none < 1.0, "silent: {none}");
    eprintln!("multi live: both {both:.0}, one {one:.0}, none {none:.3}");

    for c in [&mut a, &mut b] {
        // The whole pipeline (sh, head, paplay) is one process group.
        let _ = Command::new("kill")
            .args(["--", &format!("-{}", c.id())])
            .status();
        let _ = c.wait();
    }
    drop(captures);
    drop(ctl);
    drop(sink);
    let _ = Command::new("pactl")
        .args(["unload-module", &out_module])
        .status();
}
