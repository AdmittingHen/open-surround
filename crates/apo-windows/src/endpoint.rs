// SPDX-License-Identifier: AGPL-3.0-only
//! Attaching the APO to a playback device (Direct mode install).
//!
//! Each playback endpoint lists its effects in
//! `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\{id}\FxProperties`.
//! We set our class as the endpoint effect (EFX), keeping the previous
//! values in `HKLM\SOFTWARE\OpenSurround\DirectBackup\{id}` so uninstalling
//! restores the device exactly. Windows protects these keys, so an
//! administrator process first takes ownership (as Equalizer APO does).
//! All functions need administrator rights.

use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LUID, LocalFree};
use windows::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, SE_REGISTRY_KEY,
    SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_GROUP, TRUSTEE_IS_SID, TRUSTEE_W,
};
use windows::Win32::Security::{
    ACL, AdjustTokenPrivileges, CONTAINER_INHERIT_ACE, CreateWellKnownSid,
    DACL_SECURITY_INFORMATION, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME,
    SE_TAKE_OWNERSHIP_NAME, SECURITY_MAX_SID_SIZE, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
    TOKEN_QUERY, WinBuiltinAdministratorsSid,
};
use windows::Win32::System::Registry::KEY_ALL_ACCESS;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_core::{HSTRING, PWSTR, Result};
use windows_registry::LOCAL_MACHINE;

use crate::clsid_string;

pub const RENDER_ROOT: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render";
const BACKUP_ROOT: &str = r"SOFTWARE\OpenSurround\DirectBackup";

/// PKEY_FX_EndpointEffectClsid (Windows 8.1+).
pub const FX_ENDPOINT: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},7";
/// PKEY_CompositeFX_EndpointEffectClsid (Windows 10 1803+, multi-string).
pub const FX_COMPOSITE_ENDPOINT: &str = "{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},15";
/// PKEY_EFX_ProcessingModes_Supported_For_Streaming.
pub const EFX_MODES: &str = "{d3993a3f-99c2-4402-b5ec-a92a0367664b},7";
/// AUDIO_SIGNALPROCESSINGMODE_DEFAULT.
pub const MODE_DEFAULT: &str = "{c18e2f7e-933d-4965-b7d1-1eef228d2af3}";

const FRIENDLY_NAME: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},14";
const FRIENDLY_DESC: &str = "{a45c254e-df1c-4efd-8020-67d146a850e0},2";
const FRIENDLY_ADAPTER: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";

/// A playback device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The `{guid}` key name under `Render`.
    pub id: String,
    pub name: String,
    pub active: bool,
    pub attached: bool,
}

/// Playback devices Windows knows about.
pub fn list() -> Vec<Endpoint> {
    let Ok(root) = LOCAL_MACHINE.open(RENDER_ROOT) else {
        return Vec::new();
    };
    let Ok(keys) = root.keys() else {
        return Vec::new();
    };
    keys.filter_map(|id| {
        let key = root.open(&id).ok()?;
        // DEVICE_STATE_ACTIVE = 1
        let active = key
            .get_u32("DeviceState")
            .map(|s| s & 0xf == 1)
            .unwrap_or(false);
        let props = key.open("Properties").ok();
        let desc = props
            .as_ref()
            .and_then(|p| p.get_string(FRIENDLY_DESC).ok());
        let adapter = props
            .as_ref()
            .and_then(|p| p.get_string(FRIENDLY_ADAPTER).ok());
        let full = props
            .as_ref()
            .and_then(|p| p.get_string(FRIENDLY_NAME).ok());
        let name = match (desc, adapter) {
            _ if full.is_some() => full.unwrap_or_default(),
            (Some(d), Some(a)) => format!("{d} ({a})"),
            (Some(d), None) => d,
            (None, _) => id.clone(),
        };
        let attached = is_attached(&id);
        Some(Endpoint {
            id,
            name,
            active,
            attached,
        })
    })
    .collect()
}

/// Whether our APO is set on this endpoint.
pub fn is_attached(id: &str) -> bool {
    let ours = clsid_string().to_lowercase();
    let Ok(fx) = LOCAL_MACHINE.open(format!(r"{RENDER_ROOT}\{id}\FxProperties")) else {
        return false;
    };
    let single = fx
        .get_string(FX_ENDPOINT)
        .is_ok_and(|v| v.to_lowercase() == ours);
    let composite = fx
        .get_multi_string(FX_COMPOSITE_ENDPOINT)
        .is_ok_and(|v| v.iter().any(|c| c.to_lowercase() == ours));
    single || composite
}

/// Enable a privilege on our process token (needs administrator rights).
fn enable_privilege(name: windows_core::PCWSTR) -> Result<()> {
    // SAFETY: standard token calls with valid out pointers; handle closed.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )?;
        let mut luid = LUID::default();
        let r =
            LookupPrivilegeValueW(windows_core::PCWSTR::null(), name, &mut luid).and_then(|()| {
                let tp = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: luid,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                AdjustTokenPrivileges(
                    token,
                    false,
                    Some(&tp as *const TOKEN_PRIVILEGES),
                    0,
                    None,
                    None,
                )
            });
        let _ = CloseHandle(token);
        r
    }
}

/// Make the Administrators group owner of `path` (under HKLM) and give it
/// full control, so we can write the key.
pub fn take_ownership(path: &str) -> Result<()> {
    enable_privilege(SE_TAKE_OWNERSHIP_NAME)?;
    enable_privilege(SE_RESTORE_NAME)?;
    let object = HSTRING::from(format!(r"MACHINE\{path}"));
    // SAFETY: SID buffer sized to the maximum; ACL memory freed with LocalFree.
    unsafe {
        let mut sid_buf = [0u8; SECURITY_MAX_SID_SIZE as usize];
        let sid = PSID(sid_buf.as_mut_ptr().cast());
        let mut size = SECURITY_MAX_SID_SIZE;
        CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(sid), &mut size)?;

        SetNamedSecurityInfoW(
            &object,
            SE_REGISTRY_KEY,
            OWNER_SECURITY_INFORMATION,
            Some(sid),
            None,
            None,
            None,
        )
        .to_hresult()
        .ok()?;

        let mut old_dacl: *mut ACL = std::ptr::null_mut();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        GetNamedSecurityInfoW(
            &object,
            SE_REGISTRY_KEY,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(&mut old_dacl as *mut *mut ACL),
            None,
            &mut sd,
        )
        .to_hresult()
        .ok()?;
        let access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: KEY_ALL_ACCESS.0,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: CONTAINER_INHERIT_ACE,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: std::ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_GROUP,
                ptstrName: PWSTR(sid.0.cast()),
            },
        };
        let mut new_dacl: *mut ACL = std::ptr::null_mut();
        let r = SetEntriesInAclW(Some(&[access]), Some(old_dacl as *const ACL), &mut new_dacl)
            .to_hresult()
            .ok()
            .and_then(|()| {
                SetNamedSecurityInfoW(
                    &object,
                    SE_REGISTRY_KEY,
                    DACL_SECURITY_INFORMATION,
                    None,
                    None,
                    Some(new_dacl as *const ACL),
                    None,
                )
                .to_hresult()
                .ok()
            });
        if !new_dacl.is_null() {
            let _ = LocalFree(Some(HLOCAL(new_dacl.cast())));
        }
        if !sd.0.is_null() {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
        r
    }
}

fn fx_path(id: &str) -> String {
    format!(r"{RENDER_ROOT}\{id}\FxProperties")
}

/// Set Open Surround as the endpoint effect on device `id`.
pub fn attach(id: &str) -> Result<()> {
    let path = fx_path(id);
    // The key may not exist yet on devices without any effects.
    if LOCAL_MACHINE.open(&path).is_err() {
        take_ownership(&format!(r"{RENDER_ROOT}\{id}"))?;
        LOCAL_MACHINE.create(&path)?;
    }
    take_ownership(&path)?;
    let fx = LOCAL_MACHINE.options().read().write().open(&path)?;

    // Back up what's there (once), so detach can restore it.
    let backup = LOCAL_MACHINE.create(format!(r"{BACKUP_ROOT}\{id}"))?;
    if backup.get_u32("Saved").is_err() {
        match fx.get_string(FX_ENDPOINT) {
            Ok(v) => backup.set_string("Endpoint", &v)?,
            Err(_) => backup.set_string("Endpoint", "")?,
        }
        if let Ok(v) = fx.get_multi_string(FX_COMPOSITE_ENDPOINT) {
            let refs: Vec<&str> = v.iter().map(String::as_str).collect();
            backup.set_multi_string("Composite", &refs)?;
        }
        if let Ok(v) = fx.get_multi_string(EFX_MODES) {
            let refs: Vec<&str> = v.iter().map(String::as_str).collect();
            backup.set_multi_string("Modes", &refs)?;
        }
        backup.set_u32("Saved", 1)?;
    }

    let ours = clsid_string();
    fx.set_string(FX_ENDPOINT, &ours)?;
    // Newer drivers use the composite list: put ours first, keep theirs.
    if let Ok(list) = fx.get_multi_string(FX_COMPOSITE_ENDPOINT) {
        let mut v: Vec<&str> = vec![ours.as_str()];
        v.extend(
            list.iter()
                .map(String::as_str)
                .filter(|c| !c.eq_ignore_ascii_case(&ours)),
        );
        fx.set_multi_string(FX_COMPOSITE_ENDPOINT, &v)?;
    }
    let mut modes = fx.get_multi_string(EFX_MODES).unwrap_or_default();
    if !modes.iter().any(|m| m.eq_ignore_ascii_case(MODE_DEFAULT)) {
        modes.push(MODE_DEFAULT.to_owned());
    }
    let refs: Vec<&str> = modes.iter().map(String::as_str).collect();
    fx.set_multi_string(EFX_MODES, &refs)?;
    Ok(())
}

/// Restore device `id` to how it was before [`attach`].
pub fn detach(id: &str) -> Result<()> {
    let path = fx_path(id);
    let backup_path = format!(r"{BACKUP_ROOT}\{id}");
    let Ok(backup) = LOCAL_MACHINE.open(&backup_path) else {
        return Ok(());
    };
    take_ownership(&path)?;
    let fx = LOCAL_MACHINE.options().read().write().open(&path)?;
    match backup.get_string("Endpoint") {
        Ok(v) if !v.is_empty() => fx.set_string(FX_ENDPOINT, &v)?,
        _ => {
            let _ = fx.remove_value(FX_ENDPOINT);
        }
    }
    match backup.get_multi_string("Composite") {
        Ok(v) => {
            let refs: Vec<&str> = v.iter().map(String::as_str).collect();
            fx.set_multi_string(FX_COMPOSITE_ENDPOINT, &refs)?;
        }
        Err(_) => {
            // We never add a composite list ourselves; strip us if present.
            if let Ok(list) = fx.get_multi_string(FX_COMPOSITE_ENDPOINT) {
                let ours = clsid_string();
                let keep: Vec<&str> = list
                    .iter()
                    .map(String::as_str)
                    .filter(|c| !c.eq_ignore_ascii_case(&ours))
                    .collect();
                fx.set_multi_string(FX_COMPOSITE_ENDPOINT, &keep)?;
            }
        }
    }
    match backup.get_multi_string("Modes") {
        Ok(v) => {
            let refs: Vec<&str> = v.iter().map(String::as_str).collect();
            fx.set_multi_string(EFX_MODES, &refs)?;
        }
        Err(_) => {
            let _ = fx.remove_value(EFX_MODES);
        }
    }
    let _ = LOCAL_MACHINE.remove_tree(&backup_path);
    Ok(())
}

/// Restart the Windows audio service so endpoint changes take effect.
pub fn restart_audio_service() -> std::io::Result<bool> {
    let status = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Restart-Service -Name Audiosrv -Force",
        ])
        .status()?;
    Ok(status.success())
}
