// SPDX-License-Identifier: AGPL-3.0-only
//! Start at login (plan section 11): XDG autostart on Linux, the Run key on
//! Windows, a LaunchAgent on macOS — via the `auto-launch` crate.

use auto_launch::AutoLaunchBuilder;

fn launcher() -> Result<auto_launch::AutoLaunch, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    AutoLaunchBuilder::new()
        .set_app_name("Open Surround")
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
