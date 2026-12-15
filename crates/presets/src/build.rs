// SPDX-License-Identifier: AGPL-3.0-only
//! Building a live [`Engine`] from [`Settings`] — shared by the app and the
//! Windows APO so both turn the same settings into the same sound.

use std::sync::Arc;

use hrtf::{HeadSize, HrtfSource, SofaHrtf, SphericalHead};
use layout_detect::{Channel, ChannelSet};
use renderers::{Engine, EngineConfig, EqSettings};

use crate::{HrtfSetting, Settings};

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
