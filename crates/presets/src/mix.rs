// SPDX-License-Identifier: AGPL-3.0-only
//! Per-app mixing settings: named profiles, the per-app mixer, and the
//! monitor arrangement that places apps in the sound field.

use std::collections::BTreeMap;

use automode::{Category, Fallback};
use eq::PresetKind;
use renderers::{GlobalParams, LayoutParams, Placement};
use serde::{Deserialize, Serialize};

use crate::Settings;

/// Name of the built-in profile that is simply the main settings.
pub const MAIN_PROFILE: &str = "Main settings";

/// A named bundle of sound settings an app can use: surround sliders, an
/// EQ slot and a dynamic preset. Output mode, device, speakers and latency
/// stay global (there is one real output).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub global: GlobalParams,
    /// Keyed by layout name ("5.1", …), like [`Settings::layouts`].
    pub layouts: BTreeMap<String, LayoutParams>,
    /// Index into [`Settings::eq_slots`]; `None` = EQ off.
    pub eq_slot: Option<usize>,
    /// `None` = dynamic EQ off.
    pub dynamic: Option<PresetKind>,
}

impl Default for Profile {
    fn default() -> Self {
        let s = Settings::default();
        Self {
            name: "New profile".into(),
            global: s.global,
            layouts: s.layouts,
            eq_slot: None,
            dynamic: None,
        }
    }
}

impl Profile {
    /// A profile copying the main settings, with a dynamic preset.
    pub fn from_main(settings: &Settings, name: &str, dynamic: Option<PresetKind>) -> Self {
        Self {
            name: name.to_owned(),
            global: settings.global,
            layouts: settings.layouts.clone(),
            eq_slot: settings.active_eq_slot,
            dynamic,
        }
    }
}

/// Which profile an app uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", tag = "type", content = "name")]
pub enum ProfileChoice {
    /// Auto mode: the profile for the app's category.
    #[default]
    Auto,
    Named(String),
}

/// Where an app sounds from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", tag = "type", content = "id")]
pub enum MonitorChoice {
    /// Follow the app's focused window (where the desktop allows it).
    #[default]
    Auto,
    /// Front: full surround, as without monitor placement.
    Front,
    /// Always this monitor (by id).
    Monitor(String),
}

/// Per-app mixer settings (remembered per app).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppMix {
    /// 0.0–1.0.
    pub volume: f32,
    pub profile: ProfileChoice,
    /// Send the app's audio unprocessed to the real output.
    pub passthrough: bool,
    pub monitor: MonitorChoice,
}

impl Default for AppMix {
    fn default() -> Self {
        Self {
            volume: 1.0,
            profile: ProfileChoice::Auto,
            passthrough: false,
            monitor: MonitorChoice::Auto,
        }
    }
}

impl AppMix {
    pub fn clamped(mut self) -> Self {
        self.volume = if self.volume.is_finite() {
            self.volume.clamp(0.0, 1.0)
        } else {
            1.0
        };
        self
    }
}

/// One monitor on the arrangement canvas (canvas units are pixels, like
/// the OS display settings).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorPos {
    /// Stable id: connector name ("DP-1", "HDMI-A-1", "\\.\DISPLAY2", …).
    pub id: String,
    /// Friendly name for the UI.
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl MonitorPos {
    fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// The monitor arrangement and how wide it sounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorLayout {
    pub monitors: Vec<MonitorPos>,
    /// The monitor straight ahead (`None` = the first / primary).
    pub front: Option<String>,
    /// Angle (degrees) of the farthest monitor's centre from straight ahead.
    pub spread_deg: f32,
    /// Placement on/off.
    pub enabled: bool,
}

impl Default for MonitorLayout {
    fn default() -> Self {
        Self {
            monitors: Vec::new(),
            front: None,
            spread_deg: 60.0,
            enabled: true,
        }
    }
}

impl MonitorLayout {
    pub fn clamped(mut self) -> Self {
        self.spread_deg = if self.spread_deg.is_finite() {
            self.spread_deg.clamp(10.0, 150.0)
        } else {
            60.0
        };
        for m in &mut self.monitors {
            let fix = |v: f32, d: f32| if v.is_finite() { v } else { d };
            m.x = fix(m.x, 0.0);
            m.y = fix(m.y, 0.0);
            m.width = fix(m.width, 1920.0).max(1.0);
            m.height = fix(m.height, 1080.0).max(1.0);
        }
        self
    }

    /// The front monitor.
    pub fn front_monitor(&self) -> Option<&MonitorPos> {
        self.front
            .as_ref()
            .and_then(|f| self.monitors.iter().find(|m| &m.id == f))
            .or_else(|| self.monitors.first())
    }

    /// Where an app on monitor `id` sounds from. `None` = full surround
    /// (the front monitor, unknown monitors, or placement turned off).
    pub fn placement_for(&self, id: &str) -> Option<Placement> {
        if !self.enabled {
            return None;
        }
        let front = self.front_monitor()?;
        if front.id == id {
            return None;
        }
        let m = self.monitors.iter().find(|m| m.id == id)?;
        let unit = front.width.max(1.0);
        let (fx, fy) = front.center();
        // Degrees per front-monitor width: the farthest monitor centre
        // lands at the spread angle; neighbours of a lone side screen too.
        let farthest = self
            .monitors
            .iter()
            .map(|o| {
                let (x, y) = o.center();
                ((x - fx) / unit).abs().max(((y - fy) / unit).abs())
            })
            .fold(1.0f32, f32::max);
        let k = self.spread_deg / farthest;
        let (x, y) = m.center();
        Some(
            Placement {
                // Canvas x grows to the right; azimuth positive = left.
                azimuth_deg: -(x - fx) / unit * k,
                // Canvas y grows downward; elevation positive = up.
                elevation_deg: -(y - fy) / unit * k,
                width_deg: (m.width / unit * k * 0.8).clamp(10.0, 60.0),
            }
            .clamped(),
        )
    }
}

/// Which profile each category uses in Auto mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CategoryProfiles {
    pub music: String,
    pub game: String,
    pub movie: String,
}

impl Default for CategoryProfiles {
    fn default() -> Self {
        Self {
            music: "Music".into(),
            game: "Game".into(),
            movie: "Movie".into(),
        }
    }
}

impl CategoryProfiles {
    pub fn for_category(&self, c: Category) -> Option<&str> {
        match c {
            Category::Music => Some(&self.music),
            Category::Game => Some(&self.game),
            Category::Movie => Some(&self.movie),
            Category::Ignore => None,
        }
    }

    pub fn for_fallback(&self, f: Fallback) -> Option<&str> {
        match f {
            Fallback::Music => Some(&self.music),
            Fallback::Game => Some(&self.game),
            Fallback::Movie => Some(&self.movie),
            Fallback::Off => None,
        }
    }
}

/// The three starting profiles, made from the main settings.
pub fn default_profiles(settings: &Settings) -> Vec<Profile> {
    [
        ("Music", PresetKind::Music),
        ("Game", PresetKind::Game),
        ("Movie", PresetKind::Movie),
    ]
    .into_iter()
    .map(|(n, k)| Profile::from_main(settings, n, Some(k)))
    .collect()
}

impl Settings {
    /// A profile by name; [`MAIN_PROFILE`] (or an unknown name) is the main
    /// settings themselves.
    pub fn profile(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    /// Settings as an app on `profile` hears them (for building its engine).
    pub fn with_profile(&self, profile: Option<&Profile>) -> Settings {
        let mut s = self.clone();
        if let Some(p) = profile {
            let keep = s.global;
            s.global = p.global;
            // One real output: output mode, speakers, gain and bass
            // management stay global.
            s.global.output_mode = keep.output_mode;
            s.global.speaker_level_db = keep.speaker_level_db;
            s.global.speaker_delay_ms = keep.speaker_delay_ms;
            s.global.bass_crossover_hz = keep.bass_crossover_hz;
            s.global.virtualize_missing = keep.virtualize_missing;
            s.layouts.clone_from(&p.layouts);
            s.active_eq_slot = p.eq_slot.filter(|i| *i < s.eq_slots.len());
            s.manual_preset = p.dynamic;
        }
        s
    }

    /// The mixer entry for an app (defaults if never set).
    pub fn app_mix(&self, app: &str) -> AppMix {
        self.app_mix.get(app).cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(id: &str, x: f32, y: f32) -> MonitorPos {
        MonitorPos {
            id: id.into(),
            name: id.into(),
            x,
            y,
            width: 1920.0,
            height: 1080.0,
        }
    }

    #[test]
    fn side_and_upper_monitors_get_directions() {
        let layout = MonitorLayout {
            monitors: vec![
                mon("center", 0.0, 0.0),
                mon("left", -1920.0, 0.0),
                mon("right", 1920.0, 0.0),
                mon("top", 0.0, -1080.0),
            ],
            front: Some("center".into()),
            spread_deg: 60.0,
            enabled: true,
        };
        assert_eq!(layout.placement_for("center"), None, "front keeps surround");
        let l = layout.placement_for("left").expect("left placed");
        let r = layout.placement_for("right").expect("right placed");
        assert!((l.azimuth_deg - 60.0).abs() < 0.01, "{l:?}");
        assert!((r.azimuth_deg + 60.0).abs() < 0.01, "{r:?}");
        assert!(l.elevation_deg.abs() < 0.01);
        let t = layout.placement_for("top").expect("top placed");
        assert!(
            t.elevation_deg > 20.0 && t.azimuth_deg.abs() < 0.01,
            "{t:?}"
        );
        assert_eq!(layout.placement_for("unknown"), None);
        let off = MonitorLayout {
            enabled: false,
            ..layout
        };
        assert_eq!(off.placement_for("left"), None);
    }

    #[test]
    fn front_defaults_to_first_monitor() {
        let layout = MonitorLayout {
            monitors: vec![mon("a", 0.0, 0.0), mon("b", 1920.0, 0.0)],
            ..MonitorLayout::default()
        };
        assert_eq!(layout.placement_for("a"), None);
        assert!(layout.placement_for("b").is_some());
    }

    #[test]
    fn profiles_change_sound_but_not_the_output() {
        let mut s = Settings::default();
        s.global.output_mode = renderers::OutputMode::SurroundSpeakers;
        let mut p = Profile::from_main(&s, "Loud room", Some(PresetKind::Movie));
        p.global.output_mode = renderers::OutputMode::Headphones;
        p.global.room_mix = 0.9;
        let eff = s.with_profile(Some(&p));
        assert_eq!(
            eff.global.output_mode,
            renderers::OutputMode::SurroundSpeakers
        );
        assert_eq!(eff.global.room_mix, 0.9);
        assert_eq!(eff.manual_preset, Some(PresetKind::Movie));
        assert_eq!(s.with_profile(None), s);
    }

    #[test]
    fn app_mix_round_trips_and_clamps() {
        let m = AppMix {
            volume: 3.0,
            profile: ProfileChoice::Named("Game".into()),
            passthrough: true,
            monitor: MonitorChoice::Monitor("DP-1".into()),
        };
        let json = serde_json::to_string(&m).expect("json");
        let back: AppMix = serde_json::from_str(&json).expect("parse");
        assert_eq!(back.clone().clamped().volume, 1.0);
        assert_eq!(back.profile, m.profile);
        assert_eq!(back.monitor, m.monitor);
    }
}
