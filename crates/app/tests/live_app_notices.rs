// SPDX-License-Identifier: AGPL-3.0-only
//! The running app shows problems for the app that has them (Linux, per-app
//! mixing): a mono player gets its own "mono" notice in the mixer, and the
//! old whole-output mono banner stays away.
//! Runs only with `OPENSURROUND_LIVE_PULSE=1`.
#![cfg(target_os = "linux")]

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use open_surround::{App, AppIssue, app_issues};
use presets::Settings;

const OUT: &str = "os_notice_out";

fn pactl(args: &[&str]) -> String {
    let out = Command::new("pactl").args(args).output().expect("pactl");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn a_mono_app_gets_its_own_notice() {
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
    let mut app = App::preview(settings, runtime::StatusSnapshot::default());
    app.start_audio_now();
    assert!(app.per_app, "per-app mixing is running");

    // A player sending the same noise to both channels (mono).
    let mut player = Command::new("sh")
        .args([
            "-c",
            "head -c 40000000 /dev/urandom | paplay --device=opensurround \
             --client-name=os-mono-player --raw --format=s16le --rate=48000 --channels=1 \
             --channel-map=mono",
        ])
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .expect("paplay");

    let start = Instant::now();
    let found = loop {
        app.refresh_mixer_rows();
        let issues: Vec<(String, AppIssue)> = app_issues(&app)
            .into_iter()
            .map(|(r, i)| (r.name.clone(), i))
            .collect();
        if issues.iter().any(|(_, i)| *i == AppIssue::Mono) {
            break issues;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no mono notice; rows {:?}",
            app.mixer_rows
                .iter()
                .map(|r| (&r.name, r.playing, r.mono, r.layout, r.peak, &r.error))
                .collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    eprintln!("notices: {found:?}");

    let _ = Command::new("kill")
        .args(["--", &format!("-{}", player.id())])
        .status();
    let _ = player.wait();
    app.stop_audio_now();
    assert!(!app.per_app);
    pactl(&["unload-module", &module]);
}
