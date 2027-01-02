// SPDX-License-Identifier: AGPL-3.0-only
//! Settings storage and shareable JSON presets (plan section 10).
//!
//! - [`Settings`]: everything the app remembers, saved as `settings.json` in
//!   the per-user config directory.
//! - [`PresetFile`]: the shareable envelope
//!   `{"format":"opensurround.preset","version":1,"kind":…,"name":…,"data":…}`
//!   for EQ slots, dynamic presets, slider sets, app overrides and bundles.
//!
//! Every import is validated and clamped; nothing in a preset is executed.

pub mod build;
pub mod mix;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use automode::{AppOverride, AutoSettings};
use eq::{DynamicPreset, ParametricEq, PresetKind};
use layout_detect::Layout;
use renderers::{GlobalParams, LatencyMode, LayoutParams};
use serde::{Deserialize, Serialize};

pub const PRESET_FORMAT: &str = "opensurround.preset";
pub const PRESET_VERSION: u32 = 1;
pub const APP_ID: &str = "org.bennas.opensurround";

/// A named parametric EQ (one slot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedEq {
    pub name: String,
    #[serde(flatten)]
    pub eq: ParametricEq,
}

/// Which HRTF to use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case", tag = "type", content = "value")]
pub enum HrtfSetting {
    Small,
    #[default]
    Medium,
    Large,
    /// Path to a user `.sofa` file.
    Sofa(PathBuf),
}

/// Windows device mode (plan 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowsMode {
    #[default]
    Standard,
    Direct,
    AdvancedDriver,
    AdvancedScream,
}

/// Everything the app saves between runs.
/// Current settings format version (see [`Settings::migrate`]).
pub const SETTINGS_VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub enabled: bool,
    pub global: GlobalParams,
    /// Keyed by layout name ("5.1", "7.1.4", …).
    pub layouts: BTreeMap<String, LayoutParams>,
    pub latency: LatencyMode,
    pub hrtf: HrtfSetting,
    pub eq_slots: Vec<NamedEq>,
    /// Index into `eq_slots`; `None` = user EQ off.
    pub active_eq_slot: Option<usize>,
    pub headphone_correction: Option<NamedEq>,
    pub dynamic_presets: Vec<DynamicPreset>,
    /// Manual preset when Auto mode is off; `None` = dynamic EQ off.
    pub manual_preset: Option<PresetKind>,
    pub auto: AutoSettings,
    /// Real output device (backend-specific name); `None` = system default.
    pub output_device: Option<String>,
    /// Real speaker channels for surround-speaker mode (layout name).
    pub speaker_layout: String,
    pub start_at_login: bool,
    /// Linux: stop PipeWire/PulseAudio from upmixing stereo into our device.
    pub prevent_system_upmix: bool,
    pub windows_mode: WindowsMode,
    /// Windows Standard mode: the virtual cable to capture (`None` = the
    /// first one found).
    pub capture_device: Option<String>,
    /// Named profiles apps can use (Music/Game/Movie to start with).
    pub profiles: Vec<mix::Profile>,
    /// Auto mode: which profile each app category uses.
    pub category_profiles: mix::CategoryProfiles,
    /// Per-app mixer settings, keyed by app id.
    pub app_mix: BTreeMap<String, mix::AppMix>,
    /// Monitor arrangement for placing apps.
    pub monitors: mix::MonitorLayout,
    /// Look for a new version now and then (it is never installed without
    /// asking).
    pub check_for_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            enabled: true,
            global: GlobalParams::default(),
            layouts: Layout::ALL
                .iter()
                .map(|l| (l.name().to_owned(), LayoutParams::default_for(*l)))
                .collect(),
            latency: LatencyMode::LowLatency,
            hrtf: HrtfSetting::Medium,
            eq_slots: vec![NamedEq {
                name: "Flat".into(),
                eq: ParametricEq::default(),
            }],
            active_eq_slot: None,
            headphone_correction: None,
            dynamic_presets: PresetKind::ALL
                .iter()
                .map(|k| DynamicPreset::default_for(*k))
                .collect(),
            manual_preset: None,
            auto: AutoSettings::default(),
            output_device: None,
            speaker_layout: "5.1".into(),
            start_at_login: true,
            prevent_system_upmix: true,
            windows_mode: WindowsMode::Standard,
            capture_device: None,
            profiles: Vec::new(),
            category_profiles: mix::CategoryProfiles::default(),
            app_mix: BTreeMap::new(),
            monitors: mix::MonitorLayout::default(),
            check_for_updates: true,
        }
        .with_default_profiles()
    }
}

impl Settings {
    fn with_default_profiles(mut self) -> Self {
        if self.profiles.is_empty() {
            self.profiles = mix::default_profiles(&self);
        }
        self
    }

    /// Bring settings saved by older versions up to date.
    fn migrate(&mut self) {
        if self.version < 2 {
            // Version 2: stereo is split into direct sound and ambience,
            // and full centre extraction became the clean default (each
            // sound from at most two speakers). The old untouched default
            // of 50% would mix three copies of partly panned sounds.
            let maps = std::iter::once(&mut self.layouts)
                .chain(self.profiles.iter_mut().map(|p| &mut p.layouts));
            for map in maps {
                for name in [Layout::Stereo.name(), Layout::Stereo21.name()] {
                    if let Some(p) = map.get_mut(name)
                        && (p.center_extraction - 0.5).abs() < 1e-6
                    {
                        p.center_extraction = 1.0;
                    }
                }
            }
        }
        if self.version < 3 {
            // Version 3: centre extraction defaults to 0 again. Moving a
            // voice between the virtual centre speaker (during words) and
            // the left/right pair (in its reverb) changed its tone every
            // syllable, which sounded bubbly. Settings still on the
            // version-2 default of 100 % go back to 0.
            let maps = std::iter::once(&mut self.layouts)
                .chain(self.profiles.iter_mut().map(|p| &mut p.layouts));
            for map in maps {
                for name in [Layout::Stereo.name(), Layout::Stereo21.name()] {
                    if let Some(p) = map.get_mut(name)
                        && (p.center_extraction - 1.0).abs() < 1e-6
                    {
                        p.center_extraction = 0.0;
                    }
                }
            }
        }
        self.version = self.version.max(SETTINGS_VERSION);
    }

    /// Repair anything out of range (hand edits, older versions, imports).
    pub fn sanitized(mut self) -> Self {
        self.migrate();
        self.global = self.global.clamped();
        for l in Layout::ALL {
            let p = self
                .layouts
                .get(l.name())
                .copied()
                .unwrap_or_else(|| LayoutParams::default_for(l));
            self.layouts.insert(l.name().to_owned(), p.clamped());
        }
        self.layouts
            .retain(|k, _| Layout::ALL.iter().any(|l| l.name() == k));
        for s in &mut self.eq_slots {
            s.eq = std::mem::take(&mut s.eq).clamped();
        }
        if self
            .active_eq_slot
            .is_some_and(|i| i >= self.eq_slots.len())
        {
            self.active_eq_slot = None;
        }
        if let Some(h) = &mut self.headphone_correction {
            h.eq = std::mem::take(&mut h.eq).clamped();
        }
        // Exactly one preset per kind, in Music/Game/Movie order.
        let mut presets = Vec::new();
        for k in PresetKind::ALL {
            let p = self
                .dynamic_presets
                .iter()
                .find(|p| p.kind == k)
                .cloned()
                .unwrap_or_else(|| DynamicPreset::default_for(k));
            presets.push(p.clamped());
        }
        self.dynamic_presets = presets;
        self.auto = std::mem::take(&mut self.auto).sanitized();
        // Profiles: repaired, unique non-empty names, valid EQ slots.
        let slots = self.eq_slots.len();
        let mut seen = std::collections::BTreeSet::new();
        self.profiles.retain(|p| {
            !p.name.trim().is_empty() && p.name != mix::MAIN_PROFILE && seen.insert(p.name.clone())
        });
        for p in &mut self.profiles {
            p.global = p.global.clamped();
            for l in Layout::ALL {
                let v = p
                    .layouts
                    .get(l.name())
                    .copied()
                    .unwrap_or_else(|| LayoutParams::default_for(l));
                p.layouts.insert(l.name().to_owned(), v.clamped());
            }
            p.layouts
                .retain(|k, _| Layout::ALL.iter().any(|l| l.name() == k));
            if p.eq_slot.is_some_and(|i| i >= slots) {
                p.eq_slot = None;
            }
        }
        if self.profiles.is_empty() {
            self.profiles = mix::default_profiles(&self);
        }
        for m in self.app_mix.values_mut() {
            *m = std::mem::take(m).clamped();
        }
        self.monitors = std::mem::take(&mut self.monitors).clamped();
        self
    }

    pub fn layout_params(&self, layout: Layout) -> LayoutParams {
        self.layouts
            .get(layout.name())
            .copied()
            .unwrap_or_else(|| LayoutParams::default_for(layout))
    }

    pub fn dynamic_preset(&self, kind: PresetKind) -> DynamicPreset {
        self.dynamic_presets
            .iter()
            .find(|p| p.kind == kind)
            .cloned()
            .unwrap_or_else(|| DynamicPreset::default_for(kind))
    }

    pub fn active_eq(&self) -> Option<&NamedEq> {
        self.active_eq_slot.and_then(|i| self.eq_slots.get(i))
    }
}

/// Error reading or writing settings / presets.
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Json(e) => write!(f, "invalid JSON: {e}"),
            Error::Invalid(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Json(e)
    }
}

/// Per-user config directory for the app.
pub fn config_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("org", "bennas", "opensurround")
        .map(|d| d.config_dir().to_path_buf())
}

/// Loads and saves [`Settings`] atomically.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The default per-user location.
    pub fn user() -> Option<Self> {
        config_dir().map(Self::new)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    /// Load settings; a missing file gives defaults. A corrupt file is kept
    /// as `settings.json.bad` and defaults are returned.
    pub fn load(&self) -> Settings {
        let path = self.settings_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(s) => s.sanitized(),
                Err(_) => {
                    let _ = std::fs::rename(&path, path.with_extension("json.bad"));
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        }
    }

    pub fn save(&self, settings: &Settings) -> Result<(), Error> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.settings_path();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(settings)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

/// What a shareable preset file contains.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum PresetData {
    EqSlot(ParametricEq),
    DynamicPreset(DynamicPreset),
    LayoutSliders {
        layout: String,
        params: LayoutParams,
    },
    GlobalSliders(GlobalParams),
    AppOverrides(Vec<AppOverride>),
    Bundle(Box<Settings>),
}

/// The shareable file envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PresetFile {
    pub format: String,
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(flatten)]
    pub data: PresetData,
}

impl PresetFile {
    pub fn new(name: impl Into<String>, data: PresetData) -> Self {
        Self {
            format: PRESET_FORMAT.into(),
            version: PRESET_VERSION,
            name: name.into(),
            author: String::new(),
            data,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("presets always serialize")
    }

    /// Parse, validate and clamp an imported preset.
    pub fn from_json(text: &str) -> Result<Self, Error> {
        let value: serde_json::Value = serde_json::from_str(text)?;
        match value.get("format").and_then(|f| f.as_str()) {
            Some(PRESET_FORMAT) => {}
            other => {
                return Err(Error::Invalid(format!(
                    "not an Open Surround preset (format {other:?})"
                )));
            }
        }
        let version = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if version == 0 || version > u64::from(PRESET_VERSION) {
            return Err(Error::Invalid(format!(
                "preset version {version} is not supported by this app (max {PRESET_VERSION})"
            )));
        }
        let mut file: PresetFile = serde_json::from_value(value)?;
        file.name = file
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect();
        file.author = file
            .author
            .chars()
            .filter(|c| !c.is_control())
            .take(80)
            .collect();
        file.data = match file.data {
            PresetData::EqSlot(eq) => PresetData::EqSlot(eq.clamped()),
            PresetData::DynamicPreset(p) => PresetData::DynamicPreset(p.clamped()),
            PresetData::LayoutSliders { layout, params } => {
                if !Layout::ALL.iter().any(|l| l.name() == layout) {
                    return Err(Error::Invalid(format!("unknown layout {layout:?}")));
                }
                PresetData::LayoutSliders {
                    layout,
                    params: params.clamped(),
                }
            }
            PresetData::GlobalSliders(g) => PresetData::GlobalSliders(g.clamped()),
            PresetData::AppOverrides(mut o) => {
                o.truncate(1000);
                PresetData::AppOverrides(o)
            }
            PresetData::Bundle(s) => PresetData::Bundle(Box::new(s.sanitized())),
        };
        Ok(file)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path)?;
        Self::from_json(&text)
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), Error> {
        std::fs::write(path, self.to_json())?;
        Ok(())
    }

    /// Short description for the import preview dialog.
    pub fn summary(&self) -> String {
        match &self.data {
            PresetData::EqSlot(eq) => {
                format!("EQ slot \"{}\" — {} bands", self.name, eq.bands.len())
            }
            PresetData::DynamicPreset(p) => {
                format!("{} dynamic preset \"{}\"", p.kind.label(), self.name)
            }
            PresetData::LayoutSliders { layout, .. } => {
                format!("{layout} sliders \"{}\"", self.name)
            }
            PresetData::GlobalSliders(_) => format!("Global sliders \"{}\"", self.name),
            PresetData::AppOverrides(o) => format!("{} app overrides", o.len()),
            PresetData::Bundle(_) => format!("Full settings bundle \"{}\"", self.name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eq::{Band, BandType};

    #[test]
    fn old_default_centre_extractions_move_to_the_current_default() {
        // Version 1's default (50 %) and version 2's (100 %) both end at 0.
        for (version, old) in [(1, 0.5), (2, 1.0)] {
            let mut s = Settings {
                version,
                ..Settings::default()
            };
            for p in s.layouts.values_mut() {
                p.center_extraction = old;
            }
            s.layouts.get_mut("2.1").unwrap().center_extraction = 0.3;
            let s = s.sanitized();
            assert_eq!(s.version, SETTINGS_VERSION);
            assert_eq!(
                s.layouts["2.0"].center_extraction, 0.0,
                "from version {version}"
            );
            assert_eq!(
                s.layouts["2.1"].center_extraction, 0.3,
                "a user's own value stays"
            );
        }
        // Once migrated, 100 % is a choice and stays.
        let mut s = Settings::default();
        s.layouts.get_mut("2.0").unwrap().center_extraction = 1.0;
        assert_eq!(s.sanitized().layouts["2.0"].center_extraction, 1.0);
    }

    #[test]
    fn plan_example_parses() {
        let json = r#"{
          "format": "opensurround.preset",
          "version": 1,
          "kind": "eq_slot",
          "name": "Warm V-shape",
          "author": "Ben",
          "data": {
            "preamp_db": -4.0,
            "bands": [
              { "type": "low_shelf", "freq_hz": 105, "gain_db": 4.0, "q": 0.7, "enabled": true },
              { "type": "peak", "freq_hz": 3200, "gain_db": -2.5, "q": 1.4, "enabled": true }
            ]
          }
        }"#;
        let p = PresetFile::from_json(json).expect("parse");
        assert_eq!(p.name, "Warm V-shape");
        match p.data {
            PresetData::EqSlot(eq) => assert_eq!(eq.bands.len(), 2),
            other => panic!("wrong kind {other:?}"),
        }
    }

    #[test]
    fn every_kind_round_trips() {
        let items = vec![
            PresetData::EqSlot(ParametricEq {
                preamp_db: -2.0,
                bands: vec![Band::new(BandType::Peak, 1000.0, 3.0, 1.0)],
            }),
            PresetData::DynamicPreset(DynamicPreset::default_for(PresetKind::Game)),
            PresetData::LayoutSliders {
                layout: "7.1.4".into(),
                params: LayoutParams::default(),
            },
            PresetData::GlobalSliders(GlobalParams::default()),
            PresetData::AppOverrides(vec![AppOverride {
                app: "vlc".into(),
                category: automode::Category::Movie,
            }]),
            PresetData::Bundle(Box::default()),
        ];
        for data in items {
            let f = PresetFile::new("Test", data);
            let back = PresetFile::from_json(&f.to_json()).expect("round trip");
            assert_eq!(back, f);
            assert!(!back.summary().is_empty());
        }
    }

    #[test]
    fn rejects_foreign_or_future_files() {
        assert!(PresetFile::from_json(r#"{"format":"something-else","version":1}"#).is_err());
        let future = PresetFile::new("x", PresetData::GlobalSliders(GlobalParams::default()))
            .to_json()
            .replace("\"version\": 1", "\"version\": 99");
        assert!(PresetFile::from_json(&future).is_err());
        assert!(PresetFile::from_json("not json").is_err());
    }

    #[test]
    fn imports_are_clamped() {
        let g = GlobalParams {
            room_mix: 50.0,
            ..GlobalParams::default()
        };
        let text = PresetFile::new("loud", PresetData::GlobalSliders(g)).to_json();
        match PresetFile::from_json(&text).unwrap().data {
            PresetData::GlobalSliders(g) => assert_eq!(g.room_mix, 1.0),
            _ => unreachable!(),
        }
        let bad_layout = PresetFile::new(
            "x",
            PresetData::LayoutSliders {
                layout: "9.9".into(),
                params: LayoutParams::default(),
            },
        )
        .to_json();
        assert!(PresetFile::from_json(&bad_layout).is_err());
    }

    #[test]
    fn store_saves_loads_and_survives_corruption() {
        let dir = std::env::temp_dir().join(format!("os-store-{}", std::process::id()));
        let store = Store::new(&dir);
        let mut s = Settings::default();
        s.global.room_mix = 0.42;
        s.eq_slots.push(NamedEq {
            name: "Bass".into(),
            eq: ParametricEq::default(),
        });
        s.active_eq_slot = Some(1);
        store.save(&s).expect("save");
        assert_eq!(store.load(), s);
        std::fs::write(dir.join("settings.json"), "{ broken").unwrap();
        assert_eq!(store.load(), Settings::default());
        assert!(dir.join("settings.json.bad").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_repairs_settings() {
        let mut s = Settings {
            active_eq_slot: Some(99),
            dynamic_presets: Vec::new(),
            ..Settings::default()
        };
        s.layouts.insert("bogus".into(), LayoutParams::default());
        let s = s.sanitized();
        assert_eq!(s.active_eq_slot, None);
        assert_eq!(s.dynamic_presets.len(), 3);
        assert!(!s.layouts.contains_key("bogus"));
        assert_eq!(s.layouts.len(), 12);
    }

    #[test]
    fn defaults_match_owner_decisions() {
        let s = Settings::default();
        assert_eq!(
            s.auto.priority,
            [PresetKind::Game, PresetKind::Music, PresetKind::Movie]
        );
        assert!(s.start_at_login);
        assert_eq!(s.windows_mode, WindowsMode::Standard);
    }
}
