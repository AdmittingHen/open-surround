// SPDX-License-Identifier: AGPL-3.0-only
//! Volume changes on Linux, through the per-app mixer: a steady tone must
//! not crackle while the app volume, the output volume or the system
//! volume (the Open Surround device's volume, e.g. from the volume keys)
//! moves, and the system volume must change what comes out.
//! Runs with `OPENSURROUND_LIVE_PULSE=1`.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use open_surround::platform;
use presets::Settings;

const OUT: &str = "os_volume_out";
const RATE: usize = 48_000;

fn pactl(args: &[&str]) -> String {
    let out = Command::new("pactl").args(args).output().expect("pactl");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Records the real output (both channels, interleaved) for `secs`.
fn record(secs: f32) -> std::thread::JoinHandle<Vec<f32>> {
    std::thread::spawn(move || {
        let out = Command::new("sh")
            .args([
                "-c",
                &format!(
                    "timeout {secs} parec --device={OUT}.monitor --raw --format=float32le \
                     --channels=2 --rate=48000 --latency-msec=5"
                ),
            ])
            .output()
            .expect("parec");
        out.stdout
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect()
    })
}

/// Clicks: places where a channel's curve bends far more sharply than a
/// 440 Hz tone (or a smooth gain change) ever does.
fn clicks(s: &[f32]) -> usize {
    let mut n = 0;
    for ch in 0..2 {
        let x: Vec<f32> = s.iter().skip(ch).step_by(2).copied().collect();
        let mut last = 0usize;
        for i in 2..x.len() {
            let d2 = (x[i] - 2.0 * x[i - 1] + x[i - 2]).abs();
            if d2 > 0.02 && (n == 0 || i > last + 480) {
                n += 1;
                last = i;
            }
        }
    }
    n
}

fn rms(s: &[f32]) -> f32 {
    (s.iter().map(|v| v * v).sum::<f32>() / s.len().max(1) as f32).sqrt()
}

#[test]
fn volume_changes_are_smooth_and_the_system_volume_works() {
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
    let mut settings = Settings {
        output_device: Some(OUT.into()),
        ..Settings::default()
    };
    let running = platform::start(&settings, None).expect("start");
    let mixer = running.mixer().expect("mixer");
    pactl(&["set-sink-volume", "opensurround", "100%"]);
    pactl(&["set-sink-mute", "opensurround", "0"]);

    // An app playing a steady 440 Hz tone.
    let mut player = Command::new("paplay")
        .args([
            "--device=opensurround",
            "--client-name=os-tone",
            "--raw",
            "--format=float32le",
            "--rate=48000",
            "--channels=2",
            "--latency-msec=20",
        ])
        .stdin(Stdio::piped())
        .process_group(0)
        .spawn()
        .expect("paplay");
    let mut stdin = player.stdin.take().expect("stdin");
    std::thread::spawn(move || {
        let mut i = 0usize;
        loop {
            let mut buf = Vec::with_capacity(RATE * 8 / 10);
            for _ in 0..RATE / 10 {
                let v = 0.2 * (std::f32::consts::TAU * 440.0 * i as f32 / RATE as f32).sin();
                buf.extend_from_slice(&v.to_le_bytes());
                buf.extend_from_slice(&v.to_le_bytes());
                i += 1;
            }
            if stdin.write_all(&buf).is_err() || i > RATE * 120 {
                break;
            }
        }
    });
    let start = Instant::now();
    let id = loop {
        if let Some(r) = mixer.rows().into_iter().find(|r| r.playing) {
            break r.id;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "app never appeared"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    std::thread::sleep(Duration::from_secs(2));

    let phase = |name: &str, change: &mut dyn FnMut(usize)| -> (usize, f32) {
        let before = running.status();
        let rec = record(2.2);
        let t = Instant::now();
        let mut k = 0;
        while t.elapsed() < Duration::from_millis(1800) {
            change(k);
            k += 1;
            std::thread::sleep(Duration::from_millis(40));
        }
        let s = rec.join().expect("rec");
        // The first bit may hold the end of the previous phase, and the
        // recorder's last moments are cut off when it is stopped.
        let s =
            &s[s.len().min(RATE / 5)..s.len().saturating_sub(RATE / 5).max(s.len().min(RATE / 5))];
        if let Ok(dir) = std::env::var("OPENSURROUND_DUMP") {
            let bytes: Vec<u8> = s.iter().flat_map(|v| v.to_le_bytes()).collect();
            let _ = std::fs::write(format!("{dir}/{}.raw", name.replace(' ', "_")), bytes);
        }
        let (c, level) = (clicks(s), rms(s));
        let after = running.status();
        eprintln!(
            "{name}: {c} clicks, level {level:.4}, {} frames, {} underruns, {} skips",
            s.len() / 2,
            after.xruns - before.xruns,
            after.drift_adjustments - before.drift_adjustments
        );
        (c, level)
    };

    let (steady, full) = phase("steady", &mut |_| {});
    let (app_vol, _) = phase("app volume", &mut |k| {
        let mut s = settings.clone();
        s.app_mix.entry(id.clone()).or_default().volume = [1.0, 0.5, 0.8, 0.3][k % 4];
        mixer.apply(&s);
    });
    let (out_gain, _) = phase("output volume", &mut |k| {
        settings.global.output_gain_db = [0.0, -6.0, -2.0, -10.0][k % 4];
        mixer.apply(&settings);
    });
    settings.global.output_gain_db = 0.0;
    mixer.apply(&settings);
    std::thread::sleep(Duration::from_millis(500));
    let (_, reference) = phase("system volume 100%", &mut |_| {});
    let (sys_vol, _) = phase("system volume", &mut |k| {
        pactl(&[
            "set-sink-volume",
            "opensurround",
            ["100%", "70%", "85%", "50%"][k % 4],
        ]);
    });
    pactl(&["set-sink-volume", "opensurround", "50%"]);
    std::thread::sleep(Duration::from_millis(500));
    let (_, half) = phase("system volume 50%", &mut |_| {});
    pactl(&["set-sink-mute", "opensurround", "1"]);
    std::thread::sleep(Duration::from_millis(500));
    let (_, muted) = phase("system muted", &mut |_| {});
    pactl(&["set-sink-mute", "opensurround", "0"]);
    pactl(&["set-sink-volume", "opensurround", "100%"]);

    let _ = Command::new("kill")
        .args(["--", &format!("-{}", player.id())])
        .status();
    let _ = player.wait();
    running.shutdown();
    pactl(&["unload-module", &module]);

    assert!(full > 0.01, "no tone came out ({full})");
    assert_eq!(steady, 0, "clicks with nothing changing");
    assert_eq!(app_vol, 0, "clicks while the app volume changed");
    assert_eq!(out_gain, 0, "clicks while the output volume changed");
    assert_eq!(sys_vol, 0, "clicks while the system volume changed");
    // 50 % on the volume scale is 1/8 the amplitude (cubic), about −18 dB.
    let db = 20.0 * (half / reference).log10();
    assert!(
        (-19.0..-17.0).contains(&db),
        "system volume 50 %: {db:.1} dB"
    );
    assert!(muted < reference * 0.01, "muted output: {muted}");
}
