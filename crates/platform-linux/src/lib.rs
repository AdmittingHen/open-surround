// SPDX-License-Identifier: AGPL-3.0-only
//! Linux backend (plan 5.3). Uses the PulseAudio protocol, which both
//! PulseAudio and PipeWire (via `pipewire-pulse`) provide:
//!
//! - [`VirtualSink`]: creates the 12-channel "Open Surround" output device
//!   (`module-null-sink`), reused if one already exists.
//! - [`PulseBackend`]: reads the sink's monitor, writes to the real device.
//! - [`playing_apps`]: which apps are playing to Open Surround (Auto mode).
//! - [`upmix`]: stop the sound server from upmixing stereo into our device.
//!
//! Control uses `pactl` (JSON output); streaming uses `libpulse-simple`.

pub mod pactl;
#[cfg(target_os = "linux")]
mod pulse;
pub mod upmix;

#[cfg(target_os = "linux")]
pub mod appcapture;
#[cfg(target_os = "linux")]
pub mod events;
#[cfg(target_os = "linux")]
pub mod windows;

/// Application name on our own audio streams.
pub const APP_NAME: &str = "Open Surround";

#[cfg(target_os = "linux")]
pub use pulse::PulseBackend;

pub use pactl::{
    AppStream, OutputDevice, ServerInfo, VirtualSink, app_streams, list_outputs, playing_apps,
    resolve_output, server_info, sink_gain,
};

/// Sink name of the virtual device.
pub const SINK_NAME: &str = "opensurround";
/// Name shown in sound settings.
pub const SINK_DESCRIPTION: &str = "Open Surround";
/// PulseAudio channel map of the 12-channel device (our channel order).
pub const CHANNEL_MAP: &str = "front-left,front-right,front-center,lfe,rear-left,rear-right,side-left,side-right,top-front-left,top-front-right,top-rear-left,top-rear-right";

/// PulseAudio position name for a device channel.
pub fn pa_position(ch: layout_detect::Channel) -> &'static str {
    use layout_detect::Channel::*;
    match ch {
        FrontLeft => "front-left",
        FrontRight => "front-right",
        FrontCenter => "front-center",
        Lfe => "lfe",
        BackLeft => "rear-left",
        BackRight => "rear-right",
        SideLeft => "side-left",
        SideRight => "side-right",
        TopFrontLeft => "top-front-left",
        TopFrontRight => "top-front-right",
        TopBackLeft => "top-rear-left",
        TopBackRight => "top-rear-right",
    }
}
