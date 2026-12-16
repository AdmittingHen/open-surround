// SPDX-License-Identifier: AGPL-3.0-only
//! macOS: which apps are playing to the Open Surround device (Auto mode).
//!
//! Uses Core Audio process objects (macOS 14.4+): the system object lists
//! every process using audio; each reports its PID, bundle ID, whether it
//! is producing output and which devices it plays to.
//!
//! This is the only `unsafe` code in Open Surround's own crates: plain C
//! calls into CoreAudio / CoreFoundation with sizes checked on every call.
#![allow(unsafe_code)]

use std::ffi::c_void;

use automode::PlayingApp;

const fn fourcc(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

const SYSTEM_OBJECT: u32 = 1;
const SCOPE_GLOBAL: u32 = fourcc(b"glob");
const SCOPE_OUTPUT: u32 = fourcc(b"outp");
const ELEMENT_MAIN: u32 = 0;
const HW_DEVICES: u32 = fourcc(b"dev#");
const HW_PROCESS_LIST: u32 = fourcc(b"prs#");
const DEVICE_UID: u32 = fourcc(b"uid ");
const PROC_PID: u32 = fourcc(b"ppid");
const PROC_BUNDLE_ID: u32 = fourcc(b"pbid");
const PROC_RUNNING_OUTPUT: u32 = fourcc(b"piro");
const PROC_DEVICES: u32 = fourcc(b"pdv#");
const CF_UTF8: u32 = 0x0800_0100;

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

type CFStringRef = *const c_void;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        id: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        out_size: *mut u32,
    ) -> i32;
    fn AudioObjectGetPropertyData(
        id: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        io_size: *mut u32,
        out: *mut c_void,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringGetLength(s: CFStringRef) -> isize;
    fn CFStringGetMaximumSizeForEncoding(len: isize, encoding: u32) -> isize;
    fn CFStringGetCString(s: CFStringRef, buf: *mut u8, size: isize, encoding: u32) -> u8;
    fn CFRelease(obj: *const c_void);
}

fn addr(selector: u32, scope: u32) -> Address {
    Address {
        selector,
        scope,
        element: ELEMENT_MAIN,
    }
}

/// Read an array of u32 (object IDs) from a property.
fn u32_list(id: u32, a: &Address) -> Option<Vec<u32>> {
    let mut size = 0u32;
    // SAFETY: valid address struct, no qualifier, out pointer to a u32.
    let st = unsafe { AudioObjectGetPropertyDataSize(id, a, 0, std::ptr::null(), &mut size) };
    if st != 0 {
        return None;
    }
    let n = size as usize / 4;
    let mut v = vec![0u32; n];
    let mut io = (n * 4) as u32;
    // SAFETY: the buffer holds exactly `io` bytes.
    let st = unsafe {
        AudioObjectGetPropertyData(id, a, 0, std::ptr::null(), &mut io, v.as_mut_ptr().cast())
    };
    if st != 0 {
        return None;
    }
    v.truncate(io as usize / 4);
    Some(v)
}

fn u32_value(id: u32, a: &Address) -> Option<u32> {
    let mut v = 0u32;
    let mut io = 4u32;
    // SAFETY: a 4-byte out buffer with its size.
    let st = unsafe {
        AudioObjectGetPropertyData(
            id,
            a,
            0,
            std::ptr::null(),
            &mut io,
            (&mut v as *mut u32).cast(),
        )
    };
    (st == 0 && io == 4).then_some(v)
}

fn string_value(id: u32, a: &Address) -> Option<String> {
    let mut s: CFStringRef = std::ptr::null();
    let mut io = std::mem::size_of::<CFStringRef>() as u32;
    // SAFETY: out buffer is one CFStringRef; we own the returned reference.
    let st = unsafe {
        AudioObjectGetPropertyData(
            id,
            a,
            0,
            std::ptr::null(),
            &mut io,
            (&mut s as *mut CFStringRef).cast(),
        )
    };
    if st != 0 || s.is_null() {
        return None;
    }
    // SAFETY: `s` is a valid CFString until released below.
    unsafe {
        let len = CFStringGetLength(s);
        let cap = CFStringGetMaximumSizeForEncoding(len, CF_UTF8) + 1;
        let mut buf = vec![0u8; cap.max(1) as usize];
        let ok = CFStringGetCString(s, buf.as_mut_ptr(), cap, CF_UTF8);
        CFRelease(s);
        (ok != 0).then(|| {
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            String::from_utf8_lossy(&buf[..end]).into_owned()
        })
    }
}

/// Core Audio object ID of the device whose UID starts with `uid_prefix`.
pub fn device_id(uid_prefix: &str) -> Option<u32> {
    u32_list(SYSTEM_OBJECT, &addr(HW_DEVICES, SCOPE_GLOBAL))?
        .into_iter()
        .find(|d| {
            string_value(*d, &addr(DEVICE_UID, SCOPE_GLOBAL))
                .is_some_and(|u| u.starts_with(uid_prefix))
        })
}

/// Full UID of the device whose UID starts with `uid_prefix`.
pub fn device_uid(uid_prefix: &str) -> Option<String> {
    u32_list(SYSTEM_OBJECT, &addr(HW_DEVICES, SCOPE_GLOBAL))?
        .into_iter()
        .filter_map(|d| string_value(d, &addr(DEVICE_UID, SCOPE_GLOBAL)))
        .find(|u| u.starts_with(uid_prefix))
}

/// The UID prefix of the Open Surround device.
pub const DEVICE_UID_PREFIX: &str = "Open Surround_UID";

/// A tap's stream format: sample rate, channels, and whether each channel
/// has its own buffer.
pub fn tap_format(tap: u32) -> Option<(f64, u32, bool)> {
    #[repr(C)]
    #[derive(Default)]
    struct Asbd {
        rate: f64,
        format_id: u32,
        flags: u32,
        bytes_per_packet: u32,
        frames_per_packet: u32,
        bytes_per_frame: u32,
        channels: u32,
        bits: u32,
        reserved: u32,
    }
    const TAP_FORMAT: u32 = fourcc(b"tfmt");
    const NON_INTERLEAVED: u32 = 1 << 5;
    let mut f = Asbd::default();
    let mut io = std::mem::size_of::<Asbd>() as u32;
    // SAFETY: out buffer is one AudioStreamBasicDescription with its size.
    let st = unsafe {
        AudioObjectGetPropertyData(
            tap,
            &addr(TAP_FORMAT, SCOPE_GLOBAL),
            0,
            std::ptr::null(),
            &mut io,
            (&mut f as *mut Asbd).cast(),
        )
    };
    (st == 0 && f.channels > 0).then_some((f.rate, f.channels, f.flags & NON_INTERLEAVED != 0))
}

/// Apps playing to the Open Surround device (UID "Open Surround_UID").
pub fn playing_apps() -> Vec<PlayingApp> {
    app_processes().into_iter().map(|(_, _, a)| a).collect()
}

/// Apps playing to the Open Surround device: pid, Core Audio process
/// object, and the app.
pub fn app_processes() -> Vec<(u32, u32, PlayingApp)> {
    let Some(ours) = device_id(DEVICE_UID_PREFIX) else {
        return Vec::new();
    };
    let Some(procs) = u32_list(SYSTEM_OBJECT, &addr(HW_PROCESS_LIST, SCOPE_GLOBAL)) else {
        // Older than macOS 14.4: no process objects.
        return Vec::new();
    };
    let me = std::process::id();
    let mut found = Vec::new();
    for p in procs {
        let devices = u32_list(p, &addr(PROC_DEVICES, SCOPE_OUTPUT)).unwrap_or_default();
        if !devices.contains(&ours) {
            continue;
        }
        let Some(pid) = u32_value(p, &addr(PROC_PID, SCOPE_GLOBAL)) else {
            continue;
        };
        if pid == me {
            continue;
        }
        let active = u32_value(p, &addr(PROC_RUNNING_OUTPUT, SCOPE_GLOBAL)).unwrap_or(0) != 0;
        let bundle = string_value(p, &addr(PROC_BUNDLE_ID, SCOPE_GLOBAL)).unwrap_or_default();
        found.push((pid, p, bundle, active));
    }

    let pids: Vec<sysinfo::Pid> = found
        .iter()
        .map(|(pid, ..)| sysinfo::Pid::from_u32(*pid))
        .collect();
    let mut sys = sysinfo::System::new().ok();
    if let Some(sys) = sys.as_mut() {
        sys.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&pids),
            true,
            sysinfo::ProcessRefreshKind::nothing().with_exe(sysinfo::UpdateKind::Always),
        );
    }
    found
        .into_iter()
        .map(|(pid, object, bundle, active)| {
            let proc = sys
                .as_ref()
                .and_then(|s| s.process(sysinfo::Pid::from_u32(pid)));
            let name = proc
                .map(|p| p.name().to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("pid {pid}"));
            let app = PlayingApp {
                // The known-apps list matches macOS apps by bundle ID.
                id: if bundle.is_empty() {
                    name.clone()
                } else {
                    bundle
                },
                display_name: name,
                path: proc
                    .and_then(|p| p.exe())
                    .map(|p| p.to_string_lossy().into_owned()),
                active,
            };
            (pid, object, app)
        })
        .collect()
}
