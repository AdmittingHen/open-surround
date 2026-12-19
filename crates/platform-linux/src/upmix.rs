// SPDX-License-Identifier: AGPL-3.0-only
//! "Prevent system upmix" setting (Linux).
//!
//! PipeWire and PulseAudio can spread stereo streams into every channel of a
//! multichannel device. Open Surround needs stereo to stay stereo so it can
//! tell real surround from stereo. This writes small, clearly-labelled user
//! config files (and removes them again when the setting is turned off):
//!
//! - PipeWire: `~/.config/pipewire/{pipewire-pulse,client}.conf.d/90-opensurround-no-upmix.conf`
//! - PulseAudio: a marked block in `~/.config/pulse/daemon.conf`
//!
//! The sound server must be restarted for changes to apply
//! ([`restart_sound_server`]).

use std::path::{Path, PathBuf};
use std::process::Command;

const PW_FILE: &str = "90-opensurround-no-upmix.conf";
const PW_BODY: &str = "# Written by Open Surround (org.bennas.opensurround).\n\
# Keeps stereo streams stereo so Open Surround can detect real surround.\n\
# Turn off \"Prevent system upmix\" in Open Surround to remove this file.\n\
stream.properties = {\n    channelmix.upmix = false\n}\n";
const PA_BEGIN: &str = "; >>> Open Surround (org.bennas.opensurround): prevent upmix";
const PA_END: &str = "; <<< Open Surround";
/// Stereo stays on the front pair and mono on the center, instead of being
/// spread over every channel. (Turning remixing off altogether, as older
/// versions did, leaves mono apps silent.)
const PA_SETTING: &str = "remixing-use-all-sink-channels = no";

/// `text` without our marked block.
fn without_block(text: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in text.lines() {
        if line.starts_with(PA_BEGIN) {
            skipping = true;
            continue;
        }
        if skipping && line.starts_with(PA_END) {
            skipping = false;
            continue;
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Whether an older version's PulseAudio setting (which silences mono
/// apps) is installed and should be rewritten.
pub fn needs_update() -> bool {
    config_home().is_some_and(|b| needs_update_in(&b))
}

pub fn needs_update_in(base: &Path) -> bool {
    std::fs::read_to_string(base.join("pulse/daemon.conf")).is_ok_and(|t| {
        t.contains(PA_BEGIN) && !t.contains(&format!("{PA_BEGIN}\n{PA_SETTING}\n{PA_END}"))
    })
}

fn config_home() -> Option<PathBuf> {
    // Inside Flatpak, XDG_CONFIG_HOME points at the app's private folder;
    // the sound server reads the user's real ~/.config.
    if std::env::var_os("FLATPAK_ID").is_some() {
        return std::env::var_os("HOST_XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

fn pw_files(base: &Path) -> [PathBuf; 2] {
    [
        base.join("pipewire/pipewire-pulse.conf.d").join(PW_FILE),
        base.join("pipewire/client.conf.d").join(PW_FILE),
    ]
}

/// Whether our config is currently installed.
pub fn is_prevented() -> bool {
    config_home().is_some_and(|b| is_prevented_in(&b))
}

pub fn is_prevented_in(base: &Path) -> bool {
    pw_files(base).iter().all(|p| p.exists())
        && std::fs::read_to_string(base.join("pulse/daemon.conf"))
            .is_ok_and(|t| t.contains(PA_BEGIN))
}

/// Install or remove the configuration. Returns true if anything changed.
pub fn set_prevented(prevent: bool) -> std::io::Result<bool> {
    let base = config_home().ok_or_else(|| std::io::Error::other("no home directory"))?;
    set_prevented_in(&base, prevent)
}

pub fn set_prevented_in(base: &Path, prevent: bool) -> std::io::Result<bool> {
    let mut changed = false;
    for f in pw_files(base) {
        if prevent {
            if std::fs::read_to_string(&f).ok().as_deref() != Some(PW_BODY) {
                std::fs::create_dir_all(f.parent().expect("has parent"))?;
                std::fs::write(&f, PW_BODY)?;
                changed = true;
            }
        } else if f.exists() {
            std::fs::remove_file(&f)?;
            changed = true;
        }
    }
    let pa = base.join("pulse/daemon.conf");
    let current = std::fs::read_to_string(&pa).ok();
    let has_block = current.as_deref().is_some_and(|t| t.contains(PA_BEGIN));
    if prevent {
        // A user daemon.conf replaces the system one, so start from the
        // system file to keep distribution settings.
        let base_text = match &current {
            Some(t) => without_block(t),
            None => std::fs::read_to_string("/etc/pulse/daemon.conf").unwrap_or_default(),
        };
        let mut text = base_text;
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!("{PA_BEGIN}\n{PA_SETTING}\n{PA_END}\n"));
        // (Also replaces the block older versions wrote.)
        if current.as_deref() != Some(text.as_str()) {
            std::fs::create_dir_all(pa.parent().expect("has parent"))?;
            std::fs::write(&pa, text)?;
            changed = true;
        }
    } else if has_block {
        std::fs::write(&pa, without_block(&current.unwrap_or_default()))?;
        changed = true;
    }
    Ok(changed)
}

/// Restart the user's sound server so config changes apply. Audio stops for
/// a moment; Open Surround reconnects automatically.
pub fn restart_sound_server() -> Result<(), String> {
    let pw = Command::new("systemctl")
        .args([
            "--user",
            "try-restart",
            "pipewire.service",
            "pipewire-pulse.service",
            "wireplumber.service",
        ])
        .status();
    if pw.is_ok_and(|s| s.success()) {
        return Ok(());
    }
    // Plain PulseAudio: stop it, then start it again explicitly
    // (autospawn may be disabled, and there may be no systemd user session).
    let killed = Command::new("pulseaudio")
        .arg("-k")
        .status()
        .map_err(|e| format!("could not restart the sound server: {e}"))?;
    if !killed.success() {
        return Err("could not restart the sound server".into());
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    match Command::new("pulseaudio").arg("--start").status() {
        Ok(s) if s.success() => Ok(()),
        Ok(_) => Err("the sound server stopped but did not start again".into()),
        Err(e) => Err(format!("could not start the sound server: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_and_remove_cleanly() {
        let base = std::env::temp_dir().join(format!("os-upmix-{}", std::process::id()));
        std::fs::create_dir_all(base.join("pulse")).unwrap();
        std::fs::write(
            base.join("pulse/daemon.conf"),
            "default-sample-rate = 48000\n",
        )
        .unwrap();
        assert!(!is_prevented_in(&base));
        assert!(set_prevented_in(&base, true).unwrap());
        assert!(is_prevented_in(&base));
        assert!(!set_prevented_in(&base, true).unwrap(), "idempotent");
        let pa = std::fs::read_to_string(base.join("pulse/daemon.conf")).unwrap();
        assert!(pa.contains("default-sample-rate = 48000") && pa.contains(PA_SETTING));
        assert!(!pa.contains("enable-remixing"), "mono must keep playing");
        assert!(!needs_update_in(&base));
        assert!(set_prevented_in(&base, false).unwrap());
        assert!(!is_prevented_in(&base));
        let pa = std::fs::read_to_string(base.join("pulse/daemon.conf")).unwrap();
        assert_eq!(
            pa, "default-sample-rate = 48000\n",
            "user file restored exactly"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_old_setting_that_silenced_mono_is_replaced() {
        let base = std::env::temp_dir().join(format!("os-upmix-old-{}", std::process::id()));
        std::fs::create_dir_all(base.join("pulse")).unwrap();
        for f in pw_files(&base) {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, PW_BODY).unwrap();
        }
        std::fs::write(
            base.join("pulse/daemon.conf"),
            format!("default-sample-rate = 48000\n{PA_BEGIN}\nenable-remixing = no\n{PA_END}\n"),
        )
        .unwrap();
        assert!(is_prevented_in(&base));
        assert!(needs_update_in(&base));
        assert!(set_prevented_in(&base, true).unwrap());
        let pa = std::fs::read_to_string(base.join("pulse/daemon.conf")).unwrap();
        assert_eq!(
            pa,
            format!("default-sample-rate = 48000\n{PA_BEGIN}\n{PA_SETTING}\n{PA_END}\n")
        );
        assert!(!needs_update_in(&base));
        let _ = std::fs::remove_dir_all(&base);
    }
}
