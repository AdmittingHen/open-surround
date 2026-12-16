// SPDX-License-Identifier: AGPL-3.0-only
//! End-to-end test against a real PulseAudio / PipeWire-Pulse server
//! (plan 19.2 `linux-audio-e2e`). Runs only when
//! `OPENSURROUND_LIVE_PULSE=1` (CI starts a headless server first).
#![cfg(target_os = "linux")]

use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hrtf::{HeadSize, SphericalHead};
use layout_detect::{Channel, Layout};
use libpulse_binding::channelmap::Map;
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::Direction;
use libpulse_simple_binding::Simple;
use platform_linux::{
    CHANNEL_MAP, PulseBackend, SINK_NAME, VirtualSink, list_outputs, playing_apps, resolve_output,
};
use renderers::{Engine, EngineConfig, GlobalParams};
use runtime::{Host, HostConfig};

const RATE: u32 = 48_000;
const TEST_OUT: &str = "os_test_out";

fn enabled() -> bool {
    std::env::var("OPENSURROUND_LIVE_PULSE").is_ok_and(|v| v == "1")
}

struct TestSink(u32);

impl TestSink {
    fn create() -> Self {
        let out = Command::new("pactl")
            .args([
                "load-module",
                "module-null-sink",
                &format!("sink_name={TEST_OUT}"),
                "rate=48000",
                "channels=2",
            ])
            .output()
            .expect("pactl");
        assert!(out.status.success(), "create test sink");
        TestSink(
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .parse()
                .expect("module index"),
        )
    }
}

impl Drop for TestSink {
    fn drop(&mut self) {
        let _ = Command::new("pactl")
            .args(["unload-module", &self.0.to_string()])
            .status();
    }
}

fn noise(seed: &mut u32) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    ((*seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.5
}

/// Play `secs` of audio into Open Surround with the given channels active.
fn play(channels: u8, map: &str, active: &[usize], secs: f32) -> std::thread::JoinHandle<()> {
    let map = map.to_owned();
    let active = active.to_vec();
    std::thread::spawn(move || {
        let spec = Spec {
            format: Format::F32le,
            rate: RATE,
            channels,
        };
        let m = Map::new_from_string(&map).expect("map");
        let s = Simple::new(
            None,
            "os-live-test",
            Direction::Playback,
            Some(SINK_NAME),
            "test",
            &spec,
            Some(&m),
            None,
        )
        .expect("playback to Open Surround");
        let mut seed = 11u32;
        let frames = (secs * RATE as f32) as usize;
        let mut buf = Vec::with_capacity(frames * channels as usize * 4);
        for _ in 0..frames {
            let shared = noise(&mut seed);
            for c in 0..channels as usize {
                let v = if active.contains(&c) {
                    // Independent-ish channels: shared + own component.
                    0.3 * shared + noise(&mut seed)
                } else {
                    0.0
                };
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        s.write(&buf).expect("write");
        s.drain().expect("drain");
    })
}

fn record(secs: f32) -> Vec<f32> {
    let spec = Spec {
        format: Format::F32le,
        rate: RATE,
        channels: 2,
    };
    let s = Simple::new(
        None,
        "os-live-test",
        Direction::Record,
        Some(&format!("{TEST_OUT}.monitor")),
        "rec",
        &spec,
        None,
        None,
    )
    .expect("record test sink");
    let mut bytes = vec![0u8; (secs * RATE as f32) as usize * 2 * 4];
    s.read(&mut bytes).expect("read");
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

fn wait_for(mut f: impl FnMut() -> bool, secs: u64) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn live_round_trip_through_pulse() {
    if !enabled() {
        eprintln!("skipped: set OPENSURROUND_LIVE_PULSE=1 with a running sound server");
        return;
    }
    let _out = TestSink::create();
    let sink = VirtualSink::ensure(RATE).expect("virtual sink");
    assert!(
        list_outputs()
            .expect("outputs")
            .iter()
            .any(|o| o.name == TEST_OUT)
    );
    assert!(
        list_outputs().unwrap().iter().all(|o| o.name != SINK_NAME),
        "our sink is not an output choice"
    );

    let engine = Engine::new(
        EngineConfig::new(RATE as f32),
        Arc::new(SphericalHead::new(HeadSize::Medium, RATE as f32)),
        GlobalParams::default(),
    );
    let backend = PulseBackend::new(
        RATE,
        engine.block_frames(),
        sink.monitor(),
        Some(TEST_OUT.into()),
        &[Channel::FrontLeft, Channel::FrontRight],
    )
    .expect("backend");
    let ctl = Host::spawn(Box::new(backend), engine, HostConfig::default());

    // 1) Real 5.1 (FL FR FC LFE SL SR in our 12-channel map).
    let player = play(12, CHANNEL_MAP, &[0, 1, 2, 3, 6, 7], 4.0);
    assert!(
        wait_for(
            || ctl.status().snapshot().layout == Some(Layout::Surround51),
            10
        ),
        "5.1 detected: {:?}",
        ctl.status().snapshot()
    );
    let apps = playing_apps(sink.index).expect("apps");
    assert!(
        apps.iter()
            .any(|a| a.display_name.contains("os-live-test") || a.id.contains("live_pulse")),
        "test app listed on sink {}: {apps:?}",
        sink.index
    );
    let rec = record(1.0);
    let energy: f32 = rec.iter().map(|s| s * s).sum();
    assert!(
        energy > 1.0,
        "processed audio reaches the real output ({energy})"
    );
    player.join().expect("player");

    // 2) Plain stereo: the server may remix it into extra channels; Open
    //    Surround must still call it stereo.
    let player = play(2, "front-left,front-right", &[0, 1], 5.0);
    assert!(
        wait_for(
            || ctl.status().snapshot().layout == Some(Layout::Stereo),
            12
        ),
        "stereo stays stereo: {:?}",
        ctl.status().snapshot()
    );
    player.join().expect("player");

    let snap = ctl.status().snapshot();
    assert!(snap.blocks > 500);
    assert!(snap.latency_ms > 0.0, "latency reported");
    eprintln!(
        "live: latency {:.1} ms, xruns {}, drift adjustments {}",
        snap.latency_ms, snap.xruns, snap.drift_adjustments
    );
    drop(ctl);

    // 3) Open Surround as the system default must never become our own
    //    output (feedback loop); the last real default is used instead.
    let ok = Command::new("pactl")
        .args(["set-default-sink", TEST_OUT])
        .status()
        .expect("pactl");
    assert!(ok.success());
    assert_eq!(resolve_output(None).expect("resolve"), TEST_OUT);
    let ok = Command::new("pactl")
        .args(["set-default-sink", SINK_NAME])
        .status()
        .expect("pactl");
    assert!(ok.success());
    let picked = resolve_output(None).expect("resolve");
    assert_ne!(
        picked, SINK_NAME,
        "default output resolves to a real device"
    );
    let picked = resolve_output(Some(SINK_NAME)).expect("resolve");
    assert_ne!(picked, SINK_NAME);
    assert_eq!(resolve_output(Some(TEST_OUT)).expect("resolve"), TEST_OUT);
}
