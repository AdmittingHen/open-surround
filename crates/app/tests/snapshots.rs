// SPDX-License-Identifier: AGPL-3.0-only
//! Headless UI tests (plan section 19.2, `ui-snapshots.yml`).
//!
//! Renders every screen and banner state with the CPU renderer and writes PNGs
//! to `target/ui-snapshots/`, which CI uploads as an artifact for review.

use std::path::PathBuf;

use iced::{Settings, Size, Theme};
use iced_test::Simulator;
use layout_detect::Layout;
use open_surround::{App, EngineStatus, Message, Screen};

const SIZE: Size = Size::new(1100.0, 700.0);

fn out_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-snapshots");
    std::fs::create_dir_all(&dir).expect("create snapshot dir");
    dir
}

/// Render `app` and write `<name>-<renderer>.png`, replacing any old file.
fn capture(app: &App, name: &str) {
    let dir = out_dir();
    for entry in std::fs::read_dir(&dir).expect("read dir").flatten() {
        let file = entry.file_name();
        if file.to_string_lossy().starts_with(&format!("{name}-")) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let mut ui = Simulator::with_size(Settings::default(), SIZE, app.view());
    let snapshot = ui.snapshot(&Theme::Dark).expect("render snapshot");
    assert!(
        snapshot
            .matches_image(dir.join(format!("{name}.png")))
            .expect("write png"),
        "a freshly written snapshot must match itself"
    );
}

#[test]
fn every_screen_renders() {
    for screen in Screen::ALL {
        let app = App {
            screen,
            ..App::default()
        };
        capture(
            &app,
            &format!("screen-{}", screen.label().to_lowercase().replace(' ', "-")),
        );
    }
}

#[test]
fn home_with_detected_layout() {
    let app = App {
        status: EngineStatus {
            device_connected: true,
            layout: Some(Layout::Atmos714),
            ..EngineStatus::default()
        },
        ..App::default()
    };
    capture(&app, "home-714");
}

#[test]
fn mono_banner() {
    let app = App {
        status: EngineStatus {
            device_connected: true,
            layout: Some(Layout::Stereo),
            mono: true,
            ..EngineStatus::default()
        },
        ..App::default()
    };
    capture(&app, "banner-mono");
    let mut ui = Simulator::with_size(Settings::default(), SIZE, app.view());
    assert!(ui.find("Mono audio isn't supported.").is_ok());
}

#[test]
fn nonstandard_banner_and_buttons() {
    let mut app = App {
        status: EngineStatus {
            device_connected: true,
            layout: Some(Layout::Quad40),
            nonstandard: true,
            ..EngineStatus::default()
        },
        ..App::default()
    };
    capture(&app, "banner-nonstandard");

    let messages: Vec<Message> = {
        let mut ui = Simulator::with_size(Settings::default(), SIZE, app.view());
        ui.click("Stop until format changes")
            .expect("button exists");
        ui.into_messages().collect()
    };
    for m in messages {
        app.update(m);
    }
    assert!(app.stopped_until_format_change);
    assert!(app.nonstandard_dismissed);
}

#[test]
fn sidebar_navigation() {
    let mut app = App::default();
    let messages: Vec<Message> = {
        let mut ui = Simulator::with_size(Settings::default(), SIZE, app.view());
        ui.click("Auto mode").expect("nav button exists");
        ui.into_messages().collect()
    };
    for m in messages {
        app.update(m);
    }
    assert_eq!(app.screen, Screen::AutoMode);
}
