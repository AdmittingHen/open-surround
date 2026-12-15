// SPDX-License-Identifier: AGPL-3.0-only
//! Installing the "Open Surround (Advanced)" driver (Windows Advanced mode).
//!
//! It is a root-enumerated device, so besides adding the driver package we
//! create the device node ourselves — what `devcon install` did, which
//! Windows 11 no longer ships: create a device with our hardware ID,
//! register it, then bind the INF to it.
//! Needs administrator rights and Windows test signing turned on.

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DICD_GENERATE_ID, DIF_REGISTERDEVICE, DIGCF_ALLCLASSES, DIGCF_PRESENT, DiUninstallDevice,
    HDEVINFO, INSTALLFLAG_FORCE, SP_DEVINFO_DATA, SPDRP_HARDWAREID, SetupDiCallClassInstaller,
    SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoW, SetupDiDestroyDeviceInfoList,
    SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW,
    SetupDiGetINFClassW, SetupDiSetDeviceRegistryPropertyW, UpdateDriverForPlugAndPlayDevicesW,
};
use windows::Win32::Foundation::HWND;
use windows_core::{GUID, HSTRING, PCWSTR, Result};

pub const HARDWARE_ID: &str = r"ROOT\OpenSurroundAudio";

/// UTF-16 multi-string ("id\0\0") as bytes, for SPDRP_HARDWAREID.
fn multi_sz_bytes(s: &str) -> Vec<u8> {
    let mut w: Vec<u16> = s.encode_utf16().collect();
    w.extend([0, 0]);
    w.iter().flat_map(|c| c.to_le_bytes()).collect()
}

/// Devices currently present with our hardware ID.
pub fn installed() -> bool {
    let mut found = false;
    let _ = for_each_ours(|_, _| found = true);
    found
}

fn for_each_ours(mut f: impl FnMut(HDEVINFO, &SP_DEVINFO_DATA)) -> Result<()> {
    // SAFETY: device list created and destroyed here; buffers sized.
    unsafe {
        let set =
            SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_ALLCLASSES | DIGCF_PRESENT)?;
        let mut i = 0;
        loop {
            let mut data = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(set, i, &mut data).is_err() {
                break;
            }
            i += 1;
            let mut buf = [0u8; 1024];
            if SetupDiGetDeviceRegistryPropertyW(
                set,
                &data,
                SPDRP_HARDWAREID,
                None,
                Some(&mut buf),
                None,
            )
            .is_ok()
            {
                let wide: Vec<u16> = buf
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_le_bytes(*b))
                    .collect();
                let ids = String::from_utf16_lossy(&wide);
                if ids
                    .split('\0')
                    .any(|id| id.eq_ignore_ascii_case(HARDWARE_ID))
                {
                    f(set, &data);
                }
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    Ok(())
}

/// Create the device (if missing) and install `inf_path` on it.
pub fn install(inf_path: &str) -> Result<()> {
    let inf = HSTRING::from(inf_path);
    if !installed() {
        // SAFETY: device info list created and destroyed here.
        unsafe {
            let mut class = GUID::zeroed();
            let mut class_name = [0u16; 64];
            SetupDiGetINFClassW(&inf, &mut class, &mut class_name, None)?;
            let set = SetupDiCreateDeviceInfoList(Some(&class as *const GUID), None)?;
            let mut data = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            let r = SetupDiCreateDeviceInfoW(
                set,
                PCWSTR(class_name.as_ptr()),
                &class,
                PCWSTR::null(),
                None,
                DICD_GENERATE_ID,
                Some(&mut data as *mut SP_DEVINFO_DATA),
            )
            .and_then(|()| {
                SetupDiSetDeviceRegistryPropertyW(
                    set,
                    &mut data,
                    SPDRP_HARDWAREID,
                    Some(&multi_sz_bytes(HARDWARE_ID)),
                )
            })
            .and_then(|()| {
                SetupDiCallClassInstaller(
                    DIF_REGISTERDEVICE,
                    set,
                    Some(&data as *const SP_DEVINFO_DATA),
                )
            });
            let _ = SetupDiDestroyDeviceInfoList(set);
            r?;
        }
    }
    // SAFETY: plain call with valid strings.
    unsafe {
        UpdateDriverForPlugAndPlayDevicesW(
            None,
            &HSTRING::from(HARDWARE_ID),
            &inf,
            INSTALLFLAG_FORCE,
            None,
        )
    }
}

/// Remove our device(s). The driver package itself is removed with
/// `pnputil /delete-driver` by the uninstall script.
pub fn uninstall() -> Result<()> {
    let mut result = Ok(());
    for_each_ours(|set, data| {
        // SAFETY: valid set/data from the enumeration.
        if let Err(e) = unsafe { DiUninstallDevice(HWND::default(), set, data, 0, None) } {
            result = Err(e);
        }
    })?;
    result
}
