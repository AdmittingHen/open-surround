// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

fn win(pid: u32, class: &str, output: &str, active: bool) -> TrackedWindow {
    TrackedWindow {
        pid,
        app: String::new(),
        class: class.into(),
        output: output.into(),
        active,
    }
}

#[test]
fn parses_a_kwin_update() {
    let s = parse_update(
        r#"{"outputs":[{"name":"DP-1","x":0,"y":0,"width":2560,"height":1440},
                        {"name":"HDMI-A-1","x":2560,"y":200,"width":1920,"height":1080}],
            "windows":[{"pid":42,"app":"org.mozilla.firefox","class":"firefox","output":"HDMI-A-1","active":true}]}"#,
    )
    .expect("valid");
    assert_eq!(s.outputs.len(), 2);
    assert_eq!(s.outputs[1].id, "HDMI-A-1");
    assert_eq!(s.outputs[1].y, 200);
    assert_eq!(s.windows[0].pid, 42);
    assert!(s.windows[0].active);
    assert!(parse_update("not json").is_none());
}

#[test]
fn picks_the_focused_window_else_the_shared_screen_else_centre() {
    let ws = vec![
        win(10, "game", "DP-2", false),
        win(20, "firefox", "DP-1", false),
        win(20, "firefox", "DP-2", true),
        win(30, "editor", "DP-1", false),
        win(30, "editor", "DP-2", false),
    ];
    assert_eq!(monitor_for(&ws, &[10], "game").as_deref(), Some("DP-2"));
    assert_eq!(
        monitor_for(&ws, &[20], "firefox").as_deref(),
        Some("DP-2"),
        "focused wins"
    );
    assert_eq!(
        monitor_for(&ws, &[30], "editor"),
        None,
        "spread over screens: centre"
    );
    assert_eq!(
        monitor_for(&ws, &[99], "nothing"),
        None,
        "no window: centre"
    );
    // A sandboxed / helper process: matched by name.
    assert_eq!(monitor_for(&ws, &[777], "firefox").as_deref(), Some("DP-2"));
    let flat = vec![TrackedWindow {
        app: "org.videolan.VLC".into(),
        ..win(5, "vlc-window", "DP-3", false)
    }];
    assert_eq!(monitor_for(&flat, &[], "vlc").as_deref(), Some("DP-3"));
}

#[test]
fn kscreen_doctor_json() {
    let json = r#"{"outputs":[
        {"name":"eDP-1","connected":true,"enabled":true,"pos":{"x":0,"y":0},"scale":2,
         "size":{"width":2880,"height":1800},"rotation":1,"priority":2},
        {"name":"DP-3","connected":true,"enabled":true,"pos":{"x":1440,"y":0},"scale":1,
         "size":{"width":1920,"height":1080},"rotation":8,"priority":1},
        {"name":"HDMI-A-1","connected":false,"enabled":false,"pos":{"x":0,"y":0},"scale":1,
         "size":{"width":0,"height":0},"rotation":1,"priority":0}]}"#;
    let m = parse_kscreen(json);
    assert_eq!(m.len(), 2, "disconnected outputs skipped");
    assert_eq!((m[0].width, m[0].height), (1440, 900), "logical size");
    assert_eq!((m[1].width, m[1].height), (1080, 1920), "rotated");
    assert!(m[1].primary && !m[0].primary);
}

#[test]
fn mutter_state_to_monitors_and_gnome_index_names() {
    let monitors = vec![
        MutterMonitor {
            connector: "eDP-1".into(),
            display_name: Some("Built-in display".into()),
            mode: Some((2560, 1600)),
        },
        MutterMonitor {
            connector: "DP-2".into(),
            display_name: Some("Dell U2720Q".into()),
            mode: Some((3840, 2160)),
        },
    ];
    let logical = vec![
        MutterLogical {
            x: 0,
            y: 0,
            scale: 1.6,
            transform: 0,
            primary: true,
            connectors: vec!["eDP-1".into()],
        },
        MutterLogical {
            x: 1600,
            y: 0,
            scale: 2.0,
            transform: 1,
            primary: false,
            connectors: vec!["DP-2".into()],
        },
    ];
    let known = mutter_monitors(&monitors, &logical, true);
    assert_eq!((known[0].width, known[0].height), (1600, 1000));
    assert_eq!(
        (known[1].width, known[1].height),
        (1080, 1920),
        "rotated 90°"
    );
    assert_eq!(known[1].name, "Dell U2720Q (DP-2)");
    // The extension reports indices; positions map them to connectors.
    let from_ext = parse_update(
        r#"{"outputs":[{"name":"@0","x":0,"y":0,"width":1600,"height":1000,"primary":true},
                        {"name":"@1","x":1600,"y":0,"width":1080,"height":1920}],"windows":[]}"#,
    )
    .expect("valid");
    let r = resolve(&from_ext.outputs, &known);
    assert_eq!(r[0].id, "eDP-1");
    assert_eq!(r[1].id, "DP-2");
    assert!(r[0].primary);
    // Physical layout mode: sizes not divided by scale.
    let phys = mutter_monitors(&monitors, &logical, false);
    assert_eq!(phys[0].width, 2560);
}

#[test]
fn x11_is_manual_only() {
    let t = Tracker::start_for(Desktop::X11, false);
    assert_eq!(t.status(), TrackerStatus::ManualOnly);
    assert!(t.monitors().is_empty());
    assert_eq!(t.monitor_for(Some(1), "x"), None);
}
