// SPDX-License-Identifier: AGPL-3.0-only
//! Open Surround desktop app. Runs as a daemon: closing the window keeps
//! audio running in the background (tray icon: Open / Quit).
//!
//! `--minimized` starts in the tray (used for start at login).

// No console window behind the app on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use open_surround::App;

fn main() -> iced::Result {
    open_surround::update::remember_exe();
    let after_update = std::env::args().any(|a| a == open_surround::update::install::AFTER_UPDATE);
    if after_update {
        // Just updated: ask the old version to quit, and take its place
        // once it has. (If it won't, don't run two copies.)
        if !open_surround::single::take_over(std::time::Duration::from_secs(30)) {
            return Ok(());
        }
    } else {
        // Already running: hand over (open its window, unless this is the
        // start-at-login launch) and stop here.
        let minimized = std::env::args().any(|a| a == "--minimized");
        if !open_surround::single::claim(!minimized) {
            return Ok(());
        }
    }
    iced::daemon(App::boot, App::update, App::view_window)
        .title(App::title)
        .theme(App::theme)
        .subscription(App::subscription)
        .run()
}
