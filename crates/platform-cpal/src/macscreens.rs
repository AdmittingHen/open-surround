// SPDX-License-Identifier: AGPL-3.0-only
//! macOS screens and app windows (for screen placement): displays from
//! Core Graphics, windows from `CGWindowListCopyWindowInfo` (owner and
//! bounds need no permission).
#![allow(unsafe_code)]

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayBounds, CGDisplayIsBuiltin, CGGetActiveDisplayList,
    CGMainDisplayID, CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString};

use crate::screens::{Monitor, RawWindow};

fn display_ids() -> Vec<CGDirectDisplayID> {
    let mut ids = [0 as CGDirectDisplayID; 16];
    let mut n = 0u32;
    // SAFETY: the buffer holds 16 IDs and we pass that capacity.
    let err = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &raw mut n) };
    if err.0 != 0 {
        return Vec::new();
    }
    ids[..(n as usize).min(16)].to_vec()
}

/// Connected displays.
pub fn monitors() -> Vec<Monitor> {
    let main = CGMainDisplayID();
    let mut external = 0;
    display_ids()
        .into_iter()
        .map(|id| {
            let b = CGDisplayBounds(id);
            let name = if CGDisplayIsBuiltin(id) {
                "Built-in display".to_owned()
            } else {
                external += 1;
                format!("External display {external}")
            };
            Monitor {
                id: format!("display-{id}"),
                name,
                x: b.origin.x.round() as i32,
                y: b.origin.y.round() as i32,
                width: b.size.width.round().max(1.0) as i32,
                height: b.size.height.round().max(1.0) as i32,
                primary: id == main,
            }
        })
        .collect()
}

/// A value of a Core Graphics dictionary (untyped: CF bridged).
fn value(d: &NSDictionary, key: &str) -> Option<Retained<AnyObject>> {
    let k = NSString::from_str(key);
    let k: &AnyObject = k.as_ref();
    d.objectForKey(k)
}

fn number(d: &NSDictionary, key: &str) -> Option<f64> {
    value(d, key)?
        .downcast_ref::<NSNumber>()
        .map(NSNumber::as_f64)
}

/// On-screen app windows, front to back.
pub(crate) fn windows() -> Vec<RawWindow> {
    let displays: Vec<Monitor> = monitors();
    let Some(list) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        kCGNullWindowID,
    ) else {
        return Vec::new();
    };
    // SAFETY: CFArray of CFDictionary is toll-free bridged to NSArray of
    // NSDictionary; `list` stays alive while `arr` is used.
    let arr: &NSArray<NSDictionary> = unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast() };
    let mut out = Vec::new();
    let mut front_seen = false;
    for d in arr.iter() {
        // Layer 0 = normal app windows (menus, docks and overlays are higher).
        if number(&d, "kCGWindowLayer").is_none_or(|l| l != 0.0) {
            continue;
        }
        let Some(pid) = number(&d, "kCGWindowOwnerPID") else {
            continue;
        };
        let Some(bounds) = value(&d, "kCGWindowBounds") else {
            continue;
        };
        // SAFETY: Core Graphics documents kCGWindowBounds as a dictionary.
        let bounds: &NSDictionary = unsafe { &*Retained::as_ptr(&bounds).cast() };
        let (Some(x), Some(y), Some(w), Some(h)) = (
            number(bounds, "X"),
            number(bounds, "Y"),
            number(bounds, "Width"),
            number(bounds, "Height"),
        ) else {
            continue;
        };
        if w < 50.0 || h < 50.0 {
            continue;
        }
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let Some(m) = displays.iter().find(|m| {
            cx >= f64::from(m.x)
                && cx < f64::from(m.x + m.width)
                && cy >= f64::from(m.y)
                && cy < f64::from(m.y + m.height)
        }) else {
            continue;
        };
        out.push(RawWindow {
            pid: pid as u32,
            monitor: m.id.clone(),
            // The list runs front to back: the first app window is focused.
            active: !front_seen,
        });
        front_seen = true;
    }
    out
}
