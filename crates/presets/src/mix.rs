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
    /// Send the app's audio unprocessed to the real output (bypasses
    /// everything, screen placement included).
    pub passthrough: bool,
    pub monitor: MonitorChoice,
    /// Individual stages this app skips (when not on pass-through).
    pub bypass: renderers::Bypass,
}

impl Default for AppMix {
    fn default() -> Self {
        Self {
            volume: 1.0,
            profile: ProfileChoice::Auto,
            passthrough: false,
            monitor: MonitorChoice::Auto,
            bypass: renderers::Bypass::default(),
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
    /// Where it stands around you, once placed on the "Around you" circle
    /// (`None` = worked out from the flat arrangement).
    #[serde(default)]
    pub around: Option<Around>,
    /// Screen size (diagonal, inches): with the distance, how wide it
    /// looks from where you sit.
    #[serde(default = "default_diagonal")]
    pub diagonal_in: f32,
}

/// A monitor's direction and distance from the listener, seen from above.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Around {
    /// Degrees from straight ahead; positive = to your left, ±180 = behind.
    pub azimuth_deg: f32,
    /// Metres from your head to the screen.
    pub distance_m: f32,
}

/// Distance assumed for screens never placed on the circle (a desk).
pub const DEFAULT_DISTANCE_M: f32 = 0.7;
pub const DEFAULT_DIAGONAL_IN: f32 = 27.0;
/// Nearest and farthest a screen can be placed.
pub const MIN_DISTANCE_M: f32 = 0.3;
pub const MAX_DISTANCE_M: f32 = 4.0;

fn default_diagonal() -> f32 {
    DEFAULT_DIAGONAL_IN
}

impl Around {
    pub fn clamped(self) -> Self {
        let az = if self.azimuth_deg.is_finite() {
            // Wrap into -180..=180.
            let a = (self.azimuth_deg + 180.0).rem_euclid(360.0) - 180.0;
            if a <= -180.0 { 180.0 } else { a }
        } else {
            0.0
        };
        let d = if self.distance_m.is_finite() {
            self.distance_m.clamp(MIN_DISTANCE_M, MAX_DISTANCE_M)
        } else {
            DEFAULT_DISTANCE_M
        };
        Self {
            azimuth_deg: az,
            distance_m: d,
        }
    }
}

impl MonitorPos {
    fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// Physical width and height (metres) from the diagonal and the
    /// pixel aspect ratio.
    pub fn size_m(&self) -> (f32, f32) {
        let aspect = (self.width / self.height.max(1.0)).max(0.1);
        let diag = self.diagonal_in.max(1.0) * 0.0254;
        let h = diag / (1.0 + aspect * aspect).sqrt();
        (h * aspect, h)
    }

    pub fn distance_m(&self) -> f32 {
        self.around.map_or(DEFAULT_DISTANCE_M, |a| a.distance_m)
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
    /// Screens farther than the front one sound quieter (nearer, louder).
    pub distance_loss_enabled: bool,
    /// How strongly: 1 = natural (−6 dB per doubling of distance), 0 = none.
    pub distance_loss: f32,
    /// Connected screens the user hid: left out of the arrangement and of
    /// placement until shown again.
    pub hidden: Vec<HiddenMonitor>,
}

/// A screen kept out of the arrangement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenMonitor {
    pub id: String,
    pub name: String,
}

impl Default for MonitorLayout {
    fn default() -> Self {
        Self {
            monitors: Vec::new(),
            front: None,
            spread_deg: 60.0,
            enabled: true,
            distance_loss_enabled: true,
            distance_loss: 1.0,
            hidden: Vec::new(),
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
        self.distance_loss = if self.distance_loss.is_finite() {
            self.distance_loss.clamp(0.0, 2.0)
        } else {
            1.0
        };
        for m in &mut self.monitors {
            let fix = |v: f32, d: f32| if v.is_finite() { v } else { d };
            m.x = fix(m.x, 0.0);
            m.y = fix(m.y, 0.0);
            m.width = fix(m.width, 1920.0).max(1.0);
            m.height = fix(m.height, 1080.0).max(1.0);
            m.diagonal_in = fix(m.diagonal_in, DEFAULT_DIAGONAL_IN).clamp(10.0, 120.0);
            m.around = m.around.map(Around::clamped);
        }
        self
    }

    /// Where monitor `id` stands around you: as placed on the circle, or
    /// worked out from the flat arrangement (front = straight ahead).
    pub fn around_of(&self, id: &str) -> Option<Around> {
        let m = self.monitors.iter().find(|m| m.id == id)?;
        if let Some(a) = m.around {
            return Some(a);
        }
        let front = self.front_monitor()?;
        let az = if front.id == id {
            0.0
        } else {
            self.flat_placement(m, front).azimuth_deg
        };
        Some(Around {
            azimuth_deg: az,
            distance_m: DEFAULT_DISTANCE_M,
        })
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
        Some(match m.around {
            Some(a) => self.physical_placement(m, front, a),
            None => self.flat_placement(m, front),
        })
    }

    /// A monitor placed around you: its real direction, how wide it looks
    /// from that distance, its height above or below the front screen, and
    /// a level for being nearer or farther than the front screen.
    fn physical_placement(&self, m: &MonitorPos, front: &MonitorPos, a: Around) -> Placement {
        let a = a.clamped();
        let d = a.distance_m;
        let (w_m, h_m) = m.size_m();
        let (_, fh_m) = front.size_m();
        // Metres per pixel, averaged over the two screens.
        let mpp = (h_m / m.height.max(1.0) + fh_m / front.height.max(1.0)) / 2.0;
        let (_, fy) = front.center();
        let (_, y) = m.center();
        // Canvas y grows downward; elevation positive = up.
        let up_m = (fy - y) * mpp;
        Placement {
            azimuth_deg: a.azimuth_deg,
            elevation_deg: up_m.atan2(d).to_degrees(),
            width_deg: (2.0 * (w_m / 2.0).atan2(d).to_degrees()).clamp(4.0, 90.0),
            level: self.distance_level(front.distance_m(), d),
        }
        .clamped()
    }

    /// Level for a screen `d` metres away when the front one is at
    /// `front_d`: inverse distance, scaled by the loss setting.
    pub fn distance_level(&self, front_d: f32, d: f32) -> f32 {
        if !self.distance_loss_enabled {
            return 1.0;
        }
        let k = self.distance_loss.clamp(0.0, 2.0);
        (front_d.max(0.01) / d.max(0.01)).powf(k).clamp(0.25, 2.0)
    }

    /// A monitor from the flat arrangement: offsets from the front screen
    /// scaled so the farthest lands at the spread angle.
    fn flat_placement(&self, m: &MonitorPos, front: &MonitorPos) -> Placement {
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
        Placement {
            // Canvas x grows to the right; azimuth positive = left.
            azimuth_deg: -(x - fx) / unit * k,
            // Canvas y grows downward; elevation positive = up.
            elevation_deg: -(y - fy) / unit * k,
            width_deg: (m.width / unit * k * 0.8).clamp(10.0, 60.0),
            level: 1.0,
        }
        .clamped()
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
            // Whether mono gets surround is one choice for all apps.
            s.global.process_mono = keep.process_mono;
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
            around: None,
            diagonal_in: DEFAULT_DIAGONAL_IN,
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
            ..MonitorLayout::default()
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
            bypass: renderers::Bypass {
                eq: true,
                ..renderers::Bypass::default()
            },
        };
        let json = serde_json::to_string(&m).expect("json");
        let back: AppMix = serde_json::from_str(&json).expect("parse");
        assert_eq!(back.clone().clamped().volume, 1.0);
        assert_eq!(back.profile, m.profile);
        assert_eq!(back.monitor, m.monitor);
    }

    #[test]
    fn screens_placed_around_you() {
        let mut l = MonitorLayout {
            monitors: vec![
                mon("front", 0.0, 0.0),
                mon("left", -1920.0, 0.0),
                mon("back", 1920.0, 0.0),
            ],
            front: Some("front".into()),
            ..MonitorLayout::default()
        };
        // Not on the circle yet: from the flat arrangement, at desk distance.
        let flat = l.around_of("left").expect("left");
        assert!(flat.azimuth_deg > 10.0);
        assert!((flat.distance_m - DEFAULT_DISTANCE_M).abs() < 1e-6);
        assert_eq!(l.around_of("front").expect("front").azimuth_deg, 0.0);

        // Behind you, and farther away than the front screen.
        l.monitors[2].around = Some(Around {
            azimuth_deg: 190.0,
            distance_m: 1.4,
        });
        l.monitors[1].around = Some(Around {
            azimuth_deg: 90.0,
            distance_m: 0.7,
        });
        let l = l.clamped();
        let back = l.placement_for("back").expect("back");
        assert!(
            (back.azimuth_deg + 170.0).abs() < 1e-3,
            "wrapped: {}",
            back.azimuth_deg
        );
        let left = l.placement_for("left").expect("left");
        assert!((left.azimuth_deg - 90.0).abs() < 1e-3);
        // A 27" 16:9 screen is ~0.6 m wide: ~46° at 0.7 m, ~24° at 1.4 m.
        assert!((left.width_deg - 46.0).abs() < 2.0, "{}", left.width_deg);
        assert!((back.width_deg - 24.0).abs() < 2.0, "{}", back.width_deg);
        assert!(back.level < left.level, "farther is quieter");
        assert!(
            (left.level - 1.0).abs() < 1e-3,
            "same distance as the front"
        );
        assert!(back.elevation_deg.abs() < 1e-3, "same height as the front");
        // Twice as far: -6 dB at the natural setting, adjustable, or off.
        let db = |l: &MonitorLayout| 20.0 * l.placement_for("back").expect("back").level.log10();
        assert!((db(&l) + 6.02).abs() < 0.1, "{}", db(&l));
        let mut half = l.clone();
        half.distance_loss = 0.5;
        assert!((db(&half) + 3.01).abs() < 0.1, "{}", db(&half));
        let mut off = l.clone();
        off.distance_loss_enabled = false;
        assert!(db(&off).abs() < 1e-4);
    }

    #[test]
    fn a_screen_above_looks_up() {
        let mut l = MonitorLayout {
            monitors: vec![mon("front", 0.0, 0.0), mon("top", 0.0, -1080.0)],
            front: Some("front".into()),
            ..MonitorLayout::default()
        };
        l.monitors[1].around = Some(Around {
            azimuth_deg: 0.0,
            distance_m: 0.7,
        });
        let p = l.placement_for("top").expect("top");
        // A 27" screen is ~0.34 m tall: its centre is ~0.34 m up, at 0.7 m.
        assert!((p.elevation_deg - 25.6).abs() < 2.0, "{}", p.elevation_deg);
    }
}
