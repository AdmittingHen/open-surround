// SPDX-License-Identifier: AGPL-3.0-only
//! Matching audio streams to app windows, for screen placement. The
//! platforms report windows; this decides which screen an app is on.

/// One app window.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackedWindow {
    pub pid: u32,
    /// Desktop-file / application id ("org.mozilla.firefox"), may be empty.
    pub app: String,
    /// Window class ("firefox").
    pub class: String,
    /// Monitor id.
    pub output: String,
    pub active: bool,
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
