// SPDX-License-Identifier: AGPL-3.0-only
//! Which screen each app's windows are on (for screen placement).
//!
//! Wayland keeps window positions from apps, so the desktop tells us:
//! - KDE Plasma 6: a small KWin script ([`KWIN_SCRIPT`]), loaded over D-Bus.
//! - GNOME 45+: a Shell extension ([`GNOME_EXTENSION`]); screen names come
//!   from Mutter's `DisplayConfig`.
//!
//! Both call `Update(json)` on our session-bus service. X11 sessions are
//! manual only: monitors are arranged and apps assigned by hand.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::Value;

/// D-Bus name, path and interface the desktop scripts call.
pub const SERVICE: &str = "org.bennas.opensurround.Windows";
pub const OBJECT_PATH: &str = "/org/bennas/opensurround/Windows";
/// KWin script name.
pub const KWIN_SCRIPT_NAME: &str = "opensurround-windows";
pub const GNOME_UUID: &str = "opensurround@bennas.org";

pub const KWIN_SCRIPT: &str = include_str!("../desktop/kwin-windows.js");
pub const GNOME_EXTENSION: &str = include_str!("../desktop/gnome/extension.js");
pub const GNOME_METADATA: &str = include_str!("../desktop/gnome/metadata.json");

/// A screen as the desktop reports it (logical pixels).
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedMonitor {
    /// Connector name ("DP-1"), stable across restarts.
    pub id: String,
    /// Friendly name for the UI.
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

/// One app window.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackedWindow {
    pub pid: u32,
    /// Desktop-file / application id ("org.mozilla.firefox"), may be empty.
    pub app: String,
    /// Window class ("firefox").
    pub class: String,
    /// Monitor id (as in [`DetectedMonitor::id`] after resolving).
    pub output: String,
    pub active: bool,
}

/// What the desktop script last sent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Snapshot {
    pub outputs: Vec<DetectedMonitor>,
    pub windows: Vec<TrackedWindow>,
}

/// Parse an `Update` message.
pub fn parse_update(json: &str) -> Option<Snapshot> {
    let v: Value = serde_json::from_str(json).ok()?;
    let int = |v: &Value| v.as_f64().map_or(0, |f| f.round() as i32);
    let outputs = v["outputs"]
        .as_array()?
        .iter()
        .filter_map(|o| {
            let name = o["name"].as_str()?.to_owned();
            Some(DetectedMonitor {
                id: name.clone(),
                name,
                x: int(&o["x"]),
                y: int(&o["y"]),
                width: int(&o["width"]).max(1),
                height: int(&o["height"]).max(1),
                primary: o["primary"].as_bool().unwrap_or(false),
            })
        })
        .collect();
    let windows = v["windows"]
        .as_array()?
        .iter()
        .map(|w| TrackedWindow {
            pid: w["pid"]
                .as_u64()
                .and_then(|p| u32::try_from(p).ok())
                .unwrap_or(0),
            app: w["app"].as_str().unwrap_or_default().to_owned(),
            class: w["class"].as_str().unwrap_or_default().to_owned(),
            output: w["output"].as_str().unwrap_or_default().to_owned(),
            active: w["active"].as_bool().unwrap_or(false),
        })
        .collect();
    Some(Snapshot { outputs, windows })
}

/// Monitors from `kscreen-doctor -j` (KDE): names and the primary screen.
pub fn parse_kscreen(json: &str) -> Vec<DetectedMonitor> {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let Some(outputs) = v["outputs"].as_array() else {
        return Vec::new();
    };
    outputs
        .iter()
        .filter(|o| {
            o["connected"].as_bool().unwrap_or(true) && o["enabled"].as_bool().unwrap_or(true)
        })
        .filter_map(|o| {
            let id = o["name"].as_str()?.to_owned();
            let scale = o["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
            let (mut w, mut h) = (
                o["size"]["width"].as_f64().unwrap_or(1920.0),
                o["size"]["height"].as_f64().unwrap_or(1080.0),
            );
            // Rotation: 1 none, 2 left, 4 inverted, 8 right.
            if matches!(o["rotation"].as_i64(), Some(2 | 8)) {
                std::mem::swap(&mut w, &mut h);
            }
            Some(DetectedMonitor {
                name: id.clone(),
                id,
                x: o["pos"]["x"].as_i64().unwrap_or(0) as i32,
                y: o["pos"]["y"].as_i64().unwrap_or(0) as i32,
                width: (w / scale).round().max(1.0) as i32,
                height: (h / scale).round().max(1.0) as i32,
                primary: o["priority"].as_i64() == Some(1),
            })
        })
        .collect()
}

/// A monitor in Mutter's `DisplayConfig.GetCurrentState`.
#[derive(Debug, Clone, PartialEq)]
pub struct MutterMonitor {
    pub connector: String,
    pub display_name: Option<String>,
    /// Current mode size (physical pixels).
    pub mode: Option<(i32, i32)>,
}

/// A logical monitor in `GetCurrentState`.
#[derive(Debug, Clone, PartialEq)]
pub struct MutterLogical {
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub transform: u32,
    pub primary: bool,
    pub connectors: Vec<String>,
}

/// Screens from Mutter's state. `logical_layout`: the `layout-mode`
/// property is 1 (sizes divided by scale), else physical.
pub fn mutter_monitors(
    monitors: &[MutterMonitor],
    logical: &[MutterLogical],
    logical_layout: bool,
) -> Vec<DetectedMonitor> {
    logical
        .iter()
        .filter_map(|l| {
            let connector = l.connectors.first()?;
            let m = monitors.iter().find(|m| &m.connector == connector);
            let (mut w, mut h) = m.and_then(|m| m.mode).unwrap_or((1920, 1080));
            if l.transform % 2 == 1 {
                std::mem::swap(&mut w, &mut h);
            }
            let scale = if logical_layout && l.scale > 0.0 {
                l.scale
            } else {
                1.0
            };
            Some(DetectedMonitor {
                id: connector.clone(),
                name: m
                    .and_then(|m| m.display_name.clone())
                    .map_or_else(|| connector.clone(), |n| format!("{n} ({connector})")),
                x: l.x,
                y: l.y,
                width: (f64::from(w) / scale).round().max(1.0) as i32,
                height: (f64::from(h) / scale).round().max(1.0) as i32,
                primary: l.primary,
            })
        })
        .collect()
}

/// Give script-reported screens their real names: by position (GNOME's
/// extension only knows indices), keeping friendly names and the primary
/// flag from `known`.
pub fn resolve(outputs: &[DetectedMonitor], known: &[DetectedMonitor]) -> Vec<DetectedMonitor> {
    outputs
        .iter()
        .map(|o| {
            let k = known
                .iter()
                .find(|k| k.id == o.id)
                .or_else(|| known.iter().find(|k| k.x == o.x && k.y == o.y));
            match k {
                Some(k) => DetectedMonitor {
                    id: k.id.clone(),
                    name: k.name.clone(),
                    primary: k.primary || o.primary,
                    ..o.clone()
                },
                None => o.clone(),
            }
        })
        .collect()
}

/// The process's parent pid and executable name, from `/proc`.
fn parent_of(pid: u32) -> Option<(u32, String)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // "pid (comm) state ppid …": comm may hold spaces and parentheses.
    let close = stat.rfind(')')?;
    let ppid = stat[close + 1..].split_whitespace().nth(1)?.parse().ok()?;
    Some((ppid, exe_name(ppid)?))
}

fn exe_name(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()?
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
}

/// Process ids that count as `pid`'s app: itself, plus parents running
/// the same program (browser content processes, game launchers' helpers).
fn same_app_pids(pid: u32) -> Vec<u32> {
    let mut out = vec![pid];
    let Some(me) = exe_name(pid) else {
        return out;
    };
    let mut cur = pid;
    for _ in 0..8 {
        match parent_of(cur) {
            Some((p, name)) if p > 1 && name == me => {
                out.push(p);
                cur = p;
            }
            _ => break,
        }
    }
    out
}

fn normalize(s: &str) -> String {
    s.trim().trim_end_matches(".exe").to_lowercase()
}

/// Whether a window belongs to an app with the audio id `app_id`.
fn name_matches(w: &TrackedWindow, app_id: &str) -> bool {
    let id = normalize(app_id);
    if id.is_empty() {
        return false;
    }
    let (app, class) = (normalize(&w.app), normalize(&w.class));
    app == id
        || class == id
        || app.ends_with(&format!(".{id}"))
        || class.ends_with(&format!(".{id}"))
}

/// The monitor an app is on: its focused window's screen; otherwise the
/// screen all its windows share. `None` when it has no window or its
/// windows are spread over several screens without focus (= centre).
pub fn monitor_for(windows: &[TrackedWindow], pids: &[u32], app_id: &str) -> Option<String> {
    let mut mine: Vec<&TrackedWindow> = windows
        .iter()
        .filter(|w| w.pid != 0 && pids.contains(&w.pid))
        .collect();
    if mine.is_empty() {
        mine = windows.iter().filter(|w| name_matches(w, app_id)).collect();
    }
    if let Some(w) = mine.iter().find(|w| w.active) {
        return Some(w.output.clone()).filter(|o| !o.is_empty());
    }
    let first = mine.first()?;
    mine.iter()
        .all(|w| w.output == first.output)
        .then(|| first.output.clone())
        .filter(|o| !o.is_empty())
}

/// The desktop session, as far as window tracking cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Desktop {
    KdeWayland,
    GnomeWayland,
    X11,
    Other(String),
}

impl Desktop {
    pub fn detect() -> Self {
        let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
        let wayland = session == "wayland" || std::env::var_os("WAYLAND_DISPLAY").is_some();
        let current = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let has = |n: &str| current.split(':').any(|d| d.eq_ignore_ascii_case(n));
        if !wayland {
            return if session == "x11" || std::env::var_os("DISPLAY").is_some() {
                Desktop::X11
            } else {
                Desktop::Other(current)
            };
        }
        if has("KDE") {
            Desktop::KdeWayland
        } else if has("GNOME") {
            Desktop::GnomeWayland
        } else {
            Desktop::Other(current)
        }
    }
}

/// How window tracking is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackerStatus {
    /// Updates are arriving.
    Tracking,
    /// Installed; waiting for the first update.
    Starting,
    /// GNOME: the extension is installed but GNOME Shell only loads new
    /// extensions after logging out and back in.
    NeedsRelogin,
    /// X11: arrange screens and assign apps by hand.
    ManualOnly,
    /// No tracking on this desktop (with the reason).
    Unsupported(String),
    Failed(String),
}

#[derive(Default)]
struct Inner {
    snapshot: Option<Snapshot>,
    updated: Option<Instant>,
    /// Names and primary flag from the desktop's own display config.
    known: Vec<DetectedMonitor>,
    known_for: Vec<(i32, i32, i32, i32)>,
}

/// Receives `Update` calls from the desktop script.
struct Receiver {
    inner: Arc<Mutex<Inner>>,
}

#[zbus::interface(name = "org.bennas.opensurround.Windows")]
impl Receiver {
    fn update(&self, json: String) {
        if let Some(s) = parse_update(&json)
            && let Ok(mut i) = self.inner.lock()
        {
            i.snapshot = Some(s);
            i.updated = Some(Instant::now());
        }
    }
}

/// Window and screen tracking for the session.
pub struct Tracker {
    inner: Arc<Mutex<Inner>>,
    conn: Option<zbus::blocking::Connection>,
    desktop: Desktop,
    status: Mutex<TrackerStatus>,
}

impl std::fmt::Debug for Tracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tracker")
            .field("desktop", &self.desktop)
            .finish_non_exhaustive()
    }
}

fn data_home() -> PathBuf {
    // Inside Flatpak, XDG_DATA_HOME is the sandbox's; desktop files must
    // go where the host's shell looks.
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    if std::env::var_os("FLATPAK_ID").is_some() {
        return home.join(".local/share");
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"))
}

fn write_if_changed(path: &std::path::Path, text: &str) -> std::io::Result<bool> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)?;
    Ok(true)
}

impl Tracker {
    /// Start tracking for this session's desktop.
    pub fn start() -> Self {
        Self::start_for(Desktop::detect(), true)
    }

    /// `install`: load the KWin script / install the GNOME extension
    /// (tests serve only).
    pub fn start_for(desktop: Desktop, install: bool) -> Self {
        let inner = Arc::new(Mutex::new(Inner::default()));
        let mut t = Self {
            inner: inner.clone(),
            conn: None,
            desktop: desktop.clone(),
            status: Mutex::new(TrackerStatus::Starting),
        };
        let status = match desktop {
            Desktop::X11 => TrackerStatus::ManualOnly,
            Desktop::Other(d) => TrackerStatus::Unsupported(if d.is_empty() {
                "this desktop".into()
            } else {
                d
            }),
            Desktop::KdeWayland | Desktop::GnomeWayland => {
                match zbus::blocking::connection::Builder::session()
                    .and_then(|b| b.name(SERVICE))
                    .and_then(|b| b.serve_at(OBJECT_PATH, Receiver { inner }))
                    .and_then(zbus::blocking::connection::Builder::build)
                {
                    Err(e) => TrackerStatus::Failed(format!("session bus: {e}")),
                    Ok(conn) => {
                        t.conn = Some(conn);
                        if install {
                            t.install()
                        } else {
                            TrackerStatus::Starting
                        }
                    }
                }
            }
        };
        if let Ok(mut s) = t.status.lock() {
            *s = status;
        }
        t
    }

    fn install(&self) -> TrackerStatus {
        let Some(conn) = &self.conn else {
            return TrackerStatus::Failed("no session bus".into());
        };
        let dir = data_home().join("opensurround");
        match self.desktop {
            Desktop::KdeWayland => {
                let path = dir.join("kwin-windows.js");
                if let Err(e) = write_if_changed(&path, KWIN_SCRIPT) {
                    return TrackerStatus::Failed(format!("writing the KWin script: {e}"));
                }
                let kwin = (
                    Some("org.kde.KWin"),
                    "/Scripting",
                    Some("org.kde.kwin.Scripting"),
                );
                // Reload, so a newer script replaces an old one and sends
                // the full state again.
                let _ =
                    conn.call_method(kwin.0, kwin.1, kwin.2, "unloadScript", &(KWIN_SCRIPT_NAME,));
                let path_s = path.to_string_lossy().into_owned();
                match conn.call_method(
                    kwin.0,
                    kwin.1,
                    kwin.2,
                    "loadScript",
                    &(path_s.as_str(), KWIN_SCRIPT_NAME),
                ) {
                    Err(e) => TrackerStatus::Failed(format!("KWin did not load the script: {e}")),
                    Ok(_) => match conn.call_method(kwin.0, kwin.1, kwin.2, "start", &()) {
                        Ok(_) => TrackerStatus::Starting,
                        Err(e) => {
                            TrackerStatus::Failed(format!("KWin did not start the script: {e}"))
                        }
                    },
                }
            }
            Desktop::GnomeWayland => {
                let ext = data_home().join("gnome-shell/extensions").join(GNOME_UUID);
                if let Err(e) = write_if_changed(&ext.join("extension.js"), GNOME_EXTENSION)
                    .and_then(|_| write_if_changed(&ext.join("metadata.json"), GNOME_METADATA))
                {
                    return TrackerStatus::Failed(format!("installing the GNOME extension: {e}"));
                }
                let info = conn
                    .call_method(
                        Some("org.gnome.Shell.Extensions"),
                        "/org/gnome/Shell/Extensions",
                        Some("org.gnome.Shell.Extensions"),
                        "GetExtensionInfo",
                        &(GNOME_UUID,),
                    )
                    .and_then(|r| {
                        r.body()
                            .deserialize::<HashMap<String, zbus::zvariant::OwnedValue>>()
                    });
                let known = info.as_ref().is_ok_and(|m| !m.is_empty());
                let _ = conn.call_method(
                    Some("org.gnome.Shell.Extensions"),
                    "/org/gnome/Shell/Extensions",
                    Some("org.gnome.Shell.Extensions"),
                    "EnableExtension",
                    &(GNOME_UUID,),
                );
                if known {
                    TrackerStatus::Starting
                } else {
                    TrackerStatus::NeedsRelogin
                }
            }
            _ => TrackerStatus::ManualOnly,
        }
    }

    pub fn desktop(&self) -> &Desktop {
        &self.desktop
    }

    pub fn status(&self) -> TrackerStatus {
        let fresh = self.inner.lock().is_ok_and(|i| i.updated.is_some());
        let s = self
            .status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(TrackerStatus::Starting);
        match s {
            TrackerStatus::Starting | TrackerStatus::NeedsRelogin if fresh => {
                TrackerStatus::Tracking
            }
            other => other,
        }
    }

    /// The desktop's own screen list (names, primary), refreshed when the
    /// script's screens change.
    fn known_monitors(&self, outputs: &[DetectedMonitor]) -> Vec<DetectedMonitor> {
        let key: Vec<_> = outputs
            .iter()
            .map(|o| (o.x, o.y, o.width, o.height))
            .collect();
        if let Ok(i) = self.inner.lock()
            && i.known_for == key
            && !i.known.is_empty()
        {
            return i.known.clone();
        }
        let known = match self.desktop {
            Desktop::GnomeWayland => self.conn.as_ref().map(mutter_state).unwrap_or_default(),
            Desktop::KdeWayland => std::process::Command::new("kscreen-doctor")
                .arg("-j")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| parse_kscreen(&String::from_utf8_lossy(&o.stdout)))
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        if let Ok(mut i) = self.inner.lock() {
            i.known.clone_from(&known);
            i.known_for = key;
        }
        known
    }

    /// Screens right now (empty until the desktop reports them).
    pub fn monitors(&self) -> Vec<DetectedMonitor> {
        let outputs = self
            .inner
            .lock()
            .ok()
            .and_then(|i| i.snapshot.as_ref().map(|s| s.outputs.clone()))
            .unwrap_or_default();
        if outputs.is_empty() {
            // Before the script reports (or without one), the desktop's
            // own list still lets the user arrange screens.
            let known = self.known_monitors(&[]);
            return known;
        }
        let known = self.known_monitors(&outputs);
        let mut out = resolve(&outputs, &known);
        if !out.iter().any(|m| m.primary)
            && let Some(first) = out.first_mut()
        {
            first.primary = true;
        }
        out
    }

    /// The screen (monitor id) an app's audio stream belongs to.
    pub fn monitor_for(&self, pid: Option<u32>, app_id: &str) -> Option<String> {
        let snap = self.inner.lock().ok()?.snapshot.clone()?;
        let pids = pid.map(same_app_pids).unwrap_or_default();
        let raw = monitor_for(&snap.windows, &pids, app_id)?;
        // GNOME reports "@index": map to the connector.
        if raw.starts_with('@') {
            let o = snap.outputs.iter().find(|o| o.id == raw)?;
            let known = self.inner.lock().ok()?.known.clone();
            return Some(resolve(std::slice::from_ref(o), &known).remove(0).id);
        }
        Some(raw)
    }
}

/// `org.gnome.Mutter.DisplayConfig.GetCurrentState` → screens.
fn mutter_state(conn: &zbus::blocking::Connection) -> Vec<DetectedMonitor> {
    use zbus::zvariant::OwnedValue;
    type Props = HashMap<String, OwnedValue>;
    type Mode = (String, i32, i32, f64, f64, Vec<f64>, Props);
    type Monitor = ((String, String, String, String), Vec<Mode>, Props);
    type Logical = (
        i32,
        i32,
        f64,
        u32,
        bool,
        Vec<(String, String, String, String)>,
        Props,
    );
    type State = (u32, Vec<Monitor>, Vec<Logical>, Props);
    let Ok(reply) = conn.call_method(
        Some("org.gnome.Mutter.DisplayConfig"),
        "/org/gnome/Mutter/DisplayConfig",
        Some("org.gnome.Mutter.DisplayConfig"),
        "GetCurrentState",
        &(),
    ) else {
        return Vec::new();
    };
    let Ok((_, monitors, logical, props)) = reply.body().deserialize::<State>() else {
        return Vec::new();
    };
    let flag = |p: &Props, k: &str| {
        p.get(k)
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false)
    };
    let monitors: Vec<MutterMonitor> = monitors
        .into_iter()
        .map(|((connector, ..), modes, p)| MutterMonitor {
            connector,
            display_name: p
                .get("display-name")
                .and_then(|v| String::try_from(v.clone()).ok()),
            mode: modes
                .iter()
                .find(|m| flag(&m.6, "is-current"))
                .map(|m| (m.1, m.2)),
        })
        .collect();
    let logical: Vec<MutterLogical> = logical
        .into_iter()
        .map(|(x, y, scale, transform, primary, mons, _)| MutterLogical {
            x,
            y,
            scale,
            transform,
            primary,
            connectors: mons.into_iter().map(|m| m.0).collect(),
        })
        .collect();
    let layout_logical = props
        .get("layout-mode")
        .and_then(|v| u32::try_from(v).ok())
        .is_none_or(|m| m == 1);
    mutter_monitors(&monitors, &logical, layout_logical)
}

#[cfg(test)]
mod tests;
