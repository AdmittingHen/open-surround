// SPDX-License-Identifier: AGPL-3.0-only
//! Per-app mixing in the app: finds each app's streams, captures them
//! separately and feeds the runtime's `MultiHost`, with each app's
//! profile, placement, volume and pass-through.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use automode::{KnownApps, PlayingApp};
use layout_detect::Layout;
use presets::Settings;
use presets::mix::{MAIN_PROFILE, ProfileChoice};
use renderers::Placement;
use runtime::{AppKey, EngineBuilder, Mix, MultiController, StatusSnapshot};

/// Where per-app audio comes from on this platform.
pub trait StreamSource: Send {
    /// App streams playing to Open Surround right now.
    fn streams(&mut self) -> Vec<(AppKey, PlayingApp)>;
    /// Start capturing one stream (interleaved 12-channel f32). The handle
    /// stops the capture when dropped.
    fn open(
        &mut self,
        key: AppKey,
        rate: u32,
        block: usize,
    ) -> Result<(Handle, rtrb::Consumer<f32>), String>;
}

/// Keeps a capture running; dropping it stops the capture.
pub type Handle = Box<dyn Send>;

/// One app in the mixer list (apps that played since launch).
#[derive(Debug, Clone, PartialEq)]
pub struct MixerRow {
    pub id: String,
    pub name: String,
    /// Has a stream right now.
    pub playing: bool,
    /// Output peak (linear, after volume).
    pub peak: f32,
    pub layout: Option<Layout>,
    /// The profile it is using (Auto resolved).
    pub profile: String,
}

struct Live {
    app: PlayingApp,
    _handle: Handle,
}

struct Shared {
    settings: Settings,
    /// Screen placement per app id (from window tracking).
    placements: HashMap<String, Option<Placement>>,
    live: BTreeMap<AppKey, Live>,
    /// App id → display name, in order first seen (this launch).
    seen: Vec<(String, String)>,
}

/// Per-app mixing for one audio session.
pub struct Mixer {
    ctl: Arc<MultiController>,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<JoinHandle<()>>,
    rate: u32,
    known: Arc<KnownApps>,
}

impl std::fmt::Debug for Mixer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mixer").finish_non_exhaustive()
    }
}

/// The profile an app uses: its mixer choice, or Auto mode's per-category
/// choice. Returns the profile name shown in the UI.
pub fn profile_name(settings: &Settings, known: &KnownApps, app: &PlayingApp) -> String {
    match settings.app_mix(&app.id).profile {
        ProfileChoice::Named(n) if n == MAIN_PROFILE || settings.profile(&n).is_some() => n,
        ProfileChoice::Named(_) => MAIN_PROFILE.to_owned(),
        ProfileChoice::Auto => {
            if !settings.auto.enabled {
                return MAIN_PROFILE.to_owned();
            }
            let (cat, _) = automode::classify(&settings.auto, known, automode::Os::current(), app);
            let name = match cat {
                Some(c) => settings.category_profiles.for_category(c),
                None => settings
                    .category_profiles
                    .for_fallback(settings.auto.fallback),
            };
            name.filter(|n| settings.profile(n).is_some())
                .map_or_else(|| MAIN_PROFILE.to_owned(), str::to_owned)
        }
    }
}

/// Settings as `app` hears them.
pub fn effective(settings: &Settings, known: &KnownApps, app: &PlayingApp) -> Settings {
    let name = profile_name(settings, known, app);
    settings.with_profile(settings.profile(&name))
}

fn builder(eff: Settings, rate: u32, placement: Option<Placement>) -> EngineBuilder {
    Box::new(move || {
        let (mut e, _) = crate::platform::build_engine(&eff, rate);
        e.set_eq(crate::platform::eq_settings(&eff, eff.manual_preset));
        if placement.is_some() {
            e.set_placement(placement);
        }
        e
    })
}

fn mix_for(settings: &Settings, app: &PlayingApp) -> Mix {
    let m = settings.app_mix(&app.id);
    Mix {
        volume: m.volume,
        passthrough: m.passthrough,
    }
}

impl Mixer {
    /// Start discovering and mixing apps from `source`.
    pub fn start(
        ctl: MultiController,
        mut source: Box<dyn StreamSource>,
        settings: &Settings,
        rate: u32,
        block: usize,
    ) -> Self {
        let ctl = Arc::new(ctl);
        let known = Arc::new(KnownApps::builtin());
        let shared = Arc::new(Mutex::new(Shared {
            settings: settings.clone(),
            placements: HashMap::new(),
            live: BTreeMap::new(),
            seen: Vec::new(),
        }));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (t_ctl, t_shared, t_stop, t_known) =
            (ctl.clone(), shared.clone(), stop.clone(), known.clone());
        let thread = std::thread::Builder::new()
            .name("opensurround-apps".into())
            .spawn(move || {
                while !t_stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let streams = source.streams();
                    let Ok(mut sh) = t_shared.lock() else { break };
                    // Gone streams.
                    let gone: Vec<AppKey> = sh
                        .live
                        .keys()
                        .copied()
                        .filter(|k| streams.iter().all(|(s, _)| s != k))
                        .collect();
                    for k in gone {
                        t_ctl.remove_app(k);
                        sh.live.remove(&k);
                    }
                    // New streams.
                    for (key, app) in streams {
                        if let Some(l) = sh.live.get_mut(&key) {
                            l.app.active = app.active;
                            continue;
                        }
                        let Ok((handle, ring)) = source.open(key, rate, block) else {
                            continue;
                        };
                        let eff = effective(&sh.settings, &t_known, &app);
                        let placement = sh.placements.get(&app.id).copied().flatten();
                        t_ctl.add_app(
                            key,
                            ring,
                            builder(eff, rate, placement),
                            mix_for(&sh.settings, &app),
                        );
                        if !sh.seen.iter().any(|(id, _)| *id == app.id) {
                            sh.seen.push((app.id.clone(), app.display_name.clone()));
                        }
                        sh.live.insert(
                            key,
                            Live {
                                app,
                                _handle: handle,
                            },
                        );
                    }
                    drop(sh);
                    std::thread::sleep(Duration::from_millis(400));
                }
            })
            .ok();
        Self {
            ctl,
            shared,
            stop,
            thread,
            rate,
            known,
        }
    }

    pub fn status(&self) -> StatusSnapshot {
        self.ctl.status().snapshot()
    }

    /// Apply changed settings: volumes and pass-through right away; apps
    /// whose sound settings changed get rebuilt engines.
    pub fn apply(&self, settings: &Settings) {
        let Ok(mut sh) = self.shared.lock() else {
            return;
        };
        let old = std::mem::replace(&mut sh.settings, settings.clone());
        if old.enabled != settings.enabled {
            self.ctl.set_enabled(settings.enabled);
        }
        for (key, live) in &sh.live {
            let app = &live.app;
            let (m_old, m_new) = (mix_for(&old, app), mix_for(settings, app));
            if m_old != m_new {
                self.ctl.set_mix(*key, m_new);
            }
            let (e_old, e_new) = (
                effective(&old, &self.known, app),
                effective(settings, &self.known, app),
            );
            if sound_differs(&e_old, &e_new) {
                let placement = sh.placements.get(&app.id).copied().flatten();
                self.ctl
                    .set_engine(*key, builder(e_new, self.rate, placement));
            }
        }
    }

    /// Place an app's streams at a screen (`None` = full surround).
    pub fn set_placement(&self, app_id: &str, placement: Option<Placement>) {
        let Ok(mut sh) = self.shared.lock() else {
            return;
        };
        if sh.placements.get(app_id).copied().flatten() == placement
            && sh.placements.contains_key(app_id)
        {
            return;
        }
        sh.placements.insert(app_id.to_owned(), placement);
        for (key, live) in &sh.live {
            if live.app.id == app_id {
                let eff = effective(&sh.settings, &self.known, &live.app);
                self.ctl
                    .set_placement(*key, placement, builder(eff, self.rate, None));
            }
        }
    }

    /// Apps playing now (for Auto mode and the Home screen).
    pub fn playing(&self) -> Vec<PlayingApp> {
        self.shared
            .lock()
            .map(|sh| sh.live.values().map(|l| l.app.clone()).collect())
            .unwrap_or_default()
    }

    /// The mixer list: every app that played since launch.
    pub fn rows(&self) -> Vec<MixerRow> {
        let Ok(sh) = self.shared.lock() else {
            return Vec::new();
        };
        let meters = self.ctl.apps().snapshot();
        sh.seen
            .iter()
            .map(|(id, name)| {
                let streams: Vec<(&AppKey, &Live)> =
                    sh.live.iter().filter(|(_, l)| l.app.id == *id).collect();
                let peak = streams
                    .iter()
                    .filter_map(|(k, _)| meters.iter().find(|m| m.key == **k))
                    .map(|m| m.peak)
                    .fold(0.0f32, f32::max);
                let layout = streams
                    .iter()
                    .filter_map(|(k, _)| meters.iter().find(|m| m.key == **k))
                    .find_map(|m| m.layout);
                let app = streams.first().map_or_else(
                    || PlayingApp {
                        id: id.clone(),
                        display_name: name.clone(),
                        path: None,
                        active: false,
                    },
                    |(_, l)| l.app.clone(),
                );
                MixerRow {
                    id: id.clone(),
                    name: name.clone(),
                    playing: !streams.is_empty(),
                    peak,
                    layout,
                    profile: profile_name(&sh.settings, &self.known, &app),
                }
            })
            .collect()
    }

    pub fn shutdown(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // Stop captures before the mixer.
        if let Ok(mut sh) = self.shared.lock() {
            sh.live.clear();
        }
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        self.halt();
    }
}

/// Whether two effective settings sound different (needs a new engine).
fn sound_differs(a: &Settings, b: &Settings) -> bool {
    a.global != b.global
        || a.layouts != b.layouts
        || a.hrtf != b.hrtf
        || a.active_eq_slot != b.active_eq_slot
        || a.eq_slots != b.eq_slots
        || a.headphone_correction != b.headphone_correction
        || a.dynamic_presets != b.dynamic_presets
        || a.manual_preset != b.manual_preset
        || a.enabled != b.enabled
}

#[cfg(test)]
mod tests {
    use super::*;
    use presets::mix::AppMix;

    fn app(id: &str) -> PlayingApp {
        PlayingApp {
            id: id.into(),
            display_name: id.into(),
            path: None,
            active: true,
        }
    }

    #[test]
    fn auto_uses_the_category_profile() {
        let s = Settings::default();
        let known = KnownApps::builtin();
        let game = if cfg!(windows) { "cs2.exe" } else { "cs2" };
        let mut g = app(game);
        g.path = Some("/games/steamapps/common/x/cs2".into());
        assert_eq!(profile_name(&s, &known, &g), "Game");
        // Unknown app: the fallback category's profile (Music by default).
        assert_eq!(profile_name(&s, &known, &app("mystery")), "Music");
    }

    #[test]
    fn a_chosen_profile_wins_and_missing_ones_fall_back() {
        let mut s = Settings::default();
        let known = KnownApps::builtin();
        s.app_mix.insert(
            "mystery".into(),
            AppMix {
                profile: ProfileChoice::Named("Movie".into()),
                ..AppMix::default()
            },
        );
        assert_eq!(profile_name(&s, &known, &app("mystery")), "Movie");
        s.app_mix.get_mut("mystery").expect("entry").profile =
            ProfileChoice::Named("Deleted".into());
        assert_eq!(profile_name(&s, &known, &app("mystery")), MAIN_PROFILE);
    }

    #[test]
    fn auto_off_means_main_settings() {
        let mut s = Settings::default();
        s.auto.enabled = false;
        assert_eq!(
            profile_name(&s, &KnownApps::builtin(), &app("mystery")),
            MAIN_PROFILE
        );
    }
}
