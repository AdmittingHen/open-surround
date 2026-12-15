// SPDX-License-Identifier: AGPL-3.0-only
//! Starting audio on each platform (plan section 5).
//!
//! - Linux: PulseAudio / PipeWire-Pulse virtual sink + `PulseBackend`.
//! - Windows (Standard mode): WASAPI loopback of a third-party virtual cable.
//! - macOS: capture from the "Open Surround" driver (BlackHole fork).
//!   Both use `platform-cpal`.

use std::sync::Arc;

use automode::PlayingApp;
use hrtf::{HeadSize, HrtfSource, SofaHrtf, SphericalHead};
use layout_detect::{Channel, ChannelSet};
use presets::{HrtfSetting, Settings};
use renderers::{Engine, EngineConfig, EqSettings, OutputMode};
use runtime::{Controller, Host, HostConfig};

/// A real output device the user can pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputChoice {
    /// Backend identifier (`None` = system default).
    pub id: Option<String>,
    pub label: String,
    pub channels: u32,
    pub sample_rate: u32,
}

impl std::fmt::Display for OutputChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.label)
    }
}

/// Speaker sets offered for surround-speaker mode.
pub const SPEAKER_LAYOUTS: [&str; 6] = ["2.0", "2.1", "5.1", "7.1", "5.1.4", "7.1.4"];

pub fn speaker_set(name: &str) -> ChannelSet {
    use Channel::*;
    let chs: &[Channel] = match name {
        "2.1" => &[FrontLeft, FrontRight, Lfe],
        "5.1" => &[FrontLeft, FrontRight, FrontCenter, Lfe, SideLeft, SideRight],
        "7.1" => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            Lfe,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
        ],
        "5.1.4" => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            Lfe,
            SideLeft,
            SideRight,
            TopFrontLeft,
            TopFrontRight,
            TopBackLeft,
            TopBackRight,
        ],
        "7.1.4" => &Channel::ALL,
        _ => &[FrontLeft, FrontRight],
    };
    ChannelSet::of(chs)
}

/// Load the HRTF a setting names; falls back to the medium head on error.
pub fn load_hrtf(setting: &HrtfSetting, rate: f32) -> (Arc<dyn HrtfSource>, Option<String>) {
    match setting {
        HrtfSetting::Small => (Arc::new(SphericalHead::new(HeadSize::Small, rate)), None),
        HrtfSetting::Medium => (Arc::new(SphericalHead::new(HeadSize::Medium, rate)), None),
        HrtfSetting::Large => (Arc::new(SphericalHead::new(HeadSize::Large, rate)), None),
        HrtfSetting::Sofa(path) => match SofaHrtf::open(path, rate) {
            Ok(h) => (Arc::new(h), None),
            Err(e) => (
                Arc::new(SphericalHead::new(HeadSize::Medium, rate)),
                Some(format!("{e} — using the built-in medium head")),
            ),
        },
    }
}

/// EQ chain for the current settings and dynamic preset choice.
pub fn eq_settings(settings: &Settings, preset: Option<eq::PresetKind>) -> EqSettings {
    EqSettings {
        headphone_correction: settings.headphone_correction.as_ref().map(|n| n.eq.clone()),
        user_eq: settings.active_eq().map(|n| n.eq.clone()),
        dynamic: preset.map(|k| settings.dynamic_preset(k)),
    }
}

/// Build an engine from settings.
pub fn build_engine(settings: &Settings, rate: u32) -> (Engine, Option<String>) {
    let (hrtf, warning) = load_hrtf(&settings.hrtf, rate as f32);
    let cfg = EngineConfig {
        sample_rate: rate as f32,
        latency: settings.latency,
        speakers: speaker_set(&settings.speaker_layout),
    };
    let mut engine = Engine::new(cfg, hrtf, settings.global);
    for l in layout_detect::Layout::ALL {
        let p = settings.layout_params(l);
        if p != *engine.layout_params(l) {
            engine.set_layout_params(l, p);
        }
    }
    (engine, warning)
}

/// Platform resources that must live as long as audio runs.
pub struct Running {
    pub controller: Controller,
    #[cfg(target_os = "linux")]
    pub sink: platform_linux::VirtualSink,
    /// Capture device name (Windows / macOS).
    #[cfg(any(windows, target_os = "macos"))]
    pub capture: String,
    pub warning: Option<String>,
}

/// The device apps play to (shown on the Device screen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VirtualDevice {
    pub name: String,
    pub found: bool,
    /// Channels it carries right now.
    pub channels: u16,
    /// Most it can be set to.
    pub max_channels: u16,
    /// Recognised third-party product (Windows Standard mode).
    pub product: Option<String>,
    pub product_url: Option<String>,
}

impl VirtualDevice {
    pub fn linux() -> Self {
        Self {
            name: "Open Surround".into(),
            found: true,
            channels: 12,
            max_channels: 12,
            product: None,
            product_url: None,
        }
    }
}

/// Which OS the app was built for (drives the Device screen).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Windows,
    MacOs,
}

pub const OS: Os = if cfg!(windows) {
    Os::Windows
} else if cfg!(target_os = "macos") {
    Os::MacOs
} else {
    Os::Linux
};

/// Name of the macOS driver's device.
pub const MAC_DEVICE: &str = "Open Surround";

/// The device apps play to, for these settings.
pub fn virtual_device(settings: &Settings) -> VirtualDevice {
    #[cfg(any(windows, target_os = "macos"))]
    {
        use platform_cpal::{CaptureSource, cables};
        if cfg!(windows) && settings.windows_mode == presets::WindowsMode::AdvancedScream {
            // Scream's format is only known once packets arrive; it carries
            // up to 7.1 (its channel mask has no top-back-right position).
            return VirtualDevice {
                name: format!("Scream (UDP port {})", platform_cpal::scream::PORT),
                found: true,
                channels: 8,
                max_channels: 8,
                product: Some("Scream".into()),
                product_url: Some("https://github.com/duncanthrax/scream".into()),
            };
        }
        let Ok(src) = capture_source(settings) else {
            let name = if OS == Os::MacOs {
                MAC_DEVICE.to_owned()
            } else {
                settings
                    .capture_device
                    .clone()
                    .unwrap_or_else(|| "No virtual cable found".into())
            };
            return VirtualDevice {
                name,
                found: false,
                channels: 0,
                max_channels: if OS == Os::MacOs { 12 } else { 8 },
                product: None,
                product_url: None,
            };
        };
        let channels = platform_cpal::capture_channels(&src).unwrap_or(0);
        let known = match &src {
            CaptureSource::Loopback(n) => cables::identify(n),
            CaptureSource::Input(_) => None,
        };
        VirtualDevice {
            name: src.device_name().to_owned(),
            found: true,
            channels,
            max_channels: known.map_or(12, |k| k.max_channels),
            product: known.map(|k| k.product.to_owned()),
            product_url: known.map(|k| k.url.to_owned()),
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = settings;
        VirtualDevice::linux()
    }
}

/// Windows Standard mode: playback devices that look like virtual cables.
pub fn cable_choices() -> Vec<String> {
    #[cfg(windows)]
    {
        platform_cpal::output_devices()
            .into_iter()
            .filter(|d| platform_cpal::cables::identify(&d.name).is_some())
            .map(|d| d.name)
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Every playback device (Windows: the cable picker's "other devices").
pub fn all_playback_names() -> Vec<String> {
    #[cfg(windows)]
    {
        platform_cpal::output_devices()
            .into_iter()
            .map(|d| d.name)
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn capture_source(settings: &Settings) -> Result<platform_cpal::CaptureSource, String> {
    use platform_cpal::CaptureSource;
    if cfg!(target_os = "macos") {
        return platform_cpal::input_devices()
            .into_iter()
            .find(|d| d.name.contains(MAC_DEVICE))
            .map(|d| CaptureSource::Input(d.name))
            .ok_or_else(|| {
                "The Open Surround audio driver isn't installed. Run the installer again, then restart the Mac.".into()
            });
    }
    match settings.windows_mode {
        presets::WindowsMode::Standard => {}
        presets::WindowsMode::Direct => {
            return Err("Direct mode (APO) is not available in this build yet. Switch to Standard mode on the Device screen.".into());
        }
        presets::WindowsMode::AdvancedScream => {
            return Ok(CaptureSource::Scream(platform_cpal::scream::PORT));
        }
        presets::WindowsMode::AdvancedDriver => {
            return Err("The Open Surround driver is not available in this build yet. Use Standard mode or Advanced with Scream.".into());
        }
    }
    let outs = platform_cpal::output_devices();
    if let Some(want) = &settings.capture_device {
        return outs
            .iter()
            .find(|d| &d.name == want)
            .map(|d| CaptureSource::Loopback(d.name.clone()))
            .ok_or_else(|| {
                format!("\"{want}\" was not found. Pick your virtual cable on the Device screen.")
            });
    }
    outs.iter()
        .find(|d| platform_cpal::cables::identify(&d.name).is_some())
        .map(|d| CaptureSource::Loopback(d.name.clone()))
        .ok_or_else(|| {
            "No virtual cable found. Install VB-Audio Virtual Cable (free), then follow the steps on the Device screen.".into()
        })
}

/// Open the OS sound settings (Windows: classic Sound panel, where the
/// default device and speaker setup live; macOS: Audio MIDI Setup).
pub fn open_sound_settings() -> Result<(), String> {
    let r = if cfg!(windows) {
        std::process::Command::new("control")
            .arg("mmsys.cpl")
            .spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open")
            .args(["-a", "Audio MIDI Setup"])
            .spawn()
    } else {
        std::process::Command::new("pavucontrol").spawn()
    };
    r.map(|_| ()).map_err(|e| e.to_string())
}

impl std::fmt::Debug for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Running").finish_non_exhaustive()
    }
}

/// Real output devices.
pub fn outputs() -> Vec<OutputChoice> {
    let mut list = vec![OutputChoice {
        id: None,
        label: "System default output".into(),
        channels: 2,
        sample_rate: 48_000,
    }];
    #[cfg(any(windows, target_os = "macos"))]
    {
        let skip = |n: &str| {
            n.contains(MAC_DEVICE)
                || (cfg!(windows) && platform_cpal::cables::identify(n).is_some())
        };
        list.extend(
            platform_cpal::output_devices()
                .into_iter()
                .filter(|d| !skip(&d.name))
                .map(|d| OutputChoice {
                    label: format!("{} ({} ch, {} Hz)", d.name, d.channels, d.sample_rate),
                    id: Some(d.name),
                    channels: u32::from(d.channels),
                    sample_rate: d.sample_rate,
                }),
        );
    }
    #[cfg(target_os = "linux")]
    if let Ok(outs) = platform_linux::list_outputs() {
        list.extend(outs.into_iter().map(|o| OutputChoice {
            label: format!(
                "{} ({} ch, {} Hz)",
                o.description, o.channels, o.sample_rate
            ),
            id: Some(o.name),
            channels: o.channels,
            sample_rate: o.sample_rate,
        }));
    }
    list
}

/// Pick the stream sample rate: the chosen output's rate if supported.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn stream_rate(settings: &Settings) -> u32 {
    let rate = outputs()
        .into_iter()
        .find(|o| o.id == settings.output_device)
        .map_or(48_000, |o| o.sample_rate);
    if [44_100, 48_000, 88_200, 96_000].contains(&rate) {
        rate
    } else {
        48_000
    }
}

/// Start audio for `settings`.
pub fn start(settings: &Settings, preset: Option<eq::PresetKind>) -> Result<Running, String> {
    let host_cfg = HostConfig {
        enabled: settings.enabled,
        ..HostConfig::default()
    };

    #[cfg(target_os = "linux")]
    {
        let rate = stream_rate(settings);
        let (mut engine, warning) = build_engine(settings, rate);
        engine.set_eq(eq_settings(settings, preset));
        let sink = platform_linux::VirtualSink::ensure(rate).map_err(|e| e.to_string())?;
        let backend = platform_linux::PulseBackend::new(
            rate,
            engine.block_frames(),
            sink.monitor(),
            settings.output_device.clone(),
            &engine.output_layout(),
        )
        .map_err(|e| e.to_string())?;
        let controller = Host::spawn(Box::new(backend), engine, host_cfg);
        Ok(Running {
            controller,
            sink,
            warning,
        })
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        let src = capture_source(settings)?;
        // The engine runs at the capture side's rate; the output stream
        // converts if the real device differs.
        let rate = platform_cpal::capture_rate(&src).unwrap_or(48_000);
        let (mut engine, warning) = build_engine(settings, rate);
        engine.set_eq(eq_settings(settings, preset));
        let capture = src.device_name().to_owned();
        let backend = platform_cpal::CpalBackend::open(platform_cpal::CpalConfig {
            capture: src,
            output: settings.output_device.clone(),
            sample_rate: rate,
            block: engine.block_frames(),
            out_channels: engine.output_channels(),
        })
        .map_err(|e| e.to_string())?;
        let controller = Host::spawn(Box::new(backend), engine, host_cfg);
        Ok(Running {
            controller,
            capture,
            warning,
        })
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let rate = stream_rate(settings);
        let (mut engine, warning) = build_engine(settings, rate);
        engine.set_eq(eq_settings(settings, preset));
        let channels = engine.output_channels();
        let backend = runtime::NullBackend::new(rate, channels);
        let controller = Host::spawn(Box::new(backend), engine, host_cfg);
        Ok(Running {
            controller,
            warning: Some(warning.unwrap_or_else(|| "No audio backend for this OS.".into())),
        })
    }
}

/// A function that lists the apps playing to Open Surround (Auto mode
/// input); runs on a background thread.
pub type AppPoller = Box<dyn FnOnce() -> Vec<PlayingApp> + Send>;

pub fn app_poller(running: &Running) -> AppPoller {
    #[cfg(target_os = "linux")]
    {
        let index = running.sink.index;
        Box::new(move || platform_linux::playing_apps(index).unwrap_or_default())
    }
    #[cfg(windows)]
    {
        // Sessions on the cable this stream captures.
        let name = running.capture.clone();
        Box::new(move || platform_cpal::sessions::playing_apps(&name).unwrap_or_default())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        // macOS: Core Audio process objects (macOS 14.4+) — not wired yet.
        let _ = running;
        Box::new(Vec::new)
    }
}

/// Whether the output mode changes need a stream restart.
pub fn needs_restart(old: &Settings, new: &Settings) -> bool {
    let mode_channels = |s: &Settings| match s.global.output_mode {
        OutputMode::SurroundSpeakers => speaker_set(&s.speaker_layout).len(),
        _ => 2,
    };
    mode_channels(old) != mode_channels(new)
        || old.output_device != new.output_device
        || old.latency != new.latency
        || (old.global.output_mode == OutputMode::SurroundSpeakers)
            != (new.global.output_mode == OutputMode::SurroundSpeakers)
        || old.speaker_layout != new.speaker_layout
        || old.capture_device != new.capture_device
        || old.windows_mode != new.windows_mode
}

/// Linux: system upmix prevention.
pub mod upmix {
    pub fn supported() -> bool {
        cfg!(target_os = "linux")
    }

    pub fn is_prevented() -> bool {
        #[cfg(target_os = "linux")]
        {
            platform_linux::upmix::is_prevented()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    /// Write the setting; returns true if a sound-server restart is needed to apply it.
    /// Never restarts anything itself — the user is asked first.
    pub fn apply(prevent: bool) -> Result<bool, String> {
        #[cfg(target_os = "linux")]
        {
            platform_linux::upmix::set_prevented(prevent).map_err(|e| e.to_string())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = prevent;
            Ok(false)
        }
    }
}

/// Restart the system sound server (after the user agreed), then wait for it to come back.
pub fn restart_sound_server() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        platform_linux::upmix::restart_sound_server()?;
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if platform_linux::pactl::server_info().is_ok() {
                return Ok(());
            }
        }
        Err("the sound server did not come back".into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_sets_have_expected_sizes() {
        let sizes: Vec<u32> = SPEAKER_LAYOUTS
            .iter()
            .map(|l| speaker_set(l).len())
            .collect();
        assert_eq!(sizes, vec![2, 3, 6, 8, 10, 12]);
    }

    #[test]
    fn restart_rules() {
        let a = Settings::default();
        let mut b = a.clone();
        b.global.room_mix = 0.9;
        assert!(!needs_restart(&a, &b), "slider changes are live");
        b.global.output_mode = OutputMode::SurroundSpeakers;
        assert!(needs_restart(&a, &b));
    }

    #[test]
    fn engine_from_settings_applies_layout_sliders() {
        let mut s = Settings::default();
        s.layouts.get_mut("5.1").unwrap().front_angle_deg = 44.0;
        let (e, w) = build_engine(&s, 48_000);
        assert!(w.is_none());
        assert_eq!(
            e.layout_params(layout_detect::Layout::Surround51)
                .front_angle_deg,
            44.0
        );
    }
}
