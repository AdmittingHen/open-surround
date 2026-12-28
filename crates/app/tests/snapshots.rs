// SPDX-License-Identifier: AGPL-3.0-only
//! Headless UI tests (plan section 19.2, `ui-snapshots`).
//!
//! Renders every screen and banner with realistic state and writes PNGs to
//! `target/ui-snapshots/`, which CI publishes for review on every OS.

use std::path::PathBuf;

use automode::PlayingApp;
use eq::{Band, BandType, ParametricEq};
use iced::{Settings as IcedSettings, Size, Theme};
use iced_test::Simulator;
use layout_detect::{Channel, ChannelSet, Layout};
use open_surround::fields::GlobalField;
use open_surround::mixer::MixerRow;
use open_surround::{App, Message, Screen};
use presets::mix::ProfileChoice;
use presets::{NamedEq, PresetData, PresetFile, Settings};
use runtime::StatusSnapshot;

const SIZE: Size = Size::new(1100.0, 720.0);

fn out_dir() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-snapshots");
    std::fs::create_dir_all(&dir).expect("create snapshot dir");
    dir
}

/// Render `app` and write `<name>-<renderer>.png`, replacing any old file.
fn capture(app: &App, name: &str) {
    let dir = out_dir();
    for entry in std::fs::read_dir(&dir).expect("read dir").flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(&format!("{name}-"))
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let mut ui = Simulator::with_size(IcedSettings::default(), SIZE, app.view());
    let snapshot = ui.snapshot(&Theme::Dark).expect("render snapshot");
    assert!(
        snapshot
            .matches_image(dir.join(format!("{name}.png")))
            .expect("write png"),
        "a freshly written snapshot must match itself"
    );
}

fn live_status() -> StatusSnapshot {
    let mut in_peak = [0.0; 12];
    for (i, p) in in_peak.iter_mut().enumerate() {
        *p = 0.05 + 0.06 * i as f32;
    }
    StatusSnapshot {
        running: true,
        layout: Some(Layout::Atmos714),
        active: ChannelSet::of(&Channel::ALL),
        in_peak,
        out_peak: vec![0.6, 0.55],
        dyn_gain_db: vec![-2.5, 1.2, 0.0],
        blocks: 12_000,
        latency_ms: 9.4,
        sample_rate: 48_000,
        limiter_db: -0.4,
        enabled: true,
        backend: "PulseAudio protocol → Speakers".into(),
        ..StatusSnapshot::default()
    }
}

fn rich_app() -> App {
    let mut s = Settings::default();
    s.eq_slots.push(NamedEq {
        name: "Warm V-shape".into(),
        eq: ParametricEq {
            preamp_db: -4.0,
            bands: vec![
                Band::new(BandType::LowShelf, 105.0, 4.0, 0.7),
                Band::new(BandType::Peak, 3200.0, -2.5, 1.4),
                Band::new(BandType::HighShelf, 10_000.0, 3.0, 0.7),
            ],
        },
    });
    s.active_eq_slot = Some(1);
    s.headphone_correction = Some(NamedEq {
        name: "Sennheiser HD 600".into(),
        eq: ParametricEq {
            preamp_db: -6.2,
            bands: vec![Band::new(BandType::Peak, 2000.0, 2.0, 1.0); 10],
        },
    });
    s.auto.overrides.push(automode::AppOverride {
        app: "firefox".into(),
        category: automode::Category::Movie,
    });
    let mut app = App::preview(s, live_status());
    app.eq_selected = 1;
    app.rename_buffer = "Warm V-shape".into();
    let playing = vec![
        PlayingApp {
            // Process names differ per OS; the Steam library path matches
            // everywhere (macOS has no native CS2 entry).
            id: if cfg!(windows) { "cs2.exe" } else { "cs2" }.into(),
            display_name: "Counter-Strike 2".into(),
            path: Some("/games/steamapps/common/Counter-Strike Global Offensive/cs2".into()),
            active: true,
        },
        PlayingApp {
            id: "spotify".into(),
            display_name: "Spotify".into(),
            path: None,
            active: false,
        },
    ];
    let _ = app.update(Message::AppsPolled(playing));
    app.mixer_rows = vec![
        MixerRow {
            id: if cfg!(windows) { "cs2.exe" } else { "cs2" }.into(),
            name: "Counter-Strike 2".into(),
            playing: true,
            peak: 0.5,
            layout: Some(Layout::Surround71),
            profile: "Game".into(),
            screen: Some("DP-2".into()),
            ..MixerRow::default()
        },
        MixerRow {
            id: "spotify".into(),
            name: "Spotify".into(),
            playing: false,
            peak: 0.0,
            layout: None,
            profile: "Music".into(),
            screen: None,
            ..MixerRow::default()
        },
    ];
    app.detected = vec![
        screen("DP-1", "Dell U2720Q (DP-1)", 0.0, 0.0, 2560.0, 1440.0, true),
        screen(
            "DP-2",
            "LG 27GL850 (DP-2)",
            2560.0,
            180.0,
            1920.0,
            1080.0,
            false,
        ),
        screen(
            "HDMI-A-1",
            "Portrait (HDMI-A-1)",
            -1080.0,
            -200.0,
            1080.0,
            1920.0,
            false,
        ),
    ];
    assert!(open_surround::platform::merge_screens(
        &mut app.settings.monitors,
        &app.detected
    ));
    app.window_status = open_surround::platform::WindowStatus::Tracking;
    app.monitor_selected = Some("DP-2".into());
    let _ = app.update(Message::MixVolume("spotify".into(), 0.4));
    let _ = app.update(Message::MixPassthrough("spotify".into(), true));
    app
}

fn screen(
    id: &str,
    name: &str,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    primary: bool,
) -> open_surround::platform::DetectedScreen {
    open_surround::platform::DetectedScreen {
        id: id.into(),
        name: name.into(),
        x,
        y,
        width,
        height,
        primary,
    }
}

#[test]
fn screens_arrangement() {
    use open_surround::platform::{WindowStatus, merge_screens};
    let mut app = rich_app();
    assert_eq!(
        app.settings.monitors.front.as_deref(),
        Some("DP-1"),
        "primary is front"
    );
    assert_eq!(app.settings.monitors.monitors.len(), 3);

    // Drag the side screen; a re-detect keeps the user's position.
    let _ = app.update(Message::MonitorMoved("DP-2".into(), 2600.4, 0.0));
    let detected = app.detected.clone();
    assert!(!merge_screens(&mut app.settings.monitors, &detected));
    let dp2 = app
        .settings
        .monitors
        .monitors
        .iter()
        .find(|m| m.id == "DP-2")
        .expect("DP-2");
    assert_eq!((dp2.x, dp2.y), (2600.0, 0.0));
    let p = app
        .settings
        .monitors
        .placement_for("DP-2")
        .expect("side screen placed");
    assert!(p.azimuth_deg < -20.0, "right of front: {p:?}");
    let up = app
        .settings
        .monitors
        .placement_for("HDMI-A-1")
        .expect("left screen placed");
    assert!(up.azimuth_deg > 20.0, "left of front: {up:?}");

    // Manual screens can be added, resized and removed.
    let _ = app.update(Message::MonitorAdd);
    let id = app.monitor_selected.clone().expect("selected");
    let _ = app.update(Message::MonitorSize(id.clone(), 3840.0, 2160.0));
    let _ = app.update(Message::MixMonitor(
        "spotify".into(),
        presets::mix::MonitorChoice::Monitor(id.clone()),
    ));
    let _ = app.update(Message::MonitorRemove(id));
    assert_eq!(app.settings.monitors.monitors.len(), 3);
    assert_eq!(
        app.settings.app_mix("spotify").monitor,
        presets::mix::MonitorChoice::Auto,
        "apps on a removed screen go back to following their window"
    );
    let _ = app.update(Message::MonitorFront("DP-2".into()));
    assert!(
        app.settings.monitors.placement_for("DP-2").is_none(),
        "front = full surround"
    );
    let _ = app.update(Message::MonitorsReset);
    assert_eq!(app.settings.monitors.front.as_deref(), Some("DP-1"));

    app.screen = Screen::Screens;
    for (status, name) in [
        (WindowStatus::NeedsRelogin, "screen-screens-gnome-relogin"),
        (WindowStatus::ManualOnly, "screen-screens-x11"),
    ] {
        app.window_status = status;
        capture(&app, name);
    }
}

#[test]
fn mixer_and_profiles_update_settings() {
    let mut app = rich_app();
    let mix = app.settings.app_mix("spotify");
    assert!((mix.volume - 0.4).abs() < 1e-6 && mix.passthrough);
    let _ = app.update(Message::MixVolume("spotify".into(), 3.0));
    assert!(
        (app.settings.app_mix("spotify").volume - 1.0).abs() < 1e-6,
        "no boost"
    );

    // New profile, renamed; references follow the rename.
    let _ = app.update(Message::ProfileNew);
    assert_eq!(app.settings.profiles.len(), 4);
    assert_eq!(app.profile_selected, 3);
    let _ = app.update(Message::MixProfile(
        "spotify".into(),
        ProfileChoice::Named("New profile".into()),
    ));
    let _ = app.update(Message::CategoryProfile(
        automode::Category::Music,
        "New profile".into(),
    ));
    let _ = app.update(Message::ProfileRenameInput("Late night".into()));
    let _ = app.update(Message::ProfileRename);
    assert_eq!(app.settings.profiles[3].name, "Late night");
    assert_eq!(
        app.settings.app_mix("spotify").profile,
        ProfileChoice::Named("Late night".into())
    );
    assert_eq!(app.settings.category_profiles.music, "Late night");
    // Renaming to a taken name keeps names unique.
    let _ = app.update(Message::ProfileRenameInput("Game".into()));
    let _ = app.update(Message::ProfileRename);
    assert_eq!(app.settings.profiles[3].name, "Game 2");

    // Editing a profile's sliders leaves the main settings alone.
    let main = app.settings.global;
    let _ = app.update(Message::ProfileEditSliders);
    assert_eq!(app.screen, Screen::Surround);
    assert_eq!(app.editing.as_deref(), Some("Game 2"));
    let _ = app.update(Message::Global(GlobalField::RoomMix, 0.9));
    assert_eq!(app.settings.global, main);
    assert!((app.settings.profiles[3].global.room_mix - 0.9).abs() < 1e-6);
    capture(&app, "screen-surround-editing-profile");

    let _ = app.update(Message::ProfileDelete);
    assert_eq!(app.settings.profiles.len(), 3);
    assert_eq!(app.editing, None);
}

#[test]
fn mixer_note_when_unavailable() {
    let mut app = rich_app();
    app.screen = Screen::Mixer;
    app.mixer_note = Some(open_surround::platform::mixer_unavailable(&app.settings));
    capture(&app, "screen-mixer-unavailable");
}

#[test]
fn every_screen_renders() {
    for screen in Screen::ALL {
        let mut app = rich_app();
        app.screen = screen;
        capture(
            &app,
            &format!("screen-{}", screen.label().to_lowercase().replace(' ', "-")),
        );
    }
}

#[test]
fn surround_follows_detected_layout() {
    let mut app = rich_app();
    app.screen = Screen::Surround;
    assert_eq!(app.surround_layout(), Layout::Atmos714);
    let mut ui = Simulator::with_size(IcedSettings::default(), SIZE, app.view());
    assert!(
        ui.find("Height elevation").is_ok(),
        "7.1.4 shows height sliders"
    );

    let mut stereo = App::preview(
        Settings::default(),
        StatusSnapshot {
            layout: Some(Layout::Stereo),
            ..live_status()
        },
    );
    stereo.screen = Screen::Surround;
    let mut ui = Simulator::with_size(IcedSettings::default(), SIZE, stereo.view());
    assert!(
        ui.find("Center extraction").is_ok(),
        "stereo shows upmix sliders"
    );
    capture(&stereo, "surround-stereo");
}

#[test]
fn banners_render() {
    let mut app = App::preview(
        Settings::default(),
        StatusSnapshot {
            mono: true,
            ..live_status()
        },
    );
    capture(&app, "banner-mono");
    {
        let mut ui = Simulator::with_size(IcedSettings::default(), SIZE, app.view());
        assert!(ui.find("Mono audio isn't supported.").is_ok());
    }

    app.status = StatusSnapshot {
        nonstandard: true,
        layout: Some(Layout::Quad40),
        ..live_status()
    };
    capture(&app, "banner-nonstandard");

    app.status = live_status();
    app.import_preview = Some(PresetFile::new(
        "Club bass",
        PresetData::EqSlot(ParametricEq::default()),
    ));
    capture(&app, "banner-import");
}

#[test]
fn clicking_through_the_ui_updates_state() {
    let mut app = rich_app();
    for (label, check) in [
        ("Auto mode", Screen::AutoMode),
        ("EQ", Screen::Eq),
        ("Device", Screen::Device),
    ] {
        let messages: Vec<Message> = {
            let mut ui = Simulator::with_size(IcedSettings::default(), SIZE, app.view());
            ui.click(label).expect("nav button exists");
            ui.into_messages().collect()
        };
        for m in messages {
            let _ = app.update(m);
        }
        assert_eq!(app.screen, check);
    }

    // EQ: add a band and a new slot.
    let before = app.settings.eq_slots[1].eq.bands.len();
    let _ = app.update(Message::BandAdd);
    assert_eq!(app.settings.eq_slots[1].eq.bands.len(), before + 1);
    let _ = app.update(Message::EqNew);
    assert_eq!(app.settings.eq_slots.len(), 3);
    assert_eq!(app.eq_selected, 2);

    // Auto mode picked Game for cs2 (Spotify is paused).
    assert_eq!(app.active_preset, Some(eq::PresetKind::Game));
    let _ = app.update(Message::AutoEnabled(false));
    assert_eq!(app.active_preset, None, "manual preset defaults to off");
}

#[test]
fn import_preview_then_confirm() {
    let mut app = rich_app();
    let slots = app.settings.eq_slots.len();
    app.import_preview = Some(PresetFile::new(
        "Imported",
        PresetData::EqSlot(ParametricEq {
            preamp_db: -1.0,
            bands: vec![Band::new(BandType::Peak, 500.0, 2.0, 1.0)],
        }),
    ));
    let _ = app.update(Message::ImportConfirm);
    assert_eq!(app.settings.eq_slots.len(), slots + 1);
    assert_eq!(app.settings.eq_slots.last().unwrap().name, "Imported");
    assert!(app.import_preview.is_none());
}

#[test]
fn device_screen_per_os() {
    use open_surround::platform::{Os, VirtualDevice};
    use presets::WindowsMode;

    let mut app = rich_app();
    let _ = app.update(Message::Navigate(Screen::Device));

    // Windows, Standard mode, VB-Cable set to 7.1.
    app.os = Os::Windows;
    app.virtual_device = VirtualDevice {
        name: "CABLE Input (VB-Audio Virtual Cable)".into(),
        found: true,
        channels: 8,
        max_channels: 8,
        product: Some("VB-Audio Virtual Cable".into()),
        product_url: Some("https://vb-audio.com/Cable/".into()),
    };
    app.cables = vec![
        "CABLE Input (VB-Audio Virtual Cable)".into(),
        "Speakers (Realtek(R) Audio)".into(),
    ];
    capture(&app, "device-windows-cable");

    // Windows, cable still at stereo: shows how to unlock surround.
    app.virtual_device.channels = 2;
    capture(&app, "device-windows-cable-stereo");

    // Windows, nothing installed yet.
    app.virtual_device = VirtualDevice {
        name: "No virtual cable found".into(),
        found: false,
        channels: 0,
        max_channels: 8,
        product: None,
        product_url: None,
    };
    app.cables.clear();
    capture(&app, "device-windows-no-cable");

    // Windows, Direct mode: on for the headphones, off for the speakers.
    app.settings.windows_mode = WindowsMode::Direct;
    app.direct_endpoints = vec![
        open_surround::platform::DirectEndpoint {
            id: "{1}".into(),
            name: "Headphones (USB Audio)".into(),
            active: true,
            attached: true,
        },
        open_surround::platform::DirectEndpoint {
            id: "{2}".into(),
            name: "Speakers (Realtek(R) Audio)".into(),
            active: true,
            attached: false,
        },
    ];
    capture(&app, "device-windows-direct");

    // macOS with the driver installed.
    app.settings.windows_mode = WindowsMode::Standard;
    app.os = Os::MacOs;
    app.virtual_device = VirtualDevice {
        name: "Open Surround".into(),
        found: true,
        channels: 12,
        max_channels: 12,
        product: None,
        product_url: None,
    };
    capture(&app, "device-macos");
}

/// Hovering a slider shows what each direction does to the sound.
#[test]
fn hovering_a_slider_explains_it() {
    let mut app = rich_app();
    app.screen = Screen::Surround;
    let dir = out_dir();
    let mut ui = Simulator::with_size(IcedSettings::default(), SIZE, app.view());
    let label = ui.find("Room size").expect("Room size slider").bounds();
    // Over the slider, to the right of its label.
    let p = iced::Point::new(label.x + label.width + 200.0, label.center_y());
    ui.point_at(p);
    let _ = ui.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
        position: p,
    })]);
    let snapshot = ui.snapshot(&Theme::Dark).expect("render snapshot");
    for f in std::fs::read_dir(&dir).expect("read dir").flatten() {
        if f.file_name()
            .to_string_lossy()
            .starts_with("slider-tooltip")
        {
            let _ = std::fs::remove_file(f.path());
        }
    }
    assert!(
        snapshot
            .matches_image(dir.join("slider-tooltip.png"))
            .expect("write png")
    );
}

/// Problems are shown for the app that has them; pass-through apps get no
/// mono error, but a hint when they play stereo or more.
#[test]
fn per_app_notices() {
    use open_surround::{AppIssue, app_issues};
    let mut app = rich_app();
    app.per_app = true;
    let row = |id: &str, name: &str| MixerRow {
        id: id.into(),
        name: name.into(),
        playing: true,
        peak: 0.4,
        layout: Some(Layout::Stereo),
        profile: "Music".into(),
        ..MixerRow::default()
    };
    app.mixer_rows = vec![
        MixerRow {
            mono: true,
            ..row("podcast", "Podcasts")
        },
        MixerRow {
            mono: true,
            ..row("voip", "Voice chat")
        },
        row("spotify", "Spotify"),
        MixerRow {
            nonstandard: true,
            layout: Some(Layout::Surround51),
            ..row("game", "Racing game")
        },
        MixerRow {
            error: Some("could not capture stream 42: parec not found".into()),
            playing: false,
            ..row("broken", "Broken app")
        },
    ];
    // Spotify is on pass-through (set by rich_app); so is the voice chat.
    let _ = app.update(Message::MixPassthrough("voip".into(), true));
    // The whole-output mono flag must not show a generic banner.
    app.status.mono = true;
    let issues: Vec<(String, AppIssue)> = app_issues(&app)
        .into_iter()
        .map(|(r, i)| (r.id.clone(), i))
        .collect();
    assert_eq!(
        issues,
        vec![
            ("podcast".into(), AppIssue::Mono),
            ("spotify".into(), AppIssue::PassthroughImprovable),
            ("game".into(), AppIssue::Nonstandard),
            ("broken".into(), AppIssue::CaptureFailed),
        ],
        "voice chat: mono on pass-through, nothing to say"
    );
    app.screen = Screen::Mixer;
    capture(&app, "per-app-notices");

    let _ = app.update(Message::DismissAppIssue(
        "game".into(),
        AppIssue::Nonstandard,
    ));
    assert!(
        app.dismissed_issues
            .contains(&("game".to_owned(), AppIssue::Nonstandard))
    );
    let _ = app.update(Message::MixPassthrough("spotify".into(), false));
    assert!(!app.settings.app_mix("spotify").passthrough);
    assert!(
        !app_issues(&app).iter().any(|(r, _)| r.id == "spotify"),
        "processed stereo: no notice"
    );

    // Outside per-app mixing, the whole-output banner is used.
    app.per_app = false;
    assert!(app_issues(&app).is_empty());
}

/// Screens dragged around you: behind, beside, farther away.
#[test]
fn screens_around_you() {
    let mut app = rich_app();
    app.screen = Screen::Screens;
    // The left portrait screen beside you, the side screen behind-right
    // and farther away; the front screen only moves in distance.
    let _ = app.update(Message::MonitorAround("HDMI-A-1".into(), 92.4, 0.62));
    let _ = app.update(Message::MonitorAround("DP-2".into(), -135.0, 1.4));
    let _ = app.update(Message::MonitorAround("DP-1".into(), 40.0, 0.8));
    let _ = app.update(Message::MonitorDiagonal("DP-2".into(), 32.0));
    let l = &app.settings.monitors;
    let a = |id: &str| l.around_of(id).expect("placed");
    assert_eq!(a("DP-1").azimuth_deg, 0.0, "front stays straight ahead");
    assert!((a("DP-1").distance_m - 0.8).abs() < 1e-6);
    assert_eq!(a("HDMI-A-1").azimuth_deg, 92.0, "whole degrees");
    assert!((a("HDMI-A-1").distance_m - 0.6).abs() < 1e-6, "5 cm steps");
    let behind = l.placement_for("DP-2").expect("placed");
    assert!((behind.azimuth_deg + 135.0).abs() < 1e-3);
    assert!(behind.level < 1.0, "farther than the front screen");
    let lvl = |app: &App| {
        app.settings
            .monitors
            .placement_for("DP-2")
            .expect("placed")
            .level
    };
    let natural = lvl(&app);
    let _ = app.update(Message::MonitorDistanceLoss(0.5));
    assert!(lvl(&app) > natural && lvl(&app) < 1.0, "half the loss");
    let _ = app.update(Message::MonitorDistanceLossEnabled(false));
    assert_eq!(lvl(&app), 1.0, "loss off");
    let _ = app.update(Message::MonitorDistanceLossEnabled(true));
    let _ = app.update(Message::MonitorDistanceLoss(1.0));
    app.monitor_selected = Some("DP-2".into());
    capture(&app, "screen-screens-around");
    // The whole page, to see the circle.
    {
        let mut ui = Simulator::with_size(
            IcedSettings::default(),
            iced::Size::new(SIZE.width, 2400.0),
            app.view(),
        );
        let snap = ui.snapshot(&Theme::Dark).expect("render");
        assert!(
            snap.matches_image(out_dir().join("screen-screens-around-full.png"))
                .expect("png")
        );
    }

    let _ = app.update(Message::MonitorAroundClear(Some("DP-2".into())));
    assert!(
        app.settings
            .monitors
            .monitors
            .iter()
            .any(|m| m.id == "DP-2" && m.around.is_none())
    );
    let _ = app.update(Message::MonitorAroundClear(None));
    assert!(
        app.settings
            .monitors
            .monitors
            .iter()
            .all(|m| m.around.is_none())
    );
}

/// Mono on a side screen is placed there (no notice); each app has its own
/// bypass switches.
#[test]
fn mono_on_a_screen_and_bypass_switches() {
    use open_surround::{AppIssue, BypassPart, app_issues};
    let mut app = rich_app();
    app.per_app = true;
    let mono = |screen: Option<&str>| MixerRow {
        id: "radio".into(),
        name: "Radio".into(),
        playing: true,
        peak: 0.3,
        layout: Some(Layout::Stereo),
        mono: true,
        screen: screen.map(str::to_owned),
        ..MixerRow::default()
    };
    app.mixer_rows = vec![mono(Some("DP-2"))];
    assert!(app_issues(&app).is_empty(), "placed mono is supported");
    app.mixer_rows = vec![mono(None)];
    assert_eq!(app_issues(&app)[0].1, AppIssue::Mono, "centred mono");

    let _ = app.update(Message::MixBypass("radio".into(), BypassPart::Eq, true));
    let _ = app.update(Message::MixBypass(
        "radio".into(),
        BypassPart::Placement,
        true,
    ));
    let b = app.settings.app_mix("radio").bypass;
    assert!(b.eq && b.placement && !b.surround && !b.dynamic);
    let _ = app.update(Message::MixBypass("radio".into(), BypassPart::Eq, false));
    assert!(!app.settings.app_mix("radio").bypass.eq);
    app.mixer_rows = vec![mono(Some("DP-2"))];
    app.screen = Screen::Mixer;
    capture(&app, "screen-mixer-bypass");
}

/// Beta builds (OPENSURROUND_CHANNEL=beta) are named as such.
#[test]
fn channel_name() {
    let beta = option_env!("OPENSURROUND_CHANNEL").is_some_and(|c| c.eq_ignore_ascii_case("beta"));
    assert_eq!(open_surround::APP_NAME.ends_with(" Beta"), beta);
    assert_eq!(open_surround::APP_VERSION.ends_with(" beta"), beta);
}

#[test]
fn surround_and_dynamic_resets() {
    let mut app = rich_app();
    app.screen = Screen::Surround;
    let defaults = renderers::GlobalParams::default();
    let _ = app.update(Message::Global(GlobalField::RoomMix, 0.9));
    let _ = app.update(Message::Global(GlobalField::OutputGain, -9.0));
    capture(&app, "surround-resets");
    let mode = app.settings.global.output_mode;
    let _ = app.update(Message::ResetGlobal);
    assert_eq!(app.settings.global.room_mix, defaults.room_mix);
    assert_eq!(app.settings.global.output_gain_db, defaults.output_gain_db);
    assert_eq!(
        app.settings.global.output_mode, mode,
        "the output mode stays"
    );

    // Every layout back to its defaults.
    let l = app.surround_layout();
    let _ = app.update(Message::LayoutValue(
        renderers::LayoutField::RearDelay,
        33.0,
    ));
    assert_ne!(
        app.settings.layout_params(l),
        renderers::LayoutParams::default_for(l)
    );
    let _ = app.update(Message::ResetAllLayouts);
    for l in Layout::ALL {
        assert_eq!(
            app.settings.layout_params(l),
            renderers::LayoutParams::default_for(l)
        );
    }

    // All three dynamic presets back to their defaults.
    app.screen = Screen::Dynamic;
    for k in eq::PresetKind::ALL {
        let _ = app.update(Message::DynTab(k));
        let _ = app.update(Message::DynIntensity(0.1));
    }
    capture(&app, "dynamic-resets");
    let _ = app.update(Message::DynResetAll);
    for k in eq::PresetKind::ALL {
        assert_eq!(
            app.settings.dynamic_preset(k),
            eq::DynamicPreset::default_for(k)
        );
    }
}

fn capture_tall(app: &App, name: &str, height: f32) {
    let path = out_dir().join(format!("{name}.png"));
    for entry in std::fs::read_dir(out_dir()).expect("read dir").flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(&format!("{name}-"))
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let mut ui = Simulator::with_size(
        IcedSettings::default(),
        iced::Size::new(SIZE.width, height),
        app.view(),
    );
    let snap = ui.snapshot(&Theme::Dark).expect("render");
    assert!(snap.matches_image(path).expect("png"));
}

#[test]
fn speaker_placement() {
    use open_surround::{SpeakerPick, SpeakerView};
    use renderers::speakers::{BL, FL, SL};
    let mut app = rich_app();
    app.screen = Screen::Surround;
    app.follow_detected = false;

    // Headphones, 5.1: drag the side left speaker round and nearer.
    let _ = app.update(Message::SurroundTab(Layout::Surround51));
    let pick = SpeakerPick::Sound(SL);
    let _ = app.update(Message::SpeakerSelect(Some(pick)));
    let _ = app.update(Message::SpeakerDrag(pick, 75.4, 1.23));
    // Only shown while dragging…
    assert!(app.settings.layout_params(Layout::Surround51).spots[SL].is_none());
    assert_eq!(app.speaker_spot(pick).azimuth_deg, 75.0);
    let _ = app.update(Message::SpeakerDrop);
    // …saved when let go, with its twin (5.1 surrounds may come on the
    // back channels).
    let p = app.settings.layout_params(Layout::Surround51);
    let s = p.spots[SL].expect("placed");
    assert_eq!((s.azimuth_deg, s.distance_m), (75.0, 1.25));
    assert_eq!(p.spots[BL], p.spots[SL]);
    let _ = app.update(Message::SpeakerHeight(20.0));
    assert_eq!(
        app.settings.layout_params(Layout::Surround51).spots[SL]
            .expect("placed")
            .elevation_deg,
        20.0
    );
    // A front speaker moved a little wider too.
    let _ = app.update(Message::SpeakerDrag(SpeakerPick::Sound(FL), 40.0, 2.0));
    let _ = app.update(Message::SpeakerDrop);
    let _ = app.update(Message::SpeakerSelect(Some(pick)));
    capture_tall(&app, "speaker-placement-headphones", 1900.0);

    let _ = app.update(Message::SpeakerResetOne);
    let p = app.settings.layout_params(Layout::Surround51);
    assert!(p.spots[SL].is_none() && p.spots[BL].is_none() && p.spots[FL].is_some());
    let _ = app.update(Message::SpeakerResetAll);
    assert!(
        app.settings
            .layout_params(Layout::Surround51)
            .spots
            .iter()
            .all(Option::is_none)
    );

    // Real 7.1 speakers: the right surround stands nearer, further back.
    app.settings.global.output_mode = renderers::OutputMode::SurroundSpeakers;
    app.settings.speaker_layout = "7.1".into();
    let _ = app.update(Message::SpeakerView(SpeakerView::Real));
    let sr = Channel::SideRight as usize;
    let _ = app.update(Message::SpeakerSelect(Some(SpeakerPick::Real(sr))));
    let _ = app.update(Message::SpeakerDrag(SpeakerPick::Real(sr), -120.0, 1.2));
    let _ = app.update(Message::SpeakerDrop);
    let s = app.settings.global.speaker_spots[sr].expect("placed");
    assert_eq!((s.azimuth_deg, s.distance_m), (-120.0, 1.2));
    capture_tall(&app, "speaker-placement-real", 1900.0);
    let _ = app.update(Message::SpeakerResetAll);
    assert!(
        app.settings
            .global
            .speaker_spots
            .iter()
            .all(Option::is_none)
    );
}

#[test]
fn app_info() {
    let mut app = rich_app();
    app.per_app = true;
    app.active_preset = Some(eq::PresetKind::Music);
    let id = if cfg!(windows) { "cs2.exe" } else { "cs2" };
    let _ = app.update(Message::AppInfo(Some(id.into())));
    assert_eq!(app.info.as_deref(), Some(id));
    // Live figures as a game playing 7.1 would give them.
    let mut s = runtime::InsightSnapshot {
        key: Some(1),
        blocks: 500,
        out_peak: vec![0.45, 0.4],
        surround: true,
        dynamic: vec![(80.0, 2.4), (10_000.0, 0.0), (4_500.0, -3.1)],
        limiter_db: -1.8,
        volume: 0.8,
        ..runtime::InsightSnapshot::default()
    };
    for (i, p) in [0.5f32, 0.48, 0.3, 0.0, 0.0, 0.2, 0.22, 0.0, 0.0, 0.0, 0.0]
        .iter()
        .enumerate()
    {
        s.slot_in[i] = p * p;
    }
    for (i, p) in [
        0.4f32, 0.38, 0.3, 0.1, 0.1, 0.25, 0.25, 0.12, 0.12, 0.0, 0.0,
    ]
    .iter()
    .enumerate()
    {
        s.slot_out[i] = p * p;
    }
    s.in_peak[0] = 0.5;
    s.in_peak[1] = 0.48;
    s.in_peak[2] = 0.3;
    s.in_peak[3] = 0.2;
    s.in_peak[6] = 0.2;
    s.in_peak[7] = 0.22;
    app.insight = s;
    // A music-like spectrum; the Music preset lifts the bass and lowers
    // the harsh 4.5 kHz region.
    let before: Vec<f32> = (0..56)
        .map(|i| -22.0 - 0.45 * i as f32 + 3.0 * ((i as f32) * 0.7).sin())
        .collect();
    let after: Vec<f32> = before
        .iter()
        .enumerate()
        .map(|(i, b)| match i {
            2..=8 => b + 2.4,
            38..=44 => b - 3.1,
            _ => *b,
        })
        .collect();
    app.spectrum_before = before;
    app.spectrum_after = after;
    app.info_settings = Some(app.settings.clone());
    capture_tall(&app, "app_info", 1700.0);
    let _ = app.update(Message::AppInfo(None));
    assert!(app.info.is_none());
}

#[test]
fn mono_with_full_surround_shows_a_yellow_notice() {
    use open_surround::{AppIssue, app_issues};
    let mut app = rich_app();
    app.per_app = true;
    app.mixer_rows = vec![MixerRow {
        id: "radio".into(),
        name: "Radio".into(),
        playing: true,
        peak: 0.3,
        layout: Some(Layout::Stereo),
        mono: true,
        ..MixerRow::default()
    }];
    assert_eq!(app_issues(&app)[0].1, AppIssue::Mono);
    let _ = app.update(Message::ProcessMono(true));
    assert!(app.settings.global.process_mono);
    assert_eq!(app_issues(&app)[0].1, AppIssue::MonoProcessed);
    capture(&app, "mono_processed_notice");
    // Only while mono plays.
    app.mixer_rows[0].mono = false;
    assert!(app_issues(&app).is_empty());
    // It is one choice for every app, whichever profile it uses.
    let eff = app.settings.with_profile(app.settings.profiles.first());
    assert!(eff.global.process_mono);
}

#[test]
fn saved_screens_can_be_removed_hidden_and_dont_pile_up() {
    use open_surround::platform::merge_screens_renaming;
    use presets::mix::MonitorChoice;
    let mut app = rich_app();
    assert_eq!(app.settings.monitors.monitors.len(), 3);
    let _ = app.update(Message::MixMonitor(
        "spotify".into(),
        MonitorChoice::Monitor("DP-2".into()),
    ));
    let _ = app.update(Message::MonitorMoved("DP-2".into(), 2700.0, 0.0));

    // The system renumbers DP-2 (as Windows does with \\.\DISPLAYn): the
    // saved screen follows it instead of a second copy appearing.
    let mut detected = app.detected.clone();
    let i = detected.iter().position(|d| d.id == "DP-2").unwrap();
    detected[i].id = "DP-7".into();
    let (changed, renamed) = merge_screens_renaming(&mut app.settings.monitors, &detected);
    assert!(changed);
    assert_eq!(renamed, vec![("DP-2".to_owned(), "DP-7".to_owned())]);
    assert_eq!(app.settings.monitors.monitors.len(), 3, "no pile-up");
    let m = app
        .settings
        .monitors
        .monitors
        .iter()
        .find(|m| m.id == "DP-7")
        .unwrap();
    assert_eq!(m.x, 2700.0, "kept where it was placed");

    // Old copies from before (not connected) can be removed, one or all.
    app.settings
        .monitors
        .monitors
        .push(presets::mix::MonitorPos {
            id: "OLD-1".into(),
            name: "Old screen".into(),
            x: 9000.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
            around: None,
            diagonal_in: 24.0,
        });
    app.settings
        .monitors
        .monitors
        .push(presets::mix::MonitorPos {
            id: "OLD-2".into(),
            name: "Older screen".into(),
            x: 9000.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
            around: None,
            diagonal_in: 24.0,
        });
    app.detected = detected;
    app.screen = Screen::Screens;
    capture_tall(&app, "screen_list", 2200.0);
    let _ = app.update(Message::MonitorRemove("OLD-1".into()));
    assert!(
        !app.settings
            .monitors
            .monitors
            .iter()
            .any(|m| m.id == "OLD-1")
    );
    let _ = app.update(Message::MonitorRemoveDisconnected);
    assert_eq!(app.settings.monitors.monitors.len(), 3);

    // A connected screen can be hidden, stays out on re-detect, and comes
    // back when shown.
    let _ = app.update(Message::MonitorHide("HDMI-A-1".into()));
    assert!(
        !app.settings
            .monitors
            .monitors
            .iter()
            .any(|m| m.id == "HDMI-A-1")
    );
    let detected = app.detected.clone();
    let _ = merge_screens_renaming(&mut app.settings.monitors, &detected);
    assert!(
        !app.settings
            .monitors
            .monitors
            .iter()
            .any(|m| m.id == "HDMI-A-1")
    );
    let _ = app.update(Message::MonitorShow("HDMI-A-1".into()));
    assert!(
        app.settings
            .monitors
            .monitors
            .iter()
            .any(|m| m.id == "HDMI-A-1")
    );
    assert!(app.settings.monitors.hidden.is_empty());
}
