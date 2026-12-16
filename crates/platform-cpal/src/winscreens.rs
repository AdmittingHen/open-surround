// SPDX-License-Identifier: AGPL-3.0-only
//! Windows screens and app windows (for screen placement): monitors from
//! `EnumDisplayMonitors`, windows from `EnumWindows`.
#![allow(unsafe_code)]

use std::sync::Mutex;
use std::time::{Duration, Instant};

use automode::screens::{TrackedWindow, monitor_for};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PCWSTR};

/// A monitor as Windows reports it (desktop pixels).
#[derive(Debug, Clone, PartialEq)]
pub struct Monitor {
    /// `\\.\DISPLAY1`.
    pub id: String,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
}

fn wide(s: &[u16]) -> String {
    let end = s.iter().position(|c| *c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

fn info(h: HMONITOR) -> Option<Monitor> {
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `mi` is a MONITORINFOEXW with cbSize set, as the API requires.
    let ok = unsafe { GetMonitorInfoW(h, (&raw mut mi).cast::<MONITORINFO>()) };
    if !ok.as_bool() {
        return None;
    }
    let id = wide(&mi.szDevice);
    let mut dd = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    // SAFETY: `szDevice` is NUL-terminated; `dd.cb` is set.
    let described =
        unsafe { EnumDisplayDevicesW(PCWSTR(mi.szDevice.as_ptr()), 0, &raw mut dd, 0) }.as_bool();
    let model = described
        .then(|| wide(&dd.DeviceString))
        .filter(|s| !s.is_empty());
    let short = id.trim_start_matches(r"\\.\").to_owned();
    let r = mi.monitorInfo.rcMonitor;
    Some(Monitor {
        name: model.map_or_else(|| short.clone(), |m| format!("{m} ({short})")),
        id,
        x: r.left,
        y: r.top,
        width: (r.right - r.left).max(1),
        height: (r.bottom - r.top).max(1),
        primary: mi.monitorInfo.dwFlags & 1 != 0,
    })
}

unsafe extern "system" fn on_monitor(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the `&mut Vec<Monitor>` passed to EnumDisplayMonitors
    // below, alive for the whole (synchronous) enumeration.
    let out = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
    if let Some(m) = info(h) {
        out.push(m);
    }
    BOOL(1)
}

/// Connected monitors.
pub fn monitors() -> Vec<Monitor> {
    let mut out: Vec<Monitor> = Vec::new();
    // SAFETY: the callback only touches `out` during this call.
    let _ =
        unsafe { EnumDisplayMonitors(None, None, Some(on_monitor), LPARAM(&raw mut out as isize)) };
    out
}

struct RawWindow {
    pid: u32,
    monitor: String,
    active: bool,
}

unsafe extern "system" fn on_window(hwnd: HWND, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the `&mut (Vec<RawWindow>, HWND)` passed to
    // EnumWindows below, alive for the whole (synchronous) enumeration.
    let (out, foreground) = unsafe { &mut *(data.0 as *mut (Vec<RawWindow>, HWND)) };
    // SAFETY: plain queries on a window handle Windows just gave us.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }
        if GetWindow(hwnd, GW_OWNER).is_ok() {
            return BOOL(1);
        }
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return BOOL(1);
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        let Some(m) = info(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) else {
            return BOOL(1);
        };
        out.push(RawWindow {
            pid,
            monitor: m.id,
            active: hwnd == *foreground,
        });
    }
    BOOL(1)
}

fn windows() -> Vec<RawWindow> {
    // SAFETY: no preconditions.
    let fg = unsafe { GetForegroundWindow() };
    let mut data = (Vec::new(), fg);
    // SAFETY: the callback only touches `data` during this call.
    let _ = unsafe { EnumWindows(Some(on_window), LPARAM(&raw mut data as isize)) };
    data.0
}

/// Window tracking, refreshed at most every 250 ms.
#[derive(Default)]
pub struct Tracker {
    cache: Mutex<Option<(Instant, Vec<TrackedWindow>)>>,
    sys: Mutex<Option<System>>,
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
        let raw = windows();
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
        let _ = self.with_sys(|sys| {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
            );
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
