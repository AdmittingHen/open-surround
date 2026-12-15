// SPDX-License-Identifier: AGPL-3.0-only
//! Registration and endpoint plumbing on a real Windows registry (CI runs
//! as administrator). Attach/detach runs too when the runner has a
//! playback device.
#![cfg(windows)]

use opensurround_apo::{apo_registry_path, clsid_string, endpoint, register, unregister};
use windows_registry::{CLASSES_ROOT, LOCAL_MACHINE};

#[test]
fn register_then_unregister() {
    register(r"C:\fake\opensurround_apo.dll").expect("register (needs admin)");
    let class = CLASSES_ROOT
        .open(format!(r"CLSID\{}\InprocServer32", clsid_string()))
        .expect("class key");
    assert_eq!(
        class.get_string("").unwrap(),
        r"C:\fake\opensurround_apo.dll"
    );
    assert_eq!(class.get_string("ThreadingModel").unwrap(), "Both");
    let apo = LOCAL_MACHINE.open(apo_registry_path()).expect("apo key");
    assert_eq!(apo.get_u32("NumAPOInterfaces").unwrap(), 1);
    unregister().expect("unregister");
    assert!(LOCAL_MACHINE.open(apo_registry_path()).is_err());
}

#[test]
fn take_ownership_of_a_key() {
    let path = r"SOFTWARE\OpenSurroundTest\Owned";
    LOCAL_MACHINE.create(path).expect("create");
    endpoint::take_ownership(path).expect("take ownership");
    let k = LOCAL_MACHINE
        .options()
        .read()
        .write()
        .open(path)
        .expect("writable");
    k.set_string("x", "y").expect("write");
    let _ = LOCAL_MACHINE.remove_tree(r"SOFTWARE\OpenSurroundTest");
}

#[test]
fn attach_and_detach_restore_the_device() {
    let devices = endpoint::list();
    eprintln!("{} playback endpoints", devices.len());
    let Some(dev) = devices.iter().find(|d| !d.attached) else {
        eprintln!("no playback device on this runner; skipping attach test");
        return;
    };
    let fx_path = format!(r"{}\{}\FxProperties", endpoint::RENDER_ROOT, dev.id);
    let before = LOCAL_MACHINE
        .open(&fx_path)
        .ok()
        .and_then(|k| k.get_string(endpoint::FX_ENDPOINT).ok());
    endpoint::attach(&dev.id).expect("attach");
    assert!(endpoint::is_attached(&dev.id));
    endpoint::detach(&dev.id).expect("detach");
    assert!(!endpoint::is_attached(&dev.id));
    let after = LOCAL_MACHINE
        .open(&fx_path)
        .ok()
        .and_then(|k| k.get_string(endpoint::FX_ENDPOINT).ok());
    assert_eq!(before, after, "original effect restored");
}
