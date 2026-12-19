// SPDX-License-Identifier: AGPL-3.0-only
//! Start at login (plan section 11): XDG autostart on Linux, the Run key on
//! Windows, a LaunchAgent on macOS — via the `auto-launch` crate.
//!
//! One entry, "Open Surround", for the regular and beta builds alike (they
//! replace each other). Early beta builds named theirs "Open Surround
//! Beta", which then started the app a second time; [`tidy`] removes it.

use auto_launch::AutoLaunchBuilder;

/// The login entry's name (and file name).
const ENTRY: &str = "Open Surround";
/// Names earlier builds used.
const OLD_ENTRIES: &[&str] = &["Open Surround Beta"];

fn launcher_named(name: &str) -> Result<auto_launch::AutoLaunch, String> {
    // Flatpak: the binary path inside the sandbox means nothing outside it.
    if let Some(id) = std::env::var_os("FLATPAK_ID") {
        let id = id.to_string_lossy().into_owned();
        return AutoLaunchBuilder::new()
            .set_app_name(name)
            .set_app_path("/usr/bin/flatpak")
            .set_args(&["run", id.as_str(), "--minimized"])
            .build()
            .map_err(|e| e.to_string());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    AutoLaunchBuilder::new()
        .set_app_name(name)
        .set_app_path(&exe.to_string_lossy())
        .set_args(&["--minimized"])
        .build()
        .map_err(|e| e.to_string())
}

fn launcher() -> Result<auto_launch::AutoLaunch, String> {
    launcher_named(ENTRY)
}

pub fn is_enabled() -> bool {
    launcher()
        .and_then(|l| l.is_enabled().map_err(|e| e.to_string()))
        .unwrap_or(false)
        || old_enabled()
}

fn old_enabled() -> bool {
    OLD_ENTRIES.iter().any(|n| {
        launcher_named(n)
            .and_then(|l| l.is_enabled().map_err(|e| e.to_string()))
            .unwrap_or(false)
    })
}

/// Replace login entries of earlier builds with the one entry (keeping
/// start at login on if one of them had it on).
pub fn tidy() {
    if !old_enabled() {
        return;
    }
    for n in OLD_ENTRIES {
        if let Ok(l) = launcher_named(n)
            && l.is_enabled().unwrap_or(false)
        {
            let _ = l.disable();
        }
    }
    if let Ok(l) = launcher()
        && !l.is_enabled().unwrap_or(false)
    {
        let _ = l.enable();
    }
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    tidy();
    let l = launcher()?;
    let now = l.is_enabled().map_err(|e| e.to_string())?;
    match (enabled, now) {
        (true, false) => l.enable().map_err(|e| e.to_string()),
        (false, true) => l.disable().map_err(|e| e.to_string()),
        _ => Ok(()),
    }
}
