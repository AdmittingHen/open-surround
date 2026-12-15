// SPDX-License-Identifier: AGPL-3.0-only
//! Third-party virtual cables for Windows Standard mode (plan 5.1).
//!
//! Apps play to the cable's playback side ("CABLE Input" etc.); Open
//! Surround records it with WASAPI loopback. How many channels arrive is
//! set by the cable's speaker configuration in Windows Sound settings.

/// A cable product we recognise by its device name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownCable {
    /// Substring of the playback device's name.
    pub matches: &'static str,
    pub product: &'static str,
    /// Most channels the product's playback side can be set to.
    pub max_channels: u16,
    pub free: bool,
    pub url: &'static str,
}

pub const KNOWN_CABLES: &[KnownCable] = &[
    KnownCable {
        matches: "VB-Audio Virtual Cable",
        product: "VB-Audio Virtual Cable",
        max_channels: 8,
        free: true,
        url: "https://vb-audio.com/Cable/",
    },
    KnownCable {
        matches: "CABLE Input",
        product: "VB-Audio Virtual Cable",
        max_channels: 8,
        free: true,
        url: "https://vb-audio.com/Cable/",
    },
    KnownCable {
        matches: "Hi-Fi Cable",
        product: "VB-Audio Hi-Fi Cable",
        max_channels: 8,
        free: false,
        url: "https://vb-audio.com/Cable/",
    },
    KnownCable {
        matches: "CABLE-A Input",
        product: "VB-Audio Cable A",
        max_channels: 8,
        free: false,
        url: "https://vb-audio.com/Cable/",
    },
    KnownCable {
        matches: "CABLE-B Input",
        product: "VB-Audio Cable B",
        max_channels: 8,
        free: false,
        url: "https://vb-audio.com/Cable/",
    },
    KnownCable {
        matches: "Voicemeeter",
        product: "Voicemeeter virtual input",
        max_channels: 8,
        free: true,
        url: "https://vb-audio.com/Voicemeeter/",
    },
    KnownCable {
        matches: "Virtual Audio Cable",
        product: "Virtual Audio Cable (VAC)",
        max_channels: 12,
        free: false,
        url: "https://vac.muzychenko.net/",
    },
    KnownCable {
        matches: "Line 1",
        product: "Virtual Audio Cable (VAC)",
        max_channels: 12,
        free: false,
        url: "https://vac.muzychenko.net/",
    },
];

/// Recognise a playback device name as a known cable.
pub fn identify(name: &str) -> Option<&'static KnownCable> {
    let lower = name.to_lowercase();
    KNOWN_CABLES
        .iter()
        .find(|c| lower.contains(&c.matches.to_lowercase()))
}

/// The surround layout a channel count can carry.
pub fn layout_for_channels(ch: u16) -> &'static str {
    match ch {
        0 | 1 => "mono",
        2 | 3 => "stereo",
        4 | 5 => "quad",
        6 | 7 => "5.1",
        8..=11 => "7.1",
        _ => "7.1.4",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_common_cables() {
        assert_eq!(
            identify("CABLE Input (VB-Audio Virtual Cable)").map(|c| c.product),
            Some("VB-Audio Virtual Cable")
        );
        assert_eq!(
            identify("Voicemeeter Input (VB-Audio Voicemeeter VAIO)").map(|c| c.max_channels),
            Some(8)
        );
        assert_eq!(
            identify("Line 1 (Virtual Audio Cable)").map(|c| c.max_channels),
            Some(12)
        );
        assert!(identify("Speakers (Realtek(R) Audio)").is_none());
    }

    #[test]
    fn channel_counts_name_layouts() {
        assert_eq!(layout_for_channels(2), "stereo");
        assert_eq!(layout_for_channels(6), "5.1");
        assert_eq!(layout_for_channels(8), "7.1");
        assert_eq!(layout_for_channels(12), "7.1.4");
    }
}
