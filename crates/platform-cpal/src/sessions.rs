// SPDX-License-Identifier: AGPL-3.0-only
//! Which apps are playing to Open Surround (Auto mode input, plan 9).
//! Windows reads the virtual cable's audio sessions; macOS reads Core Audio
//! process objects (see `macos_procs`).

use automode::PlayingApp;

/// Apps with an audio session on the playback device `device_name`.
pub fn playing_apps(device_name: &str) -> Result<Vec<PlayingApp>, String> {
    #[cfg(windows)]
    {
        imp::app_sessions(device_name).map(|v| v.into_iter().map(|(_, a)| a).collect())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = device_name;
        Ok(crate::macos_procs::playing_apps())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = device_name;
        Ok(Vec::new())
    }
}

/// Windows: each app's audio session on `device_name`, with its process
/// id (one entry per process).
#[cfg(windows)]
pub fn app_sessions(device_name: &str) -> Result<Vec<(u32, PlayingApp)>, String> {
    imp::app_sessions(device_name)
}

#[cfg(windows)]
mod imp {
    use automode::PlayingApp;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    use wasapi::{DeviceEnumerator, Direction, SessionState};

    pub fn app_sessions(device_name: &str) -> Result<Vec<(u32, PlayingApp)>, String> {
        // COM for this (worker) thread; harmless if already initialised.
        let _ = wasapi::initialize_mta();
        let err = |e: wasapi::WasapiError| e.to_string();
        let device = DeviceEnumerator::new()
            .map_err(err)?
            .get_device_collection(Direction::Render)
            .map_err(err)?
            .get_device_with_name(device_name)
            .map_err(err)?;
        let sessions = device
            .get_iaudiosessionmanager()
            .map_err(err)?
            .get_audiosessionenumerator()
            .map_err(err)?;

        let mut found: Vec<(u32, String, bool)> = Vec::new();
        for s in &sessions {
            let Ok(s) = s else { continue };
            let Ok(pid) = s.get_process_id() else {
                continue;
            };
            // 0 = system sounds; skip ourselves.
            if pid == 0 || pid == std::process::id() {
                continue;
            }
            let state = s.get_state().unwrap_or(SessionState::Expired);
            if state == SessionState::Expired {
                continue;
            }
            let display = s.get_display_name().unwrap_or_default();
            let active = state == SessionState::Active;
            // One entry per process (an app can hold several sessions).
            match found.iter_mut().find(|(p, ..)| *p == pid) {
                Some(f) => f.2 |= active,
                None => found.push((pid, display, active)),
            }
        }

        let pids: Vec<Pid> = found.iter().map(|(p, ..)| Pid::from_u32(*p)).collect();
        let Ok(mut sys) = System::new() else {
            return Ok(Vec::new());
        };
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
        );
        Ok(found
            .into_iter()
            .map(|(pid, display, active)| {
                let proc = sys.process(Pid::from_u32(pid));
                let id = proc
                    .map(|p| p.name().to_string_lossy().into_owned())
                    .unwrap_or_else(|| format!("pid {pid}"));
                let path = proc
                    .and_then(|p| p.exe())
                    .map(|p| p.to_string_lossy().into_owned());
                (
                    pid,
                    PlayingApp {
                        display_name: if display.is_empty() || display.starts_with('@') {
                            id.trim_end_matches(".exe").to_owned()
                        } else {
                            display
                        },
                        id,
                        path,
                        active,
                    },
                )
            })
            .collect())
    }
}
