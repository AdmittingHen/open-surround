// SPDX-License-Identifier: AGPL-3.0-only
//! When an app's stream ends, its capture must end too. PipeWire would
//! otherwise move the recording to the default source (a microphone) and
//! the mic would play through the speakers: a feedback screech.
//! Runs with `OPENSURROUND_LIVE_PULSE=1`.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dsp_core::DEVICE_CHANNELS;
use platform_linux::appcapture::AppCapture;
use platform_linux::{VirtualSink, app_streams};

fn pactl(args: &[&str]) -> String {
    let out = Command::new("pactl").args(args).output().expect("pactl");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn capture_ends_with_the_stream_and_never_records_the_mic() {
    if std::env::var("OPENSURROUND_LIVE_PULSE").as_deref() != Ok("1") {
        eprintln!("skipped: set OPENSURROUND_LIVE_PULSE=1");
        return;
    }
    // A loud "microphone": a sine into a null sink, its monitor as the
    // default source.
    let module = pactl(&[
        "load-module",
        "module-null-sink",
        "sink_name=os_fake_mic",
        "rate=48000",
        "channels=2",
    ]);
    let old_source = pactl(&["get-default-source"]);
    pactl(&["set-default-source", "os_fake_mic.monitor"]);
    let mut mic = Command::new("paplay")
        .args([
            "--device=os_fake_mic",
            "--raw",
            "--format=s16le",
            "--rate=48000",
            "--channels=2",
        ])
        .stdin(Stdio::piped())
        .process_group(0)
        .spawn()
        .expect("paplay");
    let mut stdin = mic.stdin.take().expect("stdin");
    std::thread::spawn(move || {
        let mut i = 0u64;
        loop {
            let mut buf = Vec::with_capacity(4800 * 4);
            for _ in 0..4800 {
                let v = ((i as f32 * 0.1).sin() * 16000.0) as i16;
                buf.extend_from_slice(&v.to_le_bytes());
                buf.extend_from_slice(&v.to_le_bytes());
                i += 1;
            }
            if stdin.write_all(&buf).is_err() {
                break;
            }
        }
    });

    // A short sound (0.5 s of quiet noise) to Open Surround.
    let sink = VirtualSink::ensure(48_000).expect("sink");
    let mut beep = Command::new("sh")
        .args(["-c", "head -c 48000 /dev/zero | paplay --device=opensurround --client-name=os-beep --raw --format=s16le --rate=48000 --channels=1"])
        .process_group(0)
        .spawn()
        .expect("beep");
    let start = Instant::now();
    let index = loop {
        if let Some(s) = app_streams(sink.index)
            .expect("streams")
            .into_iter()
            .find(|s| s.app.display_name == "os-beep")
        {
            break s.index;
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "beep never appeared"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let (mut cap, mut ring) = AppCapture::start(index, 48_000, 256).expect("capture");
    let _ = beep.wait();
    // The capture should end soon after the stream does.
    let start = Instant::now();
    while cap.alive() && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let ended = !cap.alive();
    std::thread::sleep(Duration::from_millis(500));
    let mut peak = 0.0f32;
    while let Ok(v) = ring.pop() {
        peak = peak.max(v.abs());
    }
    assert_eq!(ring.slots() % DEVICE_CHANNELS, 0);
    drop(cap);
    let _ = Command::new("kill")
        .args(["--", &format!("-{}", mic.id())])
        .status();
    let _ = mic.wait();
    pactl(&["set-default-source", &old_source]);
    pactl(&["unload-module", &module]);
    assert!(ended, "capture still running after its stream ended");
    // The beep is silence; anything loud is the microphone.
    assert!(
        peak < 0.05,
        "the microphone leaked into the app capture: peak {peak}"
    );
}
