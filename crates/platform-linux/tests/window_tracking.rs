// SPDX-License-Identifier: AGPL-3.0-only
//! Window tracking over a real session bus: the KWin script and the GNOME
//! extension run in fake desktops (Node), and what they send reaches the
//! tracker through D-Bus. Runs with `OPENSURROUND_LIVE_DBUS=1` under
//! `dbus-run-session`.
#![cfg(target_os = "linux")]

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use platform_linux::windows::{Desktop, OBJECT_PATH, SERVICE, Tracker, TrackerStatus};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Update bodies a desktop script sends, from its Node harness.
fn bodies(harness: &str, script: PathBuf) -> Vec<String> {
    let out = Command::new("node")
        .current_dir(dir().join("tests/desktop"))
        .arg(harness)
        .arg(script)
        .output()
        .expect("node");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).expect("json line");
            assert_eq!(v["service"], SERVICE);
            assert_eq!(v["path"], OBJECT_PATH);
            assert_eq!(v["method"], "Update");
            v["body"].as_str().expect("body").to_owned()
        })
        .collect()
}

fn send(body: &str) {
    let ok = Command::new("dbus-send")
        .args([
            "--session",
            "--print-reply",
            &format!("--dest={SERVICE}"),
            OBJECT_PATH,
            &format!("{SERVICE}.Update"),
            &format!("string:{body}"),
        ])
        .output()
        .expect("dbus-send");
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
}

fn wait_for(t: &Tracker, want: Option<&str>) {
    let start = Instant::now();
    while t.monitor_for(Some(4242), "cs2").as_deref() != want {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "never saw {want:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn scripts_reach_the_tracker_over_dbus() {
    if std::env::var("OPENSURROUND_LIVE_DBUS").as_deref() != Ok("1") {
        eprintln!("skipped: run under dbus-run-session with OPENSURROUND_LIVE_DBUS=1");
        return;
    }
    // KDE: the game moves from DP-1 to HDMI-A-1.
    let kde = Tracker::start_for(Desktop::KdeWayland, false);
    assert_eq!(kde.status(), TrackerStatus::Starting);
    let kwin = bodies("kwin-harness.js", dir().join("desktop/kwin-windows.js"));
    assert_eq!(kwin.len(), 2, "unchanged state is not resent");
    send(&kwin[0]);
    wait_for(&kde, Some("DP-1"));
    assert_eq!(kde.status(), TrackerStatus::Tracking);
    send(&kwin[1]);
    wait_for(&kde, Some("HDMI-A-1"));
    let mons = kde.monitors();
    assert_eq!(mons.len(), 2);
    assert!(mons[0].primary, "first screen is primary without kscreen");
    drop(kde);

    // GNOME: the extension's "@1" becomes a screen at 1600,0.
    let ext = std::env::temp_dir().join("opensurround-ext-test.mjs");
    std::fs::copy(dir().join("desktop/gnome/extension.js"), &ext).expect("copy");
    let gnome_bodies = bodies("gnome-harness.mjs", ext);
    assert_eq!(gnome_bodies.len(), 1);
    let start = Instant::now();
    let gnome = loop {
        // The name frees up asynchronously after the KDE tracker drops.
        let t = Tracker::start_for(Desktop::GnomeWayland, false);
        if t.status() == TrackerStatus::Starting || start.elapsed() > Duration::from_secs(3) {
            break t;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    send(&gnome_bodies[0]);
    wait_for(&gnome, Some("@1"));
    let mons = gnome.monitors();
    assert_eq!(mons[1].x, 1600);
    assert!(mons[0].primary);
}
