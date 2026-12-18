// SPDX-License-Identifier: AGPL-3.0-only
//! How long a sound takes from an app to the real output through the
//! per-app mixer (Linux). Clicks are recorded at the app's stream and at
//! the output at the same time; the gap between them is our delay.
//! Runs with `OPENSURROUND_LIVE_PULSE=1`.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use open_surround::platform;
use presets::Settings;

const OUT: &str = "os_latency_out";
const RATE: usize = 48_000;
/// One click every this many frames.
const PERIOD: usize = RATE / 4;

fn pactl(args: &[&str]) -> String {
    let out = Command::new("pactl").args(args).output().expect("pactl");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn record(args: Vec<String>, secs: f32) -> std::thread::JoinHandle<Vec<f32>> {
    std::thread::spawn(move || {
        let mut cmd = vec![format!("timeout {secs} parec")];
        cmd.extend(args);
        cmd.push("--raw --format=s16le --channels=2 --rate=48000 --latency-msec=5".into());
        let out = Command::new("sh")
            .args(["-c", &cmd.join(" ")])
            .output()
            .expect("parec");
        // Left + right, as one track.
        out.stdout
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| {
                (f32::from(i16::from_le_bytes([b[0], b[1]]))
                    + f32::from(i16::from_le_bytes([b[2], b[3]])))
                    / 65536.0
            })
            .collect()
    })
}

/// Sample positions where each click starts.
fn onsets(s: &[f32]) -> Vec<usize> {
    let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let mut out = Vec::new();
    let mut i = 0;
    while i < s.len() {
        if s[i].abs() > peak * 0.3 {
            out.push(i);
            i += PERIOD / 2;
        } else {
            i += 1;
        }
    }
    out
}

#[test]
fn app_to_output_delay() {
    if std::env::var("OPENSURROUND_LIVE_PULSE").as_deref() != Ok("1") {
        eprintln!("skipped: set OPENSURROUND_LIVE_PULSE=1");
        return;
    }
    let module = pactl(&[
        "load-module",
        "module-null-sink",
        &format!("sink_name={OUT}"),
        "rate=48000",
        "channels=2",
    ]);
    let settings = Settings {
        output_device: Some(OUT.into()),
        ..Settings::default()
    };
    let running = platform::start(&settings, None).expect("start");
    let mixer = running.mixer().expect("mixer");

    // An app that plays a click four times a second.
    let mut player = Command::new("paplay")
        .args([
            "--device=opensurround",
            "--client-name=os-clicks",
            "--raw",
            "--format=float32le",
            "--rate=48000",
            "--channels=2",
            "--latency-msec=10",
        ])
        .stdin(Stdio::piped())
        .process_group(0)
        .spawn()
        .expect("paplay");
    let mut stdin = player.stdin.take().expect("stdin");
    std::thread::spawn(move || {
        let mut n = 0usize;
        loop {
            let mut buf = Vec::with_capacity(PERIOD * 8);
            for i in 0..PERIOD {
                let v = if i < 24 { 0.8f32 } else { 0.0 };
                buf.extend_from_slice(&v.to_le_bytes());
                buf.extend_from_slice(&v.to_le_bytes());
            }
            if stdin.write_all(&buf).is_err() || n > 400 {
                break;
            }
            n += 1;
        }
    });
    let start = Instant::now();
    let index = loop {
        if let Some(s) = platform_linux::app_streams(
            platform_linux::VirtualSink::ensure(48_000)
                .expect("sink")
                .index,
        )
        .expect("streams")
        .into_iter()
        .find(|s| s.app.display_name == "os-clicks")
        {
            break s.index;
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "app never appeared"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    // Let it settle, as in normal use.
    std::thread::sleep(Duration::from_secs(2));
    assert!(mixer.rows().iter().any(|r| r.playing));

    let before = running.status();
    let mut delays = Vec::new();
    for _ in 0..3 {
        let a = record(vec![format!("--monitor-stream={index}")], 2.0);
        let b = record(vec![format!("--device={OUT}.monitor")], 2.0);
        let (a, b) = (a.join().expect("rec"), b.join().expect("rec"));
        let (oa, ob) = (onsets(&a), onsets(&b));
        // Pair each input click with the next output click.
        for x in &oa {
            if let Some(y) = ob.iter().find(|y| **y >= *x && **y < x + PERIOD / 2) {
                delays.push((y - x) as f64 * 1000.0 / RATE as f64);
            }
        }
    }
    let after = running.status();
    let xruns = after.xruns - before.xruns;
    eprintln!(
        "underruns during measurement: {xruns}, trims: {}",
        after.drift_adjustments - before.drift_adjustments
    );
    let _ = Command::new("kill")
        .args(["--", &format!("-{}", player.id())])
        .status();
    let _ = player.wait();
    running.shutdown();
    pactl(&["unload-module", &module]);
    delays.sort_by(f64::total_cmp);
    assert!(delays.len() >= 6, "clicks matched: {}", delays.len());
    let median = delays[delays.len() / 2];
    eprintln!(
        "app → output delay: median {median:.1} ms (min {:.1}, max {:.1}, {} clicks)",
        delays[0],
        delays[delays.len() - 1],
        delays.len()
    );
    assert!(median < 40.0, "delay {median:.1} ms");
    assert!(
        xruns <= 2,
        "the app ran dry {xruns} times while playing steadily"
    );
}
