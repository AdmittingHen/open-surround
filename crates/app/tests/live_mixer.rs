// SPDX-License-Identifier: AGPL-3.0-only
//! The app's per-app mixer end to end on Linux: an app plays to Open
//! Surround, shows up in the mixer, reaches the real output, and its saved
//! volume takes effect. Runs only with `OPENSURROUND_LIVE_PULSE=1`.
#![cfg(target_os = "linux")]

use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use open_surround::platform;
use presets::Settings;
use presets::mix::{AppMix, MonitorChoice, MonitorPos};

const OUT: &str = "os_app_out";

fn pactl(args: &[&str]) -> String {
    let out = Command::new("pactl").args(args).output().expect("pactl");
    assert!(out.status.success(), "pactl {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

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

/// Mean square of the left and right channels.
fn lr_energy(secs: f32) -> (f64, f64) {
    let rec = Command::new("sh")
        .args([
            "-c",
            &format!("timeout {secs} parec --device={OUT}.monitor --raw --format=s16le --channels=2 --rate=48000"),
        ])
        .output()
        .expect("parec");
    let s: Vec<f64> = rec
        .stdout
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| f64::from(i16::from_le_bytes(*b)))
        .collect();
    let n = (s.len() / 2).max(1) as f64;
    let l = s.iter().step_by(2).map(|v| v * v).sum::<f64>() / n;
    let r = s.iter().skip(1).step_by(2).map(|v| v * v).sum::<f64>() / n;
    (l, r)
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
fn an_app_shows_up_in_the_mixer_and_follows_its_volume() {
    if std::env::var("OPENSURROUND_LIVE_PULSE").as_deref() != Ok("1") {
        eprintln!("skipped: set OPENSURROUND_LIVE_PULSE=1 with PulseAudio running");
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
    let running = platform::start(&settings, None).expect("start audio");
    let mixer = running.mixer().expect("Linux runs the per-app mixer");

    // Nothing else may be playing to Open Surround (all test players are
    // paplay, so they would share one mixer row).
    let sink = platform_linux::VirtualSink::ensure(48_000).expect("sink");
    let start = Instant::now();
    while !platform_linux::app_streams(sink.index)
        .expect("streams")
        .is_empty()
    {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "stray streams playing"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut player = app("os-mixer-app");
    let start = Instant::now();
    let row = loop {
        if let Some(r) = mixer.rows().into_iter().find(|r| r.playing) {
            break r;
        }
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "app never appeared"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    std::thread::sleep(Duration::from_millis(1200));
    let loud = out_energy(1.0);
    assert!(loud > 1e5, "app reaches the real output: {loud}");
    assert!(mixer.rows()[0].peak > 0.0, "app metered");

    // Put the app on a screen to the right: it sounds from the right.
    let pos = |id: &str, x: f32| MonitorPos {
        id: id.into(),
        name: id.into(),
        x,
        y: 0.0,
        width: 1920.0,
        height: 1080.0,
        around: None,
        diagonal_in: presets::mix::DEFAULT_DIAGONAL_IN,
    };
    settings.monitors.monitors = vec![pos("front", 0.0), pos("right", 1920.0)];
    settings.monitors.front = Some("front".into());
    settings.app_mix.insert(
        row.id.clone(),
        AppMix {
            monitor: MonitorChoice::Monitor("right".into()),
            ..AppMix::default()
        },
    );
    mixer.apply(&settings);
    let start = Instant::now();
    while mixer.rows()[0].screen.as_deref() != Some("right") {
        assert!(start.elapsed() < Duration::from_secs(3), "never placed");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(800));
    let (l, r) = lr_energy(1.0);
    assert!(
        r > 2.0 * l,
        "right screen sounds from the right: L {l:.3e} R {r:.3e}"
    );
    eprintln!("placed right: L {l:.3e} R {r:.3e}");

    settings.app_mix.insert(
        row.id.clone(),
        AppMix {
            volume: 0.0,
            ..AppMix::default()
        },
    );
    mixer.apply(&settings);
    std::thread::sleep(Duration::from_millis(800));
    let quiet = out_energy(1.0);
    assert!(
        quiet < loud / 100.0,
        "volume 0 silences it: {loud} → {quiet}"
    );

    // After the app stops it stays in the list as not playing.
    // The whole pipeline (sh, head, paplay) is one process group.
    let _ = Command::new("kill")
        .args(["--", &format!("-{}", player.id())])
        .status();
    let _ = player.wait();
    let start = Instant::now();
    while mixer.rows().iter().any(|r| r.playing) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "stream never ended"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(mixer.rows().len(), 1);
    running.shutdown();
    pactl(&["unload-module", &module]);
    eprintln!("mixer: loud {loud:.3e}, at volume 0 {quiet:.3e}");
}
