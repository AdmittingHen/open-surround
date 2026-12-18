// SPDX-License-Identifier: AGPL-3.0-only
//! Screens and app windows on Windows and macOS (for screen placement).

use std::sync::Mutex;
use std::time::{Duration, Instant};

use automode::screens::{TrackedWindow, monitor_for};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

/// A monitor as the OS reports it (desktop coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    /// Stable id: `\\.\DISPLAY1` (Windows), `display-<id>` (macOS).
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

/// One visible app window.
pub(crate) struct RawWindow {
    pub pid: u32,
    pub monitor: String,
    pub active: bool,
}

/// Connected monitors.
pub fn monitors() -> Vec<Monitor> {
    #[cfg(windows)]
    {
        crate::winscreens::monitors()
    }
    #[cfg(target_os = "macos")]
    {
        crate::macscreens::monitors()
    }
}

fn platform_windows() -> Vec<RawWindow> {
    #[cfg(windows)]
    {
        crate::winscreens::windows()
    }
    #[cfg(target_os = "macos")]
    {
        crate::macscreens::windows()
    }
}

/// Window tracking, refreshed at most every 250 ms.
#[derive(Default)]
pub struct Tracker {
    cache: Mutex<Option<(Instant, Vec<TrackedWindow>)>>,
    sys: Mutex<Option<System>>,
    /// When the full process list was last read (it is only needed for
    /// parent lookups, which rarely change; reading it is costly).
    procs_at: Mutex<Option<Instant>>,
}

impl std::fmt::Debug for Tracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tracker").finish_non_exhaustive()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    fn with_sys<T>(&self, f: impl FnOnce(&mut System) -> T) -> Option<T> {
        let mut g = self.sys.lock().ok()?;
        if g.is_none() {
            *g = System::new().ok();
        }
        g.as_mut().map(f)
    }

    fn snapshot(&self) -> Vec<TrackedWindow> {
        if let Ok(c) = self.cache.lock()
            && let Some((at, w)) = c.as_ref()
            && at.elapsed() < Duration::from_millis(250)
        {
            return w.clone();
        }
        let raw = platform_windows();
        let pids: Vec<Pid> = raw.iter().map(|w| Pid::from_u32(w.pid)).collect();
        let names = self
            .with_sys(|sys| {
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&pids),
                    true,
                    ProcessRefreshKind::nothing(),
                );
                raw.iter()
                    .map(|w| {
                        sys.process(Pid::from_u32(w.pid))
                            .map(|p| p.name().to_string_lossy().into_owned())
                            .unwrap_or_default()
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let tracked: Vec<TrackedWindow> = raw
            .into_iter()
            .enumerate()
            .map(|(i, w)| TrackedWindow {
                pid: w.pid,
                app: names.get(i).cloned().unwrap_or_default(),
                class: String::new(),
                output: w.monitor,
                active: w.active,
            })
            .collect();
        if let Ok(mut c) = self.cache.lock() {
            *c = Some((Instant::now(), tracked.clone()));
        }
        tracked
    }

    /// `pid` and parents running the same program (browser audio
    /// services, game helper processes).
    fn same_app_pids(&self, pid: u32) -> Vec<u32> {
        let mut out = vec![pid];
        let stale = self
            .procs_at
            .lock()
            .map(|mut t| {
                let stale = t.is_none_or(|t| t.elapsed() > Duration::from_secs(5));
                if stale {
                    *t = Some(Instant::now());
                }
                stale
            })
            .unwrap_or(true);
        let _ = self.with_sys(|sys| {
            if stale || sys.process(Pid::from_u32(pid)).is_none() {
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::All,
                    true,
                    ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
                );
            }
            let Some(me) = sys.process(Pid::from_u32(pid)) else {
                return;
            };
            let name = me.name().to_os_string();
            let mut cur = me.parent();
            for _ in 0..8 {
                let Some(p) = cur.and_then(|p| sys.process(p)) else {
                    break;
                };
                if p.name() != name.as_os_str() {
                    break;
                }
                out.push(p.pid().as_u32());
                cur = p.parent();
            }
        });
        out
    }

    /// The monitor an app's audio belongs to.
    pub fn monitor_for(&self, pid: Option<u32>, app_id: &str) -> Option<String> {
        let windows = self.snapshot();
        let pids = pid.map(|p| self.same_app_pids(p)).unwrap_or_default();
        monitor_for(&windows, &pids, app_id)
    }
}
