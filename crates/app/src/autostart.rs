// SPDX-License-Identifier: AGPL-3.0-only
//! Start at login (plan section 11): XDG autostart on Linux, the Run key on
//! Windows, a LaunchAgent on macOS — via the `auto-launch` crate.

use auto_launch::AutoLaunchBuilder;

fn launcher() -> Result<auto_launch::AutoLaunch, String> {
    // Flatpak: the binary path inside the sandbox means nothing outside it.
    if let Some(id) = std::env::var_os("FLATPAK_ID") {
        let id = id.to_string_lossy().into_owned();
        return AutoLaunchBuilder::new()
            .set_app_name(crate::APP_NAME)
            .set_app_path("/usr/bin/flatpak")
            .set_args(&["run", id.as_str(), "--minimized"])
            .build()
            .map_err(|e| e.to_string());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    AutoLaunchBuilder::new()
        .set_app_name(crate::APP_NAME)
        .set_app_path(&exe.to_string_lossy())
        .set_args(&["--minimized"])
        .build()
        .map_err(|e| e.to_string())
}

pub fn is_enabled() -> bool {
    launcher()
        .and_then(|l| l.is_enabled().map_err(|e| e.to_string()))
        .unwrap_or(false)
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let l = launcher()?;
    let now = l.is_enabled().map_err(|e| e.to_string())?;
    match (enabled, now) {
        (true, false) => l.enable().map_err(|e| e.to_string()),
        (false, true) => l.disable().map_err(|e| e.to_string()),
        _ => Ok(()),
    }
}
