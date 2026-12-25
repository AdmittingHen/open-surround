// SPDX-License-Identifier: AGPL-3.0-only
//! Per-app mixing in the app: finds each app's streams, captures them
//! separately and feeds the runtime's `MultiHost`, with each app's
//! profile, placement, volume and pass-through.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use automode::{KnownApps, PlayingApp};
use layout_detect::Layout;
use presets::Settings;
use presets::mix::{MAIN_PROFILE, MonitorChoice, ProfileChoice};
use renderers::Placement;
use runtime::{AppKey, EngineBuilder, Mix, MultiController, StatusSnapshot};

/// One app stream playing to Open Surround.
#[derive(Debug, Clone)]
pub struct SourceStream {
    pub key: AppKey,
    pub app: PlayingApp,
    /// Process playing it (to find its windows).
    pub pid: Option<u32>,
}

/// Where per-app audio comes from on this platform.
pub trait StreamSource: Send {
    /// App streams playing to Open Surround right now.
    fn streams(&mut self) -> Vec<SourceStream>;
    /// Start capturing one stream (interleaved 12-channel f32). The handle
    /// stops the capture when dropped.
    fn open(
        &mut self,
        key: AppKey,
        rate: u32,
        block: usize,
    ) -> Result<(Handle, rtrb::Consumer<f32>), String>;
    /// Wait until streams may have changed, or `timeout`. Sources that
    /// get change events return early; others just wait.
    fn wait(&mut self, timeout: Duration) {
        std::thread::sleep(timeout);
    }
}

/// Keeps a capture running; dropping it stops the capture.
pub type Handle = Box<dyn Send>;

/// Which screen an app's windows are on (desktop window tracking).
pub trait WindowSource: Send + Sync {
    /// Monitor id, or `None` for "no single screen" (= centre).
    fn monitor_for(&self, pid: Option<u32>, app_id: &str) -> Option<String>;
}

/// One app in the mixer list (apps that played since launch).
#[derive(Debug, Clone, PartialEq, Default)]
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
    /// Monitor id it sounds from (`None` = full surround).
    pub screen: Option<String>,
    /// Playing mono or dual-mono content.
    pub mono: bool,
    /// Playing a channel pattern that isn't a standard layout.
    pub nonstandard: bool,
    /// Stopped until its audio format changes.
    pub stopped: bool,
    /// Why its audio can't be captured, if it can't.
    pub error: Option<String>,
}

struct Live {
    app: PlayingApp,
    pid: Option<u32>,
    /// Monitor it sounds from and the placement sent to its engine.
    screen: Option<String>,
    placement: Option<Placement>,
    /// When its stream disappeared (kept briefly so its last audio plays).
    gone_since: Option<std::time::Instant>,
    _handle: Handle,
}

struct Shared {
    settings: Settings,
    windows: Option<Arc<dyn WindowSource>>,
    live: BTreeMap<AppKey, Live>,
    /// App id → display name, in order first seen (this launch).
    seen: Vec<(String, String)>,
    /// Streams that couldn't be captured: when it was last tried, and why
    /// (per app id). Retried every few seconds, not on every pass.
    failed: BTreeMap<AppKey, std::time::Instant>,
    errors: BTreeMap<String, String>,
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

fn builder(
    eff: Settings,
    rate: u32,
    placement: Option<Placement>,
    bypass: renderers::Bypass,
) -> EngineBuilder {
    Box::new(move || {
        let (mut e, _) = crate::platform::build_engine(&eff, rate);
        e.set_eq(crate::platform::eq_settings(&eff, eff.manual_preset));
        e.set_bypass(bypass);
        if placement.is_some() {
            e.set_placement(placement);
        }
        e
    })
}

/// The monitor an app sounds from: its mixer choice, else its window.
fn screen_for(sh: &Shared, pid: Option<u32>, app: &PlayingApp) -> Option<String> {
    let mix = sh.settings.app_mix(&app.id);
    if !sh.settings.monitors.enabled || mix.bypass.placement || mix.passthrough {
        return None;
    }
    match mix.monitor {
        MonitorChoice::Front => None,
        MonitorChoice::Monitor(id) => Some(id),
        MonitorChoice::Auto => sh.windows.as_ref()?.monitor_for(pid, &app.id),
    }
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
            windows: None,
            live: BTreeMap::new(),
            seen: Vec::new(),
            failed: BTreeMap::new(),
            errors: BTreeMap::new(),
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
                    // Gone streams: let what is still queued play out first.
                    let mut gone = Vec::new();
                    for (k, l) in &mut sh.live {
                        if streams.iter().any(|s| s.key == *k) {
                            l.gone_since = None;
                            continue;
                        }
                        l.app.active = false;
                        let since = *l.gone_since.get_or_insert_with(std::time::Instant::now);
                        if since.elapsed() >= Duration::from_millis(500) {
                            gone.push(*k);
                        }
                    }
                    for k in gone {
                        t_ctl.remove_app(k);
                        sh.live.remove(&k);
                    }
                    // Errors only last while the failing stream does.
                    sh.failed.retain(|k, _| streams.iter().any(|s| s.key == *k));
                    let failing: Vec<String> = streams
                        .iter()
                        .filter(|s| sh.failed.contains_key(&s.key))
                        .map(|s| s.app.id.clone())
                        .collect();
                    sh.errors.retain(|id, _| failing.contains(id));
                    // New streams.
                    for st in streams {
                        if let Some(l) = sh.live.get_mut(&st.key) {
                            l.app.active = st.app.active;
                            continue;
                        }
                        if sh
                            .failed
                            .get(&st.key)
                            .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
                        {
                            continue;
                        }
                        if !sh.seen.iter().any(|(id, _)| *id == st.app.id) {
                            sh.seen
                                .push((st.app.id.clone(), st.app.display_name.clone()));
                        }
                        let (handle, ring) = match source.open(st.key, rate, block) {
                            Ok(x) => {
                                sh.failed.remove(&st.key);
                                sh.errors.remove(&st.app.id);
                                x
                            }
                            Err(e) => {
                                sh.failed.insert(st.key, std::time::Instant::now());
                                sh.errors.insert(st.app.id.clone(), e);
                                continue;
                            }
                        };
                        let eff = effective(&sh.settings, &t_known, &st.app);
                        let screen = screen_for(&sh, st.pid, &st.app);
                        let placement = screen
                            .as_deref()
                            .and_then(|m| sh.settings.monitors.placement_for(m));
                        let bypass = sh.settings.app_mix(&st.app.id).bypass;
                        t_ctl.add_app(
                            st.key,
                            ring,
                            builder(eff, rate, placement, bypass),
                            mix_for(&sh.settings, &st.app),
                        );
                        if !sh.seen.iter().any(|(id, _)| *id == st.app.id) {
                            sh.seen
                                .push((st.app.id.clone(), st.app.display_name.clone()));
                        }
                        sh.live.insert(
                            st.key,
                            Live {
                                app: st.app,
                                pid: st.pid,
                                screen,
                                placement,
                                gone_since: None,
                                _handle: handle,
                            },
                        );
                    }
                    // Follow windows (and arrangement changes) to screens.
                    let updates: Vec<(AppKey, Option<String>, Option<Placement>)> = sh
                        .live
                        .iter()
                        .filter_map(|(k, l)| {
                            let screen = screen_for(&sh, l.pid, &l.app);
                            let placement = screen
                                .as_deref()
                                .and_then(|m| sh.settings.monitors.placement_for(m));
                            (placement != l.placement || screen != l.screen)
                                .then_some((*k, screen, placement))
                        })
                        .collect();
                    for (k, screen, placement) in updates {
                        let Some(l) = sh.live.get(&k) else { continue };
                        if placement != l.placement {
                            let eff = effective(&sh.settings, &t_known, &l.app);
                            let bypass = sh.settings.app_mix(&l.app.id).bypass;
                            t_ctl.set_placement(k, placement, builder(eff, rate, None, bypass));
                        }
                        if let Some(l) = sh.live.get_mut(&k) {
                            l.screen = screen;
                            l.placement = placement;
                        }
                    }
                    drop(sh);
                    // New streams are picked up as soon as the source says
                    // so; the timeout keeps windows followed.
                    source.wait(Duration::from_millis(300));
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

    /// The live status (e.g. to set the system volume it follows).
    pub fn status_handle(&self) -> Arc<runtime::Status> {
        self.ctl.status().clone()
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
            let (b_old, b_new) = (
                old.app_mix(&app.id).bypass,
                settings.app_mix(&app.id).bypass,
            );
            if b_old != b_new || sound_differs_beyond_global(&e_old, &e_new) {
                self.ctl
                    .set_engine(*key, builder(e_new, self.rate, live.placement, b_new));
            } else if e_old.global != e_new.global {
                // Sliders like the output volume or room size: applied
                // live (smoothly), no new engine.
                self.ctl.set_global(*key, e_new.global);
            }
        }
    }

    /// Use desktop window tracking for apps on "Follow its window".
    pub fn set_window_source(&self, windows: Option<Arc<dyn WindowSource>>) {
        if let Ok(mut sh) = self.shared.lock() {
            sh.windows = windows;
        }
    }

    /// Silence an app until it plays a different channel layout.
    pub fn stop_until_format_changes(&self, app_id: &str) {
        let Ok(sh) = self.shared.lock() else { return };
        for (k, l) in &sh.live {
            if l.app.id == app_id {
                self.ctl.stop_until_format_changes(*k);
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
                let screen = streams.iter().find_map(|(_, l)| l.screen.clone());
                let mine: Vec<&runtime::AppMeter> = streams
                    .iter()
                    .filter_map(|(k, _)| meters.iter().find(|m| m.key == **k))
                    .collect();
                let layout = mine.iter().find_map(|m| m.layout);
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
                    playing: streams.iter().any(|(_, l)| l.gone_since.is_none()),
                    peak,
                    layout,
                    profile: profile_name(&sh.settings, &self.known, &app),
                    screen,
                    mono: mine.iter().any(|m| m.mono),
                    nonstandard: mine.iter().any(|m| m.nonstandard),
                    stopped: mine.iter().any(|m| m.stopped),
                    error: sh.errors.get(id).cloned(),
                }
            })
            .collect()
    }

    /// Look closely at app `id` (its info view is open): its first live
    /// stream reports every stage; `None` stops. Cheap; call on each tick
    /// (streams come and go).
    pub fn inspect(&self, id: Option<&str>) {
        let key = id.and_then(|id| {
            let sh = self.shared.lock().ok()?;
            sh.live
                .iter()
                .filter(|(_, l)| l.app.id == id)
                .min_by_key(|(_, l)| l.gone_since.is_some())
                .map(|(k, _)| *k)
        });
        self.ctl.apps().insight.inspect(key);
    }

    /// The inspected app's figures (see [`Mixer::inspect`]).
    pub fn insight(&self) -> runtime::InsightSnapshot {
        self.ctl.apps().insight.snapshot()
    }

    /// The settings app `id` plays with (its profile applied).
    pub fn settings_for(&self, id: &str) -> Option<Settings> {
        let sh = self.shared.lock().ok()?;
        let app = sh
            .live
            .values()
            .find(|l| l.app.id == id)
            .map(|l| l.app.clone())?;
        Some(effective(&sh.settings, &self.known, &app))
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

/// Whether a change needs a new engine (anything but the global surround
/// sliders, which an engine takes live; the output channel count is the
/// same, as other changes restart the audio).
fn sound_differs_beyond_global(a: &Settings, b: &Settings) -> bool {
    let mut a = a.clone();
    a.global = b.global;
    sound_differs(&a, b)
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

    struct OneStream;
    impl StreamSource for OneStream {
        fn streams(&mut self) -> Vec<SourceStream> {
            vec![SourceStream {
                key: 7,
                app: app("game"),
                pid: Some(4242),
            }]
        }
        fn open(
            &mut self,
            _key: AppKey,
            _rate: u32,
            _block: usize,
        ) -> Result<(Handle, rtrb::Consumer<f32>), String> {
            let (tx, rx) = rtrb::RingBuffer::new(48_000);
            Ok((Box::new(tx), rx))
        }
    }

    struct FakeWindows(Mutex<Option<String>>);
    impl WindowSource for FakeWindows {
        fn monitor_for(&self, pid: Option<u32>, app_id: &str) -> Option<String> {
            assert_eq!((pid, app_id), (Some(4242), "game"));
            self.0.lock().ok()?.clone()
        }
    }

    fn wait_screen(m: &Mixer, want: Option<&str>) {
        let start = std::time::Instant::now();
        while m.rows().first().map(|r| r.screen.clone()) != Some(want.map(str::to_owned)) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "never {want:?}: {:?}",
                m.rows()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn apps_follow_their_window_to_a_screen() {
        use presets::mix::{MonitorChoice, MonitorPos};
        let mut s = Settings::default();
        let pos = |id: &str, x: f32| MonitorPos {
            id: id.into(),
            name: id.into(),
            x,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
            around: None,
            diagonal_in: presets::mix::DEFAULT_DIAGONAL_IN,
        };
        s.monitors.monitors = vec![pos("DP-1", 0.0), pos("DP-2", 1920.0)];
        s.monitors.front = Some("DP-1".into());
        let rate = 48_000;
        let ctl = runtime::MultiHost::spawn(
            Box::new(runtime::NullBackend::new(rate, 2)),
            runtime::MultiConfig {
                sample_rate: rate,
                block: 256,
                output_mode: renderers::OutputMode::Headphones,
                output_layout: vec![
                    layout_detect::Channel::FrontLeft,
                    layout_detect::Channel::FrontRight,
                ],
                enabled: true,
            },
        );
        let m = Mixer::start(ctl, Box::new(OneStream), &s, rate, 256);
        let windows = Arc::new(FakeWindows(Mutex::new(Some("DP-2".into()))));
        m.set_window_source(Some(windows.clone()));
        wait_screen(&m, Some("DP-2"));
        // Window moves to the front screen: full surround again.
        *windows.0.lock().expect("lock") = Some("DP-1".into());
        wait_screen(&m, Some("DP-1"));
        *windows.0.lock().expect("lock") = None;
        wait_screen(&m, None);
        // A screen picked in the mixer wins over the window.
        s.app_mix.insert(
            "game".into(),
            AppMix {
                monitor: MonitorChoice::Monitor("DP-2".into()),
                ..AppMix::default()
            },
        );
        m.apply(&s);
        wait_screen(&m, Some("DP-2"));
        // The app's screen-placement bypass: full surround.
        s.app_mix.get_mut("game").expect("mix").bypass.placement = true;
        m.apply(&s);
        wait_screen(&m, None);
        s.app_mix.get_mut("game").expect("mix").bypass.placement = false;
        m.apply(&s);
        wait_screen(&m, Some("DP-2"));
        // Placement off: nothing is placed.
        s.monitors.enabled = false;
        m.apply(&s);
        wait_screen(&m, None);
        m.shutdown();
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
