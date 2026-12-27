// SPDX-License-Identifier: AGPL-3.0-only
//! Following a Windows output device's own volume (its slider, the volume
//! keys, mute).
//!
//! In per-app mode each app is captured straight from the app (process
//! loopback), which is before Windows applies the device's volume, so
//! turning the Open Surround device (e.g. CABLE Input) down did nothing.
//! This reads that volume and hands on the gain Windows would have
//! applied, which the mixer applies to the whole output.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// Watches a playback device's volume until dropped.
pub struct EndpointVolume {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for EndpointVolume {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EndpointVolume")
    }
}

impl EndpointVolume {
    /// Start watching the playback device `device_name`; `on_change` gets
    /// the linear gain (0 when muted) now and whenever it changes. `None`
    /// where there is nothing to watch (not Windows).
    pub fn start(device_name: &str, on_change: impl Fn(f32) + Send + 'static) -> Option<Self> {
        #[cfg(windows)]
        {
            let stop = Arc::new(AtomicBool::new(false));
            let s = stop.clone();
            let name = device_name.to_owned();
            let thread = std::thread::Builder::new()
                .name("os-device-volume".into())
                .spawn(move || imp::watch(&name, &s, &on_change))
                .ok()?;
            Some(Self {
                stop,
                thread: Some(thread),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (device_name, on_change);
            None
        }
    }
}

impl Drop for EndpointVolume {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The gain Windows applies for a device volume: its level in dB, nothing
/// when muted or with the slider at the bottom.
pub fn gain_for(level_db: f32, slider: f32, muted: bool) -> f32 {
    if muted || slider <= 0.001 || !level_db.is_finite() {
        0.0
    } else {
        10f32.powf(level_db / 20.0).clamp(0.0, 1.0)
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use wasapi::{DeviceEnumerator, Direction};
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator};
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    use windows::core::PCWSTR;

    fn open(name: &str) -> Result<IAudioEndpointVolume, String> {
        let err = |e: wasapi::WasapiError| e.to_string();
        let id = DeviceEnumerator::new()
            .map_err(err)?
            .get_device_collection(Direction::Render)
            .map_err(err)?
            .get_device_with_name(name)
            .map_err(err)?
            .get_id()
            .map_err(err)?;
        let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
        // SAFETY: plain COM calls on this thread (COM initialised by the
        // caller); `wide` outlives the call that reads it.
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| e.to_string())?;
            let dev = en
                .GetDevice(PCWSTR(wide.as_ptr()))
                .map_err(|e| e.to_string())?;
            dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                .map_err(|e| e.to_string())
        }
    }

    pub(super) fn watch(name: &str, stop: &AtomicBool, on_change: &dyn Fn(f32)) {
        let _ = wasapi::initialize_mta();
        let mut endpoint: Option<IAudioEndpointVolume> = None;
        let mut last = -1.0f32;
        let mut retry = 0u32;
        while !stop.load(Ordering::Relaxed) {
            if endpoint.is_none() && retry == 0 {
                endpoint = open(name).ok();
                // Device missing: look again in a couple of seconds.
                retry = if endpoint.is_some() { 0 } else { 40 };
            }
            retry = retry.saturating_sub(1);
            if let Some(v) = &endpoint {
                // SAFETY: COM calls on the thread that created `v`.
                let read = unsafe {
                    (
                        v.GetMasterVolumeLevel(),
                        v.GetMasterVolumeLevelScalar(),
                        v.GetMute(),
                    )
                };
                match read {
                    (Ok(db), Ok(slider), Ok(muted)) => {
                        let g = super::gain_for(db, slider, muted.as_bool());
                        if (g - last).abs() > 1e-4 {
                            on_change(g);
                            last = g;
                        }
                    }
                    // The device went away; find it again.
                    _ => endpoint = None,
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::gain_for;

    #[test]
    fn gain_follows_the_device_level_and_mute() {
        assert_eq!(gain_for(0.0, 1.0, false), 1.0);
        assert!((gain_for(-6.0, 0.6, false) - 0.501).abs() < 0.01);
        assert_eq!(gain_for(-10.0, 0.5, true), 0.0, "muted");
        assert_eq!(gain_for(-65.0, 0.0, false), 0.0, "slider at the bottom");
    }
}
