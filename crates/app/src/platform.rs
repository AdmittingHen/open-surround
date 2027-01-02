// SPDX-License-Identifier: AGPL-3.0-only
//! Starting audio on each platform (plan section 5).
//!
//! - Linux: PulseAudio / PipeWire-Pulse virtual sink + `PulseBackend`.
//! - Windows (Standard mode): WASAPI loopback of a third-party virtual cable.
//! - macOS: capture from the "Open Surround" driver (BlackHole fork).
//!   Both use `platform-cpal`.

use automode::PlayingApp;
use presets::Settings;
use renderers::OutputMode;
#[cfg(not(pulse_backend))]
use runtime::Host;
use runtime::{Controller, HostConfig};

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

pub use presets::build::{SPEAKER_LAYOUTS, build_engine, eq_settings, load_hrtf, speaker_set};

/// Platform resources that must live as long as audio runs.
pub struct Running {
    pub audio: Audio,
    #[cfg(pulse_backend)]
    pub sink: platform_linux::VirtualSink,
    /// Follows the device's system volume (volume keys) into the output.
    #[cfg(pulse_backend)]
    pub volume: platform_linux::events::SinkVolume,
    /// Capture device name (Windows / macOS).
    #[cfg(cpal_backend)]
    pub capture: String,
    /// Follows the Open Surround device's Windows volume (per-app mode,
    /// where apps are captured before Windows applies it).
    #[cfg(cpal_backend)]
    pub volume: Option<platform_cpal::winvolume::EndpointVolume>,
    pub warning: Option<String>,
}

/// The audio engine for a session: one stream (everything mixed before
/// Open Surround sees it), or per-app mixing.
pub enum Audio {
    Single(Box<Controller>),
    Mixer(crate::mixer::Mixer),
}

impl Running {
    pub fn status(&self) -> runtime::StatusSnapshot {
        match &self.audio {
            Audio::Single(c) => c.status().snapshot(),
            Audio::Mixer(m) => m.status(),
        }
    }

    pub fn shutdown(self) {
        match self.audio {
            Audio::Single(c) => drop((*c).shutdown()),
            Audio::Mixer(m) => m.shutdown(),
        }
    }

    pub fn mixer(&self) -> Option<&crate::mixer::Mixer> {
        match &self.audio {
            Audio::Mixer(m) => Some(m),
            Audio::Single(_) => None,
        }
    }

    pub fn single(&mut self) -> Option<&mut Controller> {
        match &mut self.audio {
            Audio::Single(c) => Some(&mut **c),
            Audio::Mixer(_) => None,
        }
    }
}

/// A screen the desktop reports.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedScreen {
    pub id: String,
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub primary: bool,
}

/// How screen and window detection is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowStatus {
    /// Apps follow their windows.
    Tracking,
    Starting,
    /// GNOME: log out and back in once to load the extension.
    NeedsRelogin,
    /// Arrange screens and pick each app's screen by hand (X11).
    ManualOnly,
    Unsupported(String),
    Failed(String),
}

/// Screen and window detection for the session.
pub struct Windows {
    #[cfg(target_os = "linux")]
    tracker: platform_linux::windows::Tracker,
    #[cfg(any(windows, target_os = "macos"))]
    tracker: platform_cpal::screens::Tracker,
}

impl std::fmt::Debug for Windows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Windows").finish_non_exhaustive()
    }
}

impl Windows {
    pub fn start() -> Option<std::sync::Arc<Self>> {
        #[cfg(target_os = "linux")]
        {
            Some(std::sync::Arc::new(Self {
                tracker: platform_linux::windows::Tracker::start(),
            }))
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            Some(std::sync::Arc::new(Self {
                tracker: platform_cpal::screens::Tracker::new(),
            }))
        }
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        {
            None
        }
    }

    pub fn status(&self) -> WindowStatus {
        #[cfg(target_os = "linux")]
        {
            use platform_linux::windows::TrackerStatus as T;
            match self.tracker.status() {
                T::Tracking => WindowStatus::Tracking,
                T::Starting => WindowStatus::Starting,
                T::NeedsRelogin => WindowStatus::NeedsRelogin,
                T::ManualOnly => WindowStatus::ManualOnly,
                T::Unsupported(d) => WindowStatus::Unsupported(d),
                T::Failed(e) => WindowStatus::Failed(e),
            }
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            WindowStatus::Tracking
        }
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        {
            WindowStatus::ManualOnly
        }
    }

    pub fn screens(&self) -> Vec<DetectedScreen> {
        #[cfg(target_os = "linux")]
        {
            self.tracker
                .monitors()
                .into_iter()
                .map(|m| DetectedScreen {
                    id: m.id,
                    name: m.name,
                    x: m.x as f32,
                    y: m.y as f32,
                    width: m.width as f32,
                    height: m.height as f32,
                    primary: m.primary,
                })
                .collect()
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            platform_cpal::screens::monitors()
                .into_iter()
                .map(|m| DetectedScreen {
                    id: m.id,
                    name: m.name,
                    x: m.x as f32,
                    y: m.y as f32,
                    width: m.width as f32,
                    height: m.height as f32,
                    primary: m.primary,
                })
                .collect()
        }
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        {
            Vec::new()
        }
    }
}

impl crate::mixer::WindowSource for Windows {
    fn monitor_for(&self, pid: Option<u32>, app_id: &str) -> Option<String> {
        #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
        {
            self.tracker.monitor_for(pid, app_id)
        }
        #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
        {
            let _ = (pid, app_id);
            None
        }
    }
}

/// Merge detected screens into the arrangement: new screens appear where
/// the desktop puts them, known ones keep the user's position. Returns
/// whether anything changed.
pub fn merge_screens(
    layout: &mut presets::mix::MonitorLayout,
    detected: &[DetectedScreen],
) -> bool {
    merge_screens_renaming(layout, detected).0
}

/// [`merge_screens`], also returning screens that came back under a new
/// id (old id, new id), so references to them can follow.
///
/// A screen the system now reports under a new id (Windows renumbers
/// `\\.\DISPLAYn` after a reconnect, a driver update or sleep) takes
/// over the saved screen with the same name and size that isn't
/// connected any more, keeping where it was placed, instead of being
/// added again (saved screens used to pile up). Hidden screens stay out.
pub fn merge_screens_renaming(
    layout: &mut presets::mix::MonitorLayout,
    detected: &[DetectedScreen],
) -> (bool, Vec<(String, String)>) {
    let before = layout.clone();
    let fresh = layout.monitors.is_empty();
    let mut renamed = Vec::new();
    for d in detected {
        if layout.hidden.iter().any(|h| h.id == d.id) {
            continue;
        }
        if !layout.monitors.iter().any(|m| m.id == d.id) {
            let stale = layout.monitors.iter_mut().find(|m| {
                !detected.iter().any(|x| x.id == m.id)
                    && m.name == d.name
                    && (m.width - d.width).abs() < 0.5
                    && (m.height - d.height).abs() < 0.5
            });
            if let Some(m) = stale {
                let old = std::mem::replace(&mut m.id, d.id.clone());
                if layout.front.as_deref() == Some(old.as_str()) {
                    layout.front = Some(d.id.clone());
                }
                renamed.push((old, d.id.clone()));
            }
        }
        match layout.monitors.iter_mut().find(|m| m.id == d.id) {
            Some(m) => {
                m.name.clone_from(&d.name);
                m.width = d.width;
                m.height = d.height;
            }
            None => {
                // Next to the others if the user already arranged some.
                let (x, y) = if fresh || !overlaps(&layout.monitors, d) {
                    (d.x, d.y)
                } else {
                    let right = layout
                        .monitors
                        .iter()
                        .map(|m| m.x + m.width)
                        .fold(0.0f32, f32::max);
                    (right, 0.0)
                };
                layout.monitors.push(presets::mix::MonitorPos {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    x,
                    y,
                    width: d.width,
                    height: d.height,
                    around: None,
                    diagonal_in: presets::mix::DEFAULT_DIAGONAL_IN,
                });
            }
        }
    }
    if layout.front.is_none()
        && let Some(p) = detected
            .iter()
            .filter(|d| !layout.hidden.iter().any(|h| h.id == d.id))
            .find(|d| d.primary)
            .or(detected.first())
    {
        layout.front = Some(p.id.clone());
    }
    (*layout != before, renamed)
}

fn overlaps(ms: &[presets::mix::MonitorPos], d: &DetectedScreen) -> bool {
    ms.iter().any(|m| {
        d.x < m.x + m.width && m.x < d.x + d.width && d.y < m.y + m.height && m.y < d.y + d.height
    })
}

/// Why the per-app mixer (and monitor placement) is off in this mode.
pub fn mixer_unavailable(settings: &Settings) -> String {
    if cfg!(windows) {
        match settings.windows_mode {
            presets::WindowsMode::Direct => {
                "Direct mode processes the output device as a whole, so \
                the per-app mixer and screen placement are off. Switch to Standard or Advanced \
                mode on the Device screen to use them."
                    .into()
            }
            presets::WindowsMode::AdvancedScream => "The Scream driver sends one mixed stream, so \
                the per-app mixer and screen placement are off. Use Standard mode or the Open \
                Surround driver to use them."
                .into(),
            _ => "The per-app mixer and screen placement need Windows 10 version 2004 or newer."
                .into(),
        }
    } else {
        "Per-app mixing isn't available in this mode yet; all apps share the main settings.".into()
    }
}

/// macOS: each app playing to the Open Surround device, captured with a
/// Core Audio process tap.
#[cfg(target_os = "macos")]
struct MacStreams {
    rate: u32,
}

#[cfg(target_os = "macos")]
impl crate::mixer::StreamSource for MacStreams {
    fn streams(&mut self) -> Vec<crate::mixer::SourceStream> {
        platform_cpal::macos_procs::app_processes()
            .into_iter()
            .map(|(pid, object, app)| crate::mixer::SourceStream {
                key: object,
                app,
                pid: Some(pid),
            })
            .collect()
    }

    fn open(
        &mut self,
        key: runtime::AppKey,
        _rate: u32,
        block: usize,
    ) -> Result<(crate::mixer::Handle, rtrb::Consumer<f32>), String> {
        let (tap, ring, rate) = platform_cpal::mactap::TapCapture::start(key, block)?;
        if rate != self.rate {
            return Err(format!(
                "the app plays at {rate} Hz but the Open Surround device runs at {} Hz",
                self.rate
            ));
        }
        Ok((Box::new(tap), ring))
    }
}

/// Windows: each app with an audio session on the device apps play to,
/// captured on its own (process loopback).
#[cfg(windows)]
struct WinStreams {
    device: String,
    channels: usize,
}

#[cfg(windows)]
impl crate::mixer::StreamSource for WinStreams {
    fn streams(&mut self) -> Vec<crate::mixer::SourceStream> {
        platform_cpal::sessions::app_sessions(&self.device)
            .unwrap_or_default()
            .into_iter()
            .map(|(pid, app)| crate::mixer::SourceStream {
                key: pid,
                app,
                pid: Some(pid),
            })
            .collect()
    }

    fn open(
        &mut self,
        key: runtime::AppKey,
        rate: u32,
        block: usize,
    ) -> Result<(crate::mixer::Handle, rtrb::Consumer<f32>), String> {
        let (cap, ring) =
            platform_cpal::procloop::ProcessCapture::start(key, rate, block, self.channels)?;
        Ok((Box::new(cap), ring))
    }
}

/// Linux: each app stream on the Open Surround sink, captured on its own.
#[cfg(pulse_backend)]
struct PulseStreams {
    sink_index: u32,
    events: platform_linux::events::StreamEvents,
    /// Last listing, reused until something changes (or every 2 s).
    cache: Vec<crate::mixer::SourceStream>,
    fresh: bool,
    listed_at: std::time::Instant,
}

#[cfg(pulse_backend)]
impl crate::mixer::StreamSource for PulseStreams {
    fn streams(&mut self) -> Vec<crate::mixer::SourceStream> {
        if self.fresh && self.listed_at.elapsed() < std::time::Duration::from_secs(2) {
            return self.cache.clone();
        }
        self.cache = platform_linux::app_streams(self.sink_index)
            .unwrap_or_default()
            .into_iter()
            .map(|s| crate::mixer::SourceStream {
                key: s.index,
                app: s.app,
                pid: s.pid,
            })
            .collect();
        self.fresh = true;
        self.listed_at = std::time::Instant::now();
        self.cache.clone()
    }

    fn wait(&mut self, timeout: std::time::Duration) {
        if self.events.wait(timeout) {
            self.fresh = false;
        }
    }

    fn open(
        &mut self,
        key: runtime::AppKey,
        rate: u32,
        block: usize,
    ) -> Result<(crate::mixer::Handle, rtrb::Consumer<f32>), String> {
        let (cap, ring) = platform_linux::appcapture::AppCapture::start(key, rate, block)
            .map_err(|e| format!("could not capture stream {key}: {e} (is parec installed?)"))?;
        Ok((Box::new(cap), ring))
    }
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

/// Name of the Windows Advanced-mode driver's device.
pub const ADVANCED_DEVICE: &str = "Open Surround (Advanced)";

/// Name of the macOS driver's device.
pub const MAC_DEVICE: &str = "Open Surround";

/// The device apps play to, for these settings.
pub fn virtual_device(settings: &Settings) -> VirtualDevice {
    #[cfg(cpal_backend)]
    {
        use platform_cpal::{CaptureSource, cables};
        if cfg!(windows) && settings.windows_mode == presets::WindowsMode::Direct {
            let on: Vec<String> = direct_endpoints()
                .into_iter()
                .filter(|e| e.attached)
                .map(|e| e.name)
                .collect();
            return VirtualDevice {
                name: if on.is_empty() {
                    "No device yet".into()
                } else {
                    on.join(", ")
                },
                found: !on.is_empty(),
                // The device's own format decides; headphones are stereo.
                channels: 2,
                max_channels: 8,
                product: Some("Direct mode".into()),
                product_url: None,
            };
        }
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
            CaptureSource::Input(_) | CaptureSource::Scream(_) => None,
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
    #[cfg(not(cpal_backend))]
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

#[cfg(cpal_backend)]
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
            return Err(
                "Direct mode processes audio inside Windows; no capture device is used.".into(),
            );
        }
        presets::WindowsMode::AdvancedScream => {
            return Ok(CaptureSource::Scream(platform_cpal::scream::PORT));
        }
        presets::WindowsMode::AdvancedDriver => {
            return platform_cpal::output_devices()
                .into_iter()
                .find(|d| d.name.contains(ADVANCED_DEVICE))
                .map(|d| CaptureSource::Loopback(d.name))
                .ok_or_else(|| {
                    "The Open Surround (Advanced) driver isn't installed. Use Install driver on the Device screen.".into()
                });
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

/// A playback device for Windows Direct mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectEndpoint {
    pub id: String,
    pub name: String,
    pub active: bool,
    pub attached: bool,
}

/// Windows playback devices and whether Open Surround is on them.
pub fn direct_endpoints() -> Vec<DirectEndpoint> {
    #[cfg(windows)]
    {
        opensurround_apo::endpoint::list()
            .into_iter()
            .filter(|e| e.active)
            .map(|e| DirectEndpoint {
                id: e.id,
                name: e.name,
                active: e.active,
                attached: e.attached,
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Turn Direct mode on or off for a device. Asks for administrator rights
/// (UAC) and restarts the Windows audio service.
pub fn direct_set(id: &str, on: bool) -> Result<(), String> {
    let helper = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("opensurround-direct.exe");
    if !helper.exists() {
        return Err("Direct mode isn't installed (opensurround-direct.exe is missing). Reinstall Open Surround.".into());
    }
    let verb = if on { "attach" } else { "detach" };
    // Only our own GUID-shaped id is passed on; refuse anything else.
    if !id
        .chars()
        .all(|c| c.is_ascii_hexdigit() || matches!(c, '{' | '}' | '-' | '.'))
    {
        return Err("unexpected device id".into());
    }
    let script = format!(
        "$p = Start-Process -FilePath '{}' -ArgumentList '{verb}','{id}' -Verb RunAs -Wait -PassThru -WindowStyle Hidden; exit $p.ExitCode",
        helper.display().to_string().replace('\'', "''")
    );
    let status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("Windows didn't allow the change (administrator rights are needed).".into())
    }
}

/// Outcome of installing the Advanced-mode driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverInstall {
    Installed,
    RestartNeeded,
    SecureBootOn,
}

/// Run the bundled driver installer as administrator (UAC prompt).
pub fn driver_install() -> Result<DriverInstall, String> {
    let dir = std::env::current_exe().map_err(|e| e.to_string())?;
    let script = dir.with_file_name("driver").join("install-driver.ps1");
    if !script.exists() {
        return Err("The driver package is missing. Reinstall Open Surround.".into());
    }
    let cmd = format!(
        "$p = Start-Process -FilePath 'powershell' -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','\"{}\"' -Verb RunAs -Wait -PassThru -WindowStyle Hidden; exit $p.ExitCode",
        script.display().to_string().replace('\'', "''")
    );
    let status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &cmd])
        .status()
        .map_err(|e| e.to_string())?;
    match status.code() {
        Some(0) => Ok(DriverInstall::Installed),
        Some(2) => Ok(DriverInstall::RestartNeeded),
        Some(3) => Ok(DriverInstall::SecureBootOn),
        _ => Err("The driver could not be installed (administrator rights are needed).".into()),
    }
}

/// Hand the current settings to the APO.
pub fn write_direct_config(
    settings: &Settings,
    preset: Option<eq::PresetKind>,
    revision: u64,
) -> Result<(), String> {
    apo_core::SharedConfig::default_location()
        .write(&apo_core::DirectConfig {
            revision,
            settings: settings.clone(),
            preset,
        })
        .map_err(|e| e.to_string())
}

/// Open the OS sound settings (Windows: classic Sound panel, where the
/// default device and speaker setup live; macOS: Audio MIDI Setup).
/// Open a web page in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    let r = if cfg!(windows) {
        // "start" treats its first quoted argument as a window title.
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if std::env::var_os("FLATPAK_ID").is_some() {
        std::process::Command::new("flatpak-spawn")
            .args(["--host", "xdg-open", url])
            .spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    r.map(|_| ()).map_err(|e| e.to_string())
}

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
    #[cfg(cpal_backend)]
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
    #[cfg(pulse_backend)]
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
#[cfg_attr(cpal_backend, allow(dead_code))]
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
// macOS always takes the per-app path; the single-stream code after it
// stays for Windows.
#[cfg_attr(target_os = "macos", allow(unreachable_code, unused_variables))]
pub fn start(settings: &Settings, preset: Option<eq::PresetKind>) -> Result<Running, String> {
    let host_cfg = HostConfig {
        enabled: settings.enabled,
        ..HostConfig::default()
    };

    #[cfg(pulse_backend)]
    {
        // Per-app mixing: every app stream is captured on its own and gets
        // its own engine (profile, screen placement, volume, pass-through).
        let _ = (preset, &host_cfg);
        let rate = stream_rate(settings);
        let (probe, warning) = build_engine(settings, rate);
        let block = probe.block_frames();
        let output_layout = probe.output_layout();
        drop(probe);
        let sink = platform_linux::VirtualSink::ensure(rate).map_err(|e| e.to_string())?;
        let backend = platform_linux::PulseBackend::playback_only(
            rate,
            block,
            settings.output_device.clone(),
            &output_layout,
        )
        .map_err(|e| e.to_string())?;
        let ctl = runtime::MultiHost::spawn(
            Box::new(backend),
            runtime::MultiConfig {
                sample_rate: rate,
                block,
                output_mode: settings.global.output_mode,
                output_layout,
                enabled: settings.enabled,
            },
        );
        let source = Box::new(PulseStreams {
            sink_index: sink.index,
            events: platform_linux::events::StreamEvents::start(),
            cache: Vec::new(),
            fresh: false,
            listed_at: std::time::Instant::now(),
        });
        let mixer = crate::mixer::Mixer::start(ctl, source, settings, rate, block);
        // The device's own volume isn't applied by the sound server to what
        // we capture, so the volume keys would do nothing: apply it here.
        let status = mixer.status_handle();
        let volume = platform_linux::events::SinkVolume::start(sink.index, move |g| {
            status.set_master_volume(g);
        });
        Ok(Running {
            audio: Audio::Mixer(mixer),
            sink,
            volume,
            warning,
        })
    }
    #[cfg(cpal_backend)]
    {
        if settings.windows_mode == presets::WindowsMode::Direct && cfg!(windows) {
            // The APO does the processing inside Windows. Keep an idle host
            // so the rest of the app works the same; Auto mode watches the
            // device(s) Open Surround is attached to.
            let (engine, warning) = build_engine(settings, 48_000);
            let channels = engine.output_channels();
            let backend = runtime::NullBackend::new(48_000, channels);
            let controller =
                Audio::Single(Box::new(Host::spawn(Box::new(backend), engine, host_cfg)));
            let capture = direct_endpoints()
                .into_iter()
                .find(|e| e.attached)
                .map(|e| e.name)
                .unwrap_or_default();
            return Ok(Running {
                audio: controller,
                capture,
                volume: None,
                warning,
            });
        }
        let src = capture_source(settings)?;
        // Windows 10 2004+: capture each app on its own (per-app mixer,
        // profiles and screen placement).
        #[cfg(windows)]
        if settings.windows_mode != presets::WindowsMode::AdvancedScream
            && platform_cpal::procloop::supported()
        {
            let device = src.device_name().to_owned();
            // Run at the headphones' rate: apps are captured at any rate,
            // and the low-latency output needs the device's own rate.
            let rate = platform_cpal::playback_rate(settings.output_device.as_deref(), &device)
                .or_else(|| platform_cpal::output_rate(&device))
                .unwrap_or(48_000);
            let channels = platform_cpal::capture_channels(&src).map_or(2, usize::from);
            let (probe, warning) = build_engine(settings, rate);
            let (block, output_layout, out_channels) = (
                probe.block_frames(),
                probe.output_layout(),
                probe.output_channels(),
            );
            drop(probe);
            let backend = platform_cpal::CpalBackend::playback_only(platform_cpal::CpalConfig {
                capture: src,
                output: settings.output_device.clone(),
                sample_rate: rate,
                block,
                out_channels,
            })
            .map_err(|e| e.to_string())?;
            let ctl = runtime::MultiHost::spawn(
                Box::new(backend),
                runtime::MultiConfig {
                    sample_rate: rate,
                    block,
                    output_mode: settings.global.output_mode,
                    output_layout,
                    enabled: settings.enabled,
                },
            );
            let source = Box::new(WinStreams {
                device: device.clone(),
                channels,
            });
            let mixer = crate::mixer::Mixer::start(ctl, source, settings, rate, block);
            // Apps are captured before Windows applies the device's volume,
            // so the volume slider and keys would do nothing: apply it here.
            let status = mixer.status_handle();
            let volume = platform_cpal::winvolume::EndpointVolume::start(&device, move |g| {
                status.set_master_volume(g);
            });
            return Ok(Running {
                audio: Audio::Mixer(mixer),
                capture: device,
                volume,
                warning,
            });
        }
        // macOS: tap each app's audio to the Open Surround device.
        #[cfg(target_os = "macos")]
        {
            let rate = platform_cpal::capture_rate(&src).unwrap_or(48_000);
            let (probe, warning) = build_engine(settings, rate);
            let (block, output_layout, out_channels) = (
                probe.block_frames(),
                probe.output_layout(),
                probe.output_channels(),
            );
            drop(probe);
            let device = src.device_name().to_owned();
            let backend = platform_cpal::CpalBackend::playback_only(platform_cpal::CpalConfig {
                capture: src,
                output: settings.output_device.clone(),
                sample_rate: rate,
                block,
                out_channels,
            })
            .map_err(|e| e.to_string())?;
            let ctl = runtime::MultiHost::spawn(
                Box::new(backend),
                runtime::MultiConfig {
                    sample_rate: rate,
                    block,
                    output_mode: settings.global.output_mode,
                    output_layout,
                    enabled: settings.enabled,
                },
            );
            let mixer = crate::mixer::Mixer::start(
                ctl,
                Box::new(MacStreams { rate }),
                settings,
                rate,
                block,
            );
            return Ok(Running {
                audio: Audio::Mixer(mixer),
                capture: device,
                volume: None,
                warning,
            });
        }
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
            audio: Audio::Single(Box::new(controller)),
            capture,
            volume: None,
            warning,
        })
    }
    #[cfg(not(any(cpal_backend, pulse_backend)))]
    {
        let rate = stream_rate(settings);
        let (mut engine, warning) = build_engine(settings, rate);
        engine.set_eq(eq_settings(settings, preset));
        let channels = engine.output_channels();
        let backend = runtime::NullBackend::new(rate, channels);
        let controller = Host::spawn(Box::new(backend), engine, host_cfg);
        Ok(Running {
            audio: Audio::Single(Box::new(controller)),
            warning: Some(warning.unwrap_or_else(|| "No audio backend for this OS.".into())),
        })
    }
}

/// A function that lists the apps playing to Open Surround (Auto mode
/// input); runs on a background thread.
pub type AppPoller = Box<dyn FnOnce() -> Vec<PlayingApp> + Send>;

pub fn app_poller(running: &Running) -> AppPoller {
    if let Some(m) = running.mixer() {
        let apps = m.playing();
        return Box::new(move || apps);
    }
    #[cfg(pulse_backend)]
    {
        let index = running.sink.index;
        Box::new(move || platform_linux::playing_apps(index).unwrap_or_default())
    }
    #[cfg(cpal_backend)]
    {
        // Windows: sessions on the captured cable. macOS: processes playing
        // to the Open Surround device.
        let name = running.capture.clone();
        Box::new(move || platform_cpal::sessions::playing_apps(&name).unwrap_or_default())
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
        cfg!(pulse_backend)
    }

    pub fn is_prevented() -> bool {
        #[cfg(pulse_backend)]
        {
            platform_linux::upmix::is_prevented()
        }
        #[cfg(not(pulse_backend))]
        {
            false
        }
    }

    /// An older version's PulseAudio setting (it silenced mono apps) is
    /// installed and needs rewriting.
    pub fn needs_update() -> bool {
        #[cfg(pulse_backend)]
        {
            platform_linux::upmix::needs_update()
        }
        #[cfg(not(pulse_backend))]
        {
            false
        }
    }

    /// Write the setting; returns true if a sound-server restart is needed to apply it.
    /// Never restarts anything itself — the user is asked first.
    pub fn apply(prevent: bool) -> Result<bool, String> {
        #[cfg(pulse_backend)]
        {
            platform_linux::upmix::set_prevented(prevent).map_err(|e| e.to_string())
        }
        #[cfg(not(pulse_backend))]
        {
            let _ = prevent;
            Ok(false)
        }
    }
}

/// Restart the system sound server (after the user agreed), then wait for it to come back.
pub fn restart_sound_server() -> Result<(), String> {
    #[cfg(pulse_backend)]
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
    #[cfg(not(pulse_backend))]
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
