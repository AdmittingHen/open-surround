// SPDX-License-Identifier: AGPL-3.0-only
//! Open Surround desktop app. Runs as a daemon: closing the window keeps
//! audio running in the background (tray icon: Open / Quit).
//!
//! `--minimized` starts in the tray (used for start at login).

// No console window behind the app on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use open_surround::App;

fn main() -> iced::Result {
    iced::daemon(App::boot, App::update, App::view_window)
        .title(App::title)
        .theme(App::theme)
        .subscription(App::subscription)
        .run()
}
