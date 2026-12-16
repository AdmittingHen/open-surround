// SPDX-License-Identifier: AGPL-3.0-only
//! Auto mode (plan section 9): choose the Music / Game / Movie dynamic preset
//! from the apps currently playing to the Open Surround device.
//!
//! Inputs come from the platform backends (Windows audio sessions, macOS
//! Core Audio process objects, PulseAudio/PipeWire stream properties).

pub mod screens;

use eq::PresetKind;
use serde::{Deserialize, Serialize};

/// The operating system an app identifier belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Os {
    Windows,
    Macos,
    Linux,
}

impl Os {
    pub const fn current() -> Os {
        if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Music,
    Game,
    Movie,
    /// Never triggers a switch (voice chat, notifications, launchers).
    Ignore,
}

impl Category {
    pub const fn preset(self) -> Option<PresetKind> {
        match self {
            Category::Music => Some(PresetKind::Music),
            Category::Game => Some(PresetKind::Game),
            Category::Movie => Some(PresetKind::Movie),
            Category::Ignore => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Category::Music => "Music",
            Category::Game => "Game",
            Category::Movie => "Movie",
            Category::Ignore => "Ignore",
        }
    }
}

/// Per-OS identifiers: Windows process name, macOS bundle ID, Linux binary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppMatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macos: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linux: Option<String>,
}

impl AppMatch {
    pub fn for_os(&self, os: Os) -> Option<&str> {
        match os {
            Os::Windows => self.windows.as_deref(),
            Os::Macos => self.macos.as_deref(),
            Os::Linux => self.linux.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownApp {
    pub name: String,
    #[serde(default, rename = "match")]
    pub matches: AppMatch,
    /// Matches when the executable path contains any of these (games
    /// launched from Steam / Lutris / Heroic libraries).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_contains: Vec<String>,
    pub category: Category,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownApps {
    pub format: String,
    pub version: u32,
    pub apps: Vec<KnownApp>,
}

pub const KNOWN_APPS_FORMAT: &str = "opensurround.known-apps";
const BUILTIN: &str = include_str!("../../../data/known-apps.json");

impl KnownApps {
    /// The database shipped with the app.
    pub fn builtin() -> Self {
        serde_json::from_str(BUILTIN).expect("data/known-apps.json is valid (tested)")
    }

    pub fn parse(json: &str) -> Result<Self, String> {
        let k: KnownApps = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if k.format != KNOWN_APPS_FORMAT {
            return Err(format!("not a known-apps file (format {:?})", k.format));
        }
        Ok(k)
    }

    /// Category for an app, if the database knows it.
    pub fn lookup(&self, os: Os, app: &PlayingApp) -> Option<&KnownApp> {
        let id = app.id.to_lowercase();
        let path = app.path.as_deref().map(str::to_lowercase);
        // Exact identifier matches win over path heuristics.
        self.apps
            .iter()
            .find(|k| k.matches.for_os(os).is_some_and(|m| m.to_lowercase() == id))
            .or_else(|| {
                let path = path.as_deref()?;
                self.apps.iter().find(|k| {
                    k.path_contains
                        .iter()
                        .any(|p| path.contains(&p.to_lowercase()))
                })
            })
    }
}

/// An app currently playing to the Open Surround device.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlayingApp {
    /// Windows process name (`spotify.exe`), macOS bundle ID, Linux binary.
    pub id: String,
    /// Friendly name for the UI.
    pub display_name: String,
    /// Full executable path, when the platform provides it.
    pub path: Option<String>,
    /// False while the stream is paused/corked.
    pub active: bool,
}

/// A user's per-app choice (plan: overrides win over the database).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppOverride {
    /// Identifier as reported by the OS (case-insensitive).
    pub app: String,
    pub category: Category,
}

/// What to use for apps the database does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Fallback {
    #[default]
    Music,
    Game,
    Movie,
    /// Dynamic EQ off.
    Off,
}

impl Fallback {
    pub const fn preset(self) -> Option<PresetKind> {
        match self {
            Fallback::Music => Some(PresetKind::Music),
            Fallback::Game => Some(PresetKind::Game),
            Fallback::Movie => Some(PresetKind::Movie),
            Fallback::Off => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoSettings {
    pub enabled: bool,
    /// Highest priority first. Default: Game > Music > Movie (owner's choice).
    pub priority: [PresetKind; 3],
    pub fallback: Fallback,
    pub overrides: Vec<AppOverride>,
}

impl Default for AutoSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            priority: [PresetKind::Game, PresetKind::Music, PresetKind::Movie],
            fallback: Fallback::Music,
            overrides: Vec::new(),
        }
    }
}

impl AutoSettings {
    /// Repair a hand-edited or imported priority list (must contain each
    /// preset exactly once).
    pub fn sanitized(mut self) -> Self {
        let mut seen = Vec::new();
        for k in self.priority {
            if !seen.contains(&k) {
                seen.push(k);
            }
        }
        for k in PresetKind::ALL {
            if !seen.contains(&k) {
                seen.push(k);
            }
        }
        self.priority = [seen[0], seen[1], seen[2]];
        self
    }
}

/// How one app was classified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Override,
    Database(String),
    Fallback,
}

/// Auto mode's decision for the current set of playing apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// Preset to use; `None` = dynamic EQ off.
    pub preset: Option<PresetKind>,
    /// The app that decided it (for "Auto: Game (steam.exe)").
    pub app: Option<String>,
    pub source: Option<Source>,
}

/// Classify one app.
pub fn classify(
    settings: &AutoSettings,
    known: &KnownApps,
    os: Os,
    app: &PlayingApp,
) -> (Option<Category>, Source) {
    let id = app.id.to_lowercase();
    if let Some(o) = settings
        .overrides
        .iter()
        .find(|o| o.app.to_lowercase() == id)
    {
        return (Some(o.category), Source::Override);
    }
    if let Some(k) = known.lookup(os, app) {
        return (Some(k.category), Source::Database(k.name.clone()));
    }
    (None, Source::Fallback)
}

/// Decide the preset. Paused apps and `Ignore` apps never count; when no app
/// counts, `None` is returned so the caller keeps the previous preset
/// (hard switch only when the winning category changes).
pub fn decide(
    settings: &AutoSettings,
    known: &KnownApps,
    os: Os,
    apps: &[PlayingApp],
) -> Option<Decision> {
    let mut best: Option<(usize, Decision)> = None;
    for app in apps.iter().filter(|a| a.active) {
        let (cat, source) = classify(settings, known, os, app);
        let preset = match cat {
            Some(Category::Ignore) => continue,
            Some(c) => c.preset(),
            None => settings.fallback.preset(),
        };
        // Rank: position in the priority list; "off" ranks last.
        let rank = preset.map_or(usize::MAX, |p| {
            settings
                .priority
                .iter()
                .position(|k| *k == p)
                .unwrap_or(usize::MAX - 1)
        });
        let decision = Decision {
            preset,
            app: Some(if app.display_name.is_empty() {
                app.id.clone()
            } else {
                app.display_name.clone()
            }),
            source: Some(source),
        };
        if best.as_ref().is_none_or(|(r, _)| rank < *r) {
            best = Some((rank, decision));
        }
    }
    best.map(|(_, d)| d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str) -> PlayingApp {
        PlayingApp {
            id: id.into(),
            display_name: id.into(),
            path: None,
            active: true,
        }
    }

    #[test]
    fn builtin_database_parses_and_has_all_categories() {
        let k = KnownApps::builtin();
        assert_eq!(k.format, KNOWN_APPS_FORMAT);
        for c in [
            Category::Music,
            Category::Game,
            Category::Movie,
            Category::Ignore,
        ] {
            assert!(k.apps.iter().any(|a| a.category == c), "{c:?}");
        }
    }

    #[test]
    fn identifies_apps_per_os() {
        let s = AutoSettings::default();
        let k = KnownApps::builtin();
        let d = decide(&s, &k, Os::Windows, &[app("Spotify.exe")]).unwrap();
        assert_eq!(d.preset, Some(PresetKind::Music));
        let d = decide(&s, &k, Os::Macos, &[app("org.videolan.vlc")]).unwrap();
        assert_eq!(d.preset, Some(PresetKind::Movie));
        let d = decide(&s, &k, Os::Linux, &[app("cs2")]).unwrap();
        assert_eq!(d.preset, Some(PresetKind::Game));
    }

    #[test]
    fn steam_library_path_means_game() {
        let k = KnownApps::builtin();
        let mut a = app("SomeIndieGame.exe");
        a.path =
            Some(r"C:\Program Files (x86)\Steam\steamapps\common\Indie\SomeIndieGame.exe".into());
        let d = decide(&AutoSettings::default(), &k, Os::Windows, &[a]).unwrap();
        assert_eq!(d.preset, Some(PresetKind::Game));
    }

    #[test]
    fn priority_game_music_movie_by_default() {
        let k = KnownApps::builtin();
        let s = AutoSettings::default();
        let apps = [app("vlc"), app("spotify"), app("cs2")];
        assert_eq!(
            decide(&s, &k, Os::Linux, &apps).unwrap().preset,
            Some(PresetKind::Game)
        );
        let apps = [app("vlc"), app("spotify")];
        assert_eq!(
            decide(&s, &k, Os::Linux, &apps).unwrap().preset,
            Some(PresetKind::Music)
        );
    }

    #[test]
    fn user_priority_is_respected() {
        let k = KnownApps::builtin();
        let s = AutoSettings {
            priority: [PresetKind::Movie, PresetKind::Game, PresetKind::Music],
            ..AutoSettings::default()
        };
        let apps = [app("vlc"), app("cs2")];
        assert_eq!(
            decide(&s, &k, Os::Linux, &apps).unwrap().preset,
            Some(PresetKind::Movie)
        );
    }

    #[test]
    fn ignore_and_paused_apps_never_switch() {
        let k = KnownApps::builtin();
        let s = AutoSettings::default();
        assert_eq!(decide(&s, &k, Os::Linux, &[app("discord")]), None);
        let mut paused = app("cs2");
        paused.active = false;
        assert_eq!(decide(&s, &k, Os::Linux, &[paused]), None);
    }

    #[test]
    fn overrides_beat_database_and_fallback_handles_unknown() {
        let k = KnownApps::builtin();
        let s = AutoSettings {
            overrides: vec![AppOverride {
                app: "SPOTIFY".into(),
                category: Category::Movie,
            }],
            fallback: Fallback::Off,
            ..AutoSettings::default()
        };
        let d = decide(&s, &k, Os::Linux, &[app("spotify")]).unwrap();
        assert_eq!(d.preset, Some(PresetKind::Movie));
        assert_eq!(d.source, Some(Source::Override));
        let d = decide(&s, &k, Os::Linux, &[app("unknown-thing")]).unwrap();
        assert_eq!(d.preset, None, "fallback Off");
        // A known app beats an unknown one whose fallback is Off.
        let d = decide(&s, &k, Os::Linux, &[app("unknown-thing"), app("vlc")]).unwrap();
        assert_eq!(d.preset, Some(PresetKind::Movie));
    }

    #[test]
    fn sanitizes_bad_priority_lists() {
        let s = AutoSettings {
            priority: [PresetKind::Game, PresetKind::Game, PresetKind::Game],
            ..AutoSettings::default()
        }
        .sanitized();
        assert_eq!(
            s.priority,
            [PresetKind::Game, PresetKind::Music, PresetKind::Movie]
        );
    }
}
